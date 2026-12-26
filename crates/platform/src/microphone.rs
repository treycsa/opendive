//! The microphone, with `cpal`: Windows, macOS and Linux behind one call.

use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig};
use opendive_core::{DesktopError, Sound};

/// The most that is kept, in seconds. Listening that nobody ended stops growing here.
const LONGEST_SECS: usize = 120;

/// What was heard so far: for each moment one sample per channel, from -1 to 1.
type Heard = Arc<Mutex<Vec<f32>>>;

/// Aggregate capture activity. It never retains or exposes audio samples.
#[derive(Default)]
struct CaptureStats {
    callbacks: AtomicU64,
    sample_values: AtomicU64,
    nonzero_values: AtomicU64,
}

impl CaptureStats {
    fn record(&self, sample_values: usize, nonzero_values: u64) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        self.sample_values.fetch_add(sample_values as u64, Ordering::Relaxed);
        self.nonzero_values.fetch_add(nonzero_values, Ordering::Relaxed);
    }
}

/// Privacy-safe aggregate health for one open microphone stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputHealth {
    pub device: String,
    pub rate: u32,
    pub channels: u16,
    pub format: String,
    pub callbacks: u64,
    pub sample_values: u64,
    pub nonzero_values: u64,
}

/// An input device's stable CPAL identifier and display name. The name is checked again when
/// opening it so an identifier that is unexpectedly reused cannot silently select another device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
}

/// The microphone, listening. It listens from when it starts until it is finished or dropped,
/// and at no other time.
pub struct Listening {
    /// The open microphone. Dropping it closes the microphone.
    stream: Stream,
    /// WASAPI can leave capture callbacks idle until a render stream starts. Keeping a silent
    /// output stream alive on Windows wakes the shared audio engine for hands-free capture.
    #[cfg(windows)]
    _silent_output: Option<Stream>,
    heard: Heard,
    /// A runtime failure reported by the microphone stream, if one has occurred.
    error: Arc<Mutex<Option<String>>>,
    stats: Arc<CaptureStats>,
    device: String,
    format: String,
    rate: u32,
    channels: u16,
}

impl Listening {
    /// Opens the microphone the system has chosen and starts keeping what it hears.
    pub fn start() -> Result<Self, DesktopError> {
        Self::start_with_device(None)
    }

    /// Opens the named input device, or the system's chosen one when `name` is absent.
    pub fn start_with_device(selected: Option<&InputDevice>) -> Result<Self, DesktopError> {
        let host = cpal::default_host();
        #[cfg(windows)]
        let silent_output = silent_output();
        let device = match selected {
            Some(selected) => {
                let id = DeviceId::from_str(&selected.id).map_err(failed)?;
                host.device_by_id(&id)
                    .filter(|device| device.description().is_ok_and(|description| description.name() == selected.name))
                    .ok_or_else(|| DesktopError::Microphone(format!("the selected input device {:?} is unavailable", selected.name)))?
            }
            None => {
                #[cfg(windows)]
                {
                    // CPAL 0.18.2's dynamic default-device activation can fail after Windows
                    // endpoint callbacks leave a pool thread in an incompatible COM apartment.
                    // Resolve the current default to a concrete endpoint for this listening
                    // session; a later session resolves the then-current default again.
                    let default = host.default_input_device().ok_or(DesktopError::NoMicrophone)?;
                    let id = default.id().map_err(failed)?;
                    host.device_by_id(&id).ok_or(DesktopError::NoMicrophone)?
                }
                #[cfg(not(windows))]
                {
                    host.default_input_device().ok_or(DesktopError::NoMicrophone)?
                }
            }
        };
        let config = device.default_input_config().map_err(failed)?;
        let (rate, channels) = (config.sample_rate(), config.channels());
        let format = format!("{:?}", config.sample_format());
        let device_name = device
            .description()
            .map(|description| description.name().to_owned())
            .unwrap_or_else(|_| "unnamed input".to_owned());
        let most = rate as usize * usize::from(channels) * LONGEST_SECS;
        let heard = Heard::default();
        let error = Arc::new(Mutex::new(None));
        let stats = Arc::new(CaptureStats::default());
        let stream = match config.sample_format() {
            SampleFormat::F32 => open::<f32>(&device, config, heard.clone(), error.clone(), stats.clone(), most),
            SampleFormat::I32 => open::<i32>(&device, config, heard.clone(), error.clone(), stats.clone(), most),
            SampleFormat::I16 => open::<i16>(&device, config, heard.clone(), error.clone(), stats.clone(), most),
            SampleFormat::I8 => open::<i8>(&device, config, heard.clone(), error.clone(), stats.clone(), most),
            other => Err(DesktopError::Microphone(format!(
                "it gives sound as {other}, which is not read yet"
            ))),
        }?;
        stream.play().map_err(failed)?;
        Ok(Self {
            stream,
            #[cfg(windows)]
            _silent_output: silent_output,
            heard,
            error,
            stats,
            device: device_name,
            format,
            rate,
            channels,
        })
    }

    /// Gives what it heard since it started, or since it was last asked, and goes on listening.
    /// Asked often, it never reaches the most that is kept.
    pub fn take(&self) -> Sound {
        let heard = std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner));
        Sound::from_microphone(self.rate, self.channels, &heard)
    }

    /// Returns a runtime error reported by the microphone stream, if one has occurred.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Returns aggregate stream activity without returning any recorded audio.
    pub fn health(&self) -> InputHealth {
        InputHealth {
            device: self.device.clone(),
            rate: self.rate,
            channels: self.channels,
            format: self.format.clone(),
            callbacks: self.stats.callbacks.load(Ordering::Relaxed),
            sample_values: self.stats.sample_values.load(Ordering::Relaxed),
            nonzero_values: self.stats.nonzero_values.load(Ordering::Relaxed),
        }
    }

    /// Closes the microphone and gives what it heard.
    pub fn finish(self) -> Sound {
        drop(self.stream);
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        Sound::from_microphone(self.rate, self.channels, &heard)
    }
}

/// Starts the default render endpoint with silence so WASAPI continues to signal capture frames.
#[cfg(windows)]
fn silent_output() -> Option<Stream> {
    let host = cpal::default_host();
    let default = host.default_output_device()?;
    let id = default.id().ok()?;
    let device = host.device_by_id(&id)?;
    let config = device.default_output_config().ok()?;
    let stream_config = config.config();
    let stream = match config.sample_format() {
        SampleFormat::F32 => silent::<f32>(&device, stream_config),
        SampleFormat::I16 => silent::<i16>(&device, stream_config),
        SampleFormat::I32 => silent::<i32>(&device, stream_config),
        SampleFormat::U16 => silent::<u16>(&device, stream_config),
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(stream)
}

#[cfg(windows)]
fn silent<T>(device: &Device, config: cpal::StreamConfig) -> Result<Stream, cpal::Error>
where
    T: Sample + SizedSample,
{
    device.build_output_stream(config, |samples: &mut [T], _| samples.fill(T::EQUILIBRIUM), |_| {}, None)
}

/// The names of the available input devices.
pub fn input_devices() -> Result<Vec<InputDevice>, DesktopError> {
    cpal::default_host()
        .input_devices()
        .map_err(|error| DesktopError::Microphone(error.to_string()))
        .map(|devices| {
            devices
                .filter_map(|device| {
                    let id = device.id().ok()?.to_string();
                    let name = device.description().ok()?.name().to_owned();
                    Some(InputDevice { id, name })
                })
                .collect()
        })
}

/// Opens the microphone for samples of the kind `T`, each kept as a number from -1 to 1.
fn open<T>(
    device: &Device,
    config: SupportedStreamConfig,
    heard: Heard,
    error: Arc<Mutex<Option<String>>>,
    stats: Arc<CaptureStats>,
    most: usize,
) -> Result<Stream, DesktopError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config.into(),
            move |samples: &[T], _: &_| {
                let nonzero = samples.iter().filter(|&&sample| f32::from_sample(sample) != 0.0).count() as u64;
                stats.record(samples.len(), nonzero);
                let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
                let room = most.saturating_sub(heard.len());
                heard.extend(samples.iter().take(room).map(|&sample| f32::from_sample(sample)));
            },
            // A microphone pulled out in the middle of a word leaves what was heard until then,
            // and exposes fatal failures so the caller can distinguish them from silence. WASAPI
            // reports a buffer discontinuity as Xrun and continues delivering frames afterward.
            move |failure| {
                if failure.kind() != ErrorKind::Xrun {
                    *error.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!("The microphone stream failed: {failure}"));
                }
            },
            None,
        )
        .map_err(failed)
}

fn failed(error: cpal::Error) -> DesktopError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => DesktopError::NoMicrophone,
        ErrorKind::PermissionDenied => {
            DesktopError::Microphone("opendive does not have permission. Allow it in the system's privacy settings.".into())
        }
        _ => DesktopError::Microphone(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::CaptureStats;

    #[test]
    fn capture_stats_count_activity_without_retaining_samples() {
        let stats = CaptureStats::default();
        stats.record(4, 2);
        stats.record(3, 1);

        assert_eq!(stats.callbacks.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(stats.sample_values.load(std::sync::atomic::Ordering::Relaxed), 7);
        assert_eq!(stats.nonzero_values.load(std::sync::atomic::Ordering::Relaxed), 3);
    }
}
