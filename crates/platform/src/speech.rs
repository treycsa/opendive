//! Interruptible speech output. When `ELEVENLABS_API_KEY` is available, short replies are streamed
//! as PCM to the system output device. Otherwise the computer's built-in speech engine is used.

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use serde_json::json;
use ureq::Agent;

const ELEVENLABS_VOICE: &str = "g7LVvkPWALzPxOQbF6OE"; // Jade - Upbeat and Natural
const LISTEN_IN_VOICES: [&str; 4] = [
    "OZ0L6eISlOejga3XjDFt", // Talia - Warm Soft Guide
    "WQP7cQUF5aAS6Axh5yaa", // Elara - Crisp Pro Narrator
    "BFd5oBc2DDna33pSi4Gf", // Alicia - Polished Global Anchor
    "QtY3JBOUKEB5xzrRfOKc", // Maisie - Friendly Casual Neighbor
];
const ELEVENLABS_MODEL: &str = "eleven_flash_v2_5";
const ELEVENLABS_RATE: u32 = 24_000;
const PLAYBACK_BUFFER_LIMIT: usize = ELEVENLABS_RATE as usize * 2;
static NEXT_SPEECH: AtomicU64 = AtomicU64::new(1);

/// A speech request that can be interrupted while it is being generated or played.
pub struct Speaking {
    id: u64,
    cancelled: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    completed: Arc<AtomicBool>,
    local_fallback: Arc<AtomicBool>,
}

impl Speaking {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// True only after output played to its natural end. Interrupted or failed speech is not complete.
    pub fn completed(&self) -> bool {
        self.completed.load(Ordering::Acquire)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn used_local_fallback(&self) -> bool {
        self.local_fallback.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Drop for Speaking {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts speaking a short, completed response. The key is read from the process environment and
/// sent only in the HTTPS header. It is never placed in a command line, log, or saved file.
pub fn speak(text: &str) -> Result<Speaking, String> {
    speak_at_speed(text, 1.0)
}

/// Starts interruptible speech at a requested rate. Values outside the supported range are
/// clamped so a bad setting cannot create an unusable output stream.
pub fn speak_at_speed(text: &str, speed: f32) -> Result<Speaking, String> {
    speak_with_voice_slot(text, speed, 0)
}

/// Starts a Listen In utterance using the voice slot assigned to this participant identity.
/// Slot zero keeps the user's configured default voice; other slots use distinct voices when
/// ElevenLabs is available and distinct installed system voices when the platform exposes them.
pub fn speak_with_voice_slot(text: &str, speed: f32, voice_slot: u8) -> Result<Speaking, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("There is no response to speak.".into());
    }
    if text.chars().count() > 4_000 {
        return Err("The response is too long to speak.".into());
    }

    let id = NEXT_SPEECH.fetch_add(1, Ordering::Relaxed);
    let cancelled = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let completed = Arc::new(AtomicBool::new(false));
    let local_fallback = Arc::new(AtomicBool::new(false));
    let worker_cancelled = cancelled.clone();
    let worker_active = active.clone();
    let worker_finished = finished.clone();
    let worker_completed = completed.clone();
    let worker_fallback = local_fallback.clone();
    let text = text.to_owned();
    let speed = if speed.is_finite() { speed.clamp(0.75, 2.0) } else { 1.0 };
    let voice_slot = voice_slot % (LISTEN_IN_VOICES.len() as u8 + 1);
    thread::Builder::new()
        .name("opendive-speech".into())
        .spawn(move || {
            let key = std::env::var("ELEVENLABS_API_KEY").ok().filter(|key| !key.trim().is_empty());
            let attempted_elevenlabs = key.is_some();
            let voice = listen_in_voice_id(voice_slot);
            let streamed =
                key.is_some_and(|key| stream_elevenlabs(&key, &voice, &text, speed, &worker_cancelled, &worker_active).unwrap_or(false));
            let completed_output = if streamed {
                !worker_cancelled.load(Ordering::Acquire)
            } else if !worker_cancelled.load(Ordering::Acquire) {
                worker_fallback.store(attempted_elevenlabs, Ordering::Release);
                speak_locally(&text, speed, voice_slot, &worker_cancelled, &worker_active)
            } else {
                false
            };
            if completed_output && !worker_cancelled.load(Ordering::Acquire) {
                worker_completed.store(true, Ordering::Release);
            }
            worker_active.store(false, Ordering::Release);
            worker_finished.store(true, Ordering::Release);
        })
        .map_err(|error| format!("Speech could not start: {error}"))?;

    Ok(Speaking {
        id,
        cancelled,
        active,
        finished,
        completed,
        local_fallback,
    })
}

/// One shared agent so repeat replies reuse the TLS connection instead of paying a fresh handshake.
fn elevenlabs_agent() -> Agent {
    static AGENT: std::sync::OnceLock<Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(45)))
                .timeout_per_read(Some(Duration::from_secs(2)))
                .timeout_connect(Some(Duration::from_secs(4)))
                .timeout_recv_response(Some(Duration::from_secs(12)))
                .timeout_recv_body(Some(Duration::from_secs(30)))
                .build()
                .into()
        })
        .clone()
}

fn voice_id() -> String {
    let configured = std::env::var("OPENDIVE_TTS_VOICE_ID").unwrap_or_default();
    let safe: String = configured
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(100)
        .collect();
    if safe.is_empty() { ELEVENLABS_VOICE.to_owned() } else { safe }
}

fn listen_in_voice_id(slot: u8) -> String {
    if slot == 0 {
        return voice_id();
    }
    LISTEN_IN_VOICES[usize::from(slot - 1) % LISTEN_IN_VOICES.len()].to_owned()
}

/// Plays the response as it arrives. Returns `true` once any streamed audio has been accepted.
fn stream_elevenlabs(
    key: &str,
    voice: &str,
    text: &str,
    speed: f32,
    cancelled: &Arc<AtomicBool>,
    active: &AtomicBool,
) -> Result<bool, String> {
    if cancelled.load(Ordering::Acquire) {
        return Ok(true);
    }

    // ElevenLabs accepts a bounded speed range. Resampling covers the rest so 2x remains close
    // to double speed on every output device.
    let voice_speed = (1.1 * speed).clamp(0.7, 1.2);
    let playback_speed = 1.1 * speed / voice_speed;
    let mut playback = Playback::open(cancelled.clone(), playback_speed)?;
    let url = format!("https://api.elevenlabs.io/v1/text-to-speech/{voice}/stream?output_format=pcm_24000");
    let agent = elevenlabs_agent();
    let body = json!({
        "text": text,
        "model_id": ELEVENLABS_MODEL,
        "voice_settings": {
            "stability": 0.5,
            "similarity_boost": 0.82,
            "style": 0.0,
            "speed": voice_speed,
            "use_speaker_boost": false
        }
    })
    .to_string();
    let response = agent
        .post(&url)
        .header("xi-api-key", key)
        .header("Content-Type", "application/json")
        .header("Accept", "application/octet-stream")
        .send(body.as_bytes())
        .map_err(|_| "ElevenLabs could not be reached.".to_owned())?;
    if !(200..300).contains(&response.status().as_u16()) {
        return Err(format!("ElevenLabs returned HTTP {}.", response.status().as_u16()));
    }

    let mut reader = response.into_body().into_reader();
    let mut bytes = [0_u8; 8192];
    let mut carry = None;
    let mut accepted_audio = false;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Ok(true);
        }
        let read = match reader.read(&mut bytes) {
            Ok(read) => read,
            Err(_) if accepted_audio => return Err("ElevenLabs audio ended before the disclosure finished.".into()),
            Err(_) => return Err("ElevenLabs audio stream ended before playback started.".into()),
        };
        if read == 0 {
            break;
        }

        let mut pcm = Vec::with_capacity((read + usize::from(carry.is_some())) / 2);
        let mut offset = 0;
        if let Some(low) = carry.take() {
            pcm.push(i16::from_le_bytes([low, bytes[0]]));
            offset = 1;
        }
        while offset + 1 < read {
            pcm.push(i16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
            offset += 2;
        }
        if offset < read {
            carry = Some(bytes[offset]);
        }
        if !pcm.is_empty() {
            playback.push(&pcm, cancelled, active);
            accepted_audio = true;
        }
    }
    playback.finish(cancelled);
    Ok(accepted_audio)
}

struct AudioBuffer {
    samples: VecDeque<f32>,
    phase: f32,
}

impl AudioBuffer {
    fn next(&mut self, step: f32) -> f32 {
        if self.samples.is_empty() {
            self.phase = 0.0;
            return 0.0;
        }
        if self.samples.len() == 1 {
            self.phase = 0.0;
            return self.samples.pop_front().unwrap_or_default();
        }
        let first = self.samples[0];
        let second = self.samples[1];
        let sample = first + (second - first) * self.phase;
        self.phase += step;
        let consumed = self.phase.floor() as usize;
        for _ in 0..consumed.min(self.samples.len().saturating_sub(1)) {
            self.samples.pop_front();
        }
        self.phase -= consumed as f32;
        sample
    }
}

struct Playback {
    _stream: Stream,
    buffer: Arc<Mutex<AudioBuffer>>,
}

impl Playback {
    fn open(cancelled: Arc<AtomicBool>, speed: f32) -> Result<Self, String> {
        let host = cpal::default_host();
        #[cfg(windows)]
        let device = {
            // Resolve the live default to its concrete endpoint. CPAL's default WASAPI stream
            // can fail after endpoint-change callbacks poison a Windows pool thread's COM mode.
            let default = host
                .default_output_device()
                .ok_or_else(|| "No audio output device is available.".to_owned())?;
            let id = default.id().map_err(|error| error.to_string())?;
            host.device_by_id(&id)
                .ok_or_else(|| "The default audio output device is unavailable.".to_owned())?
        };
        #[cfg(not(windows))]
        let device = host
            .default_output_device()
            .ok_or_else(|| "No audio output device is available.".to_owned())?;
        let config = device
            .default_output_config()
            .map_err(|_| "The audio output device is unavailable.".to_owned())?;
        let sample_rate = config.sample_rate();
        let channels = config.channels();
        let stream_config = config.config();
        let buffer = Arc::new(Mutex::new(AudioBuffer {
            samples: VecDeque::new(),
            phase: 0.0,
        }));
        let stream = match config.sample_format() {
            SampleFormat::F32 => output_stream::<f32>(
                &device,
                stream_config,
                buffer.clone(),
                sample_rate,
                channels,
                speed,
                cancelled.clone(),
            ),
            SampleFormat::I16 => output_stream::<i16>(
                &device,
                stream_config,
                buffer.clone(),
                sample_rate,
                channels,
                speed,
                cancelled.clone(),
            ),
            SampleFormat::I32 => output_stream::<i32>(
                &device,
                stream_config,
                buffer.clone(),
                sample_rate,
                channels,
                speed,
                cancelled.clone(),
            ),
            SampleFormat::U16 => output_stream::<u16>(
                &device,
                stream_config,
                buffer.clone(),
                sample_rate,
                channels,
                speed,
                cancelled.clone(),
            ),
            _ => return Err("The audio output format is not supported.".into()),
        }
        .map_err(|_| "The audio output stream could not start.".to_owned())?;
        stream.play().map_err(|_| "The audio output stream could not start.".to_owned())?;
        Ok(Self { _stream: stream, buffer })
    }

    fn push(&mut self, samples: &[i16], cancelled: &AtomicBool, active: &AtomicBool) {
        let mut offset = 0;
        while offset < samples.len() && !cancelled.load(Ordering::Acquire) {
            let mut buffer = self.buffer.lock().unwrap_or_else(PoisonError::into_inner);
            let room = PLAYBACK_BUFFER_LIMIT.saturating_sub(buffer.samples.len());
            if room == 0 {
                drop(buffer);
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            let count = room.min(samples.len() - offset);
            buffer.samples.extend(
                samples[offset..offset + count]
                    .iter()
                    .map(|sample| f32::from(*sample) / f32::from(i16::MAX)),
            );
            offset += count;
            active.store(true, Ordering::Release);
        }
    }

    fn finish(&mut self, cancelled: &AtomicBool) {
        while !cancelled.load(Ordering::Acquire) && !self.buffer.lock().unwrap_or_else(PoisonError::into_inner).samples.is_empty() {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn output_stream<T>(
    device: &Device,
    config: StreamConfig,
    buffer: Arc<Mutex<AudioBuffer>>,
    sample_rate: u32,
    channels: u16,
    speed: f32,
    cancelled: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error>
where
    T: Sample + SizedSample + FromSample<f32>,
{
    let channels = usize::from(channels).max(1);
    let step = ELEVENLABS_RATE as f32 / sample_rate.max(1) as f32 * speed;
    device.build_output_stream(
        config,
        move |output: &mut [T], _| {
            if cancelled.load(Ordering::Acquire) {
                output.fill(T::from_sample(0.0));
                return;
            }
            let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
            for frame in output.chunks_mut(channels) {
                let sample = buffer.next(step);
                for output in frame {
                    *output = T::from_sample(sample);
                }
            }
        },
        |_| {},
        None,
    )
}

fn speak_locally(text: &str, speed: f32, voice_slot: u8, cancelled: &AtomicBool, active: &AtomicBool) -> bool {
    let Ok(mut child) = local_speech(text, speed, voice_slot) else {
        return false;
    };
    active.store(true, Ordering::Release);
    loop {
        if cancelled.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Err(_) => return false,
            Ok(None) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn local_speech(text: &str, speed: f32, voice_slot: u8) -> Result<Child, String> {
    #[cfg(windows)]
    {
        use base64::Engine;
        use std::os::windows::process::CommandExt;

        let text = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
        let speed = speed.to_string();
        let script = format!(
            "Add-Type -AssemblyName System.Speech; $text = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{text}')); $speaker = New-Object System.Speech.Synthesis.SpeechSynthesizer; if ({voice_slot} -gt 0) {{ $voices = @($speaker.GetInstalledVoices() | Where-Object {{ $_.Enabled }} | ForEach-Object {{ $_.VoiceInfo.Name }}); if ($voices.Length -gt 0) {{ $speaker.SelectVoice($voices[[int](({voice_slot} - 1) % $voices.Length)]) }} }}; $speaker.Rate = [int]([math]::Round(({speed} - 1.0) * 10)); try {{ $speaker.Speak($text) }} finally {{ $speaker.Dispose() }}"
        );
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        return Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|error| format!("Windows speech could not start: {error}"));
    }
    #[cfg(target_os = "macos")]
    {
        let rate = ((175.0 * speed).round() as u32).to_string();
        let voice = macos_voice(voice_slot);
        let mut command = Command::new("/usr/bin/say");
        command.args(["-r", &rate]);
        if let Some(voice) = voice {
            command.args(["-v", &voice]);
        }
        return command
            .args([text])
            .spawn()
            .map_err(|error| format!("macOS speech could not start: {error}"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let rate = ((speed - 1.0) * 100.0).round() as i32;
        let rate = rate.to_string();
        return Command::new("spd-say")
            .args(["-r", &rate, text])
            .spawn()
            .map_err(|error| format!("System speech could not start: {error}"));
    }
}

#[cfg(target_os = "macos")]
fn macos_voice(slot: u8) -> Option<String> {
    if slot == 0 {
        return None;
    }
    static VOICES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let voices = VOICES.get_or_init(|| {
        let output = Command::new("/usr/bin/say").arg("-v").arg("?").output().ok();
        output
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|text| {
                text.lines()
                    .filter_map(|line| {
                        let words: Vec<_> = line.split_whitespace().collect();
                        let locale = words.iter().position(|word| {
                            let bytes = word.as_bytes();
                            bytes.len() == 5
                                && bytes.get(2) == Some(&b'_')
                                && bytes.get(0..2).is_some_and(|prefix| prefix.iter().all(u8::is_ascii_alphabetic))
                        })?;
                        if locale == 0 { None } else { Some(words[..locale].join(" ")) }
                    })
                    .filter(|voice| !voice.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    });
    (!voices.is_empty()).then(|| voices[usize::from(slot - 1) % voices.len()].clone())
}

#[cfg(test)]
mod tests {
    use super::{LISTEN_IN_VOICES, listen_in_voice_id};

    #[test]
    fn listen_in_uses_distinct_voice_ids_for_later_speakers() {
        assert_eq!(LISTEN_IN_VOICES.len(), 4);
        assert_ne!(listen_in_voice_id(1), listen_in_voice_id(2));
        assert_ne!(listen_in_voice_id(2), listen_in_voice_id(3));
        assert_ne!(listen_in_voice_id(3), listen_in_voice_id(4));
    }
}
