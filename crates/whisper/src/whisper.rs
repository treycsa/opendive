//! The model at work: sound in, words out.

use std::fs;
use std::path::Path;

use candle_core::{D, DType, Device, IndexOp, Tensor};
use candle_nn::{VarBuilder, ops::softmax};
use candle_transformers::models::whisper::{CHUNK_LENGTH, Config, HOP_LENGTH, SAMPLE_RATE, audio, model};
use opendive_core::Sound;

use crate::file::{self, Parts};
use crate::{WhisperError, language};

/// The marks the model reads and writes beside words, as numbered in the models that know many
/// languages. The first language comes after `START`.
const END: u32 = 50257;
const START: u32 = 50258;
const WRITE_DOWN: u32 = 50359;
const SAID_BEFORE: u32 = 50361;
const NOTHING_SAID: u32 = 50362;
const NO_TIMES: u32 = 50363;

/// What the model is told was said before, so that it expects things to do on a computer. Without it,
/// "scroll down" came out of a real microphone as "fold down". The model may repeat it, so it is only
/// words, and nothing in it can be done.
const HINT: &str =
    " Words about a computer: scroll, click, type, press, open, close, button, window, tab, folder, file, app, Windows settings.";

/// How many pieces and marks such a model has.
const VOCABULARY: usize = 51865;

/// The model is made to look at 30 seconds at a time. Shown less, it answers much faster, and
/// needs only some quiet after the words.
const SHORTEST_LOOK: usize = 6;
const QUIET_AFTER: usize = 2;
/// Spoken stop commands are checked from a short tail while another voice is playing. Keeping
/// this window small avoids making interruption detection wait on the rest of an utterance.
const STOP_ONLY_SECONDS: usize = 3;

/// It looks at the sound this many times a second.
const LOOKS: usize = SAMPLE_RATE / HOP_LENGTH;

/// Nobody says more pieces of words than this in a second. A model that writes more goes round in
/// circles.
const FASTEST: usize = 10;

/// Nothing was said when the model thinks so with this likelihood. It writes a word or two all the
/// same, and those must never be taken for something a person asked for. With speech, also in a
/// noisy room, it was under 0.1 when tried, and with hums, knocks and fans over 0.5.
const LIKELY_NOTHING: f32 = 0.4;

pub struct Whisper {
    model: model::Whisper,
    device: Device,
    backend: &'static str,
    config: Config,
    filters: Vec<f32>,
    pieces: Vec<Vec<u8>>,
    /// The numbers of the languages that may be spoken.
    languages: Vec<u32>,
    /// What the words are written after: the hint, where there is one, and `START`.
    opening: Vec<u32>,
}

impl Whisper {
    /// Reads the model from its file. `languages` are those of the person's computer, named as in
    /// `en-US`: what is said is taken to be in one of them, or in English.
    pub fn open(path: &Path, languages: &[String]) -> Result<Self, WhisperError> {
        Self::open_with_language(path, languages, None)
    }

    /// Reads the model and uses `language` alone when one was selected, or the computer's
    /// languages when it is left on automatic selection.
    pub fn open_with_language(path: &Path, locales: &[String], language: Option<&str>) -> Result<Self, WhisperError> {
        let selected = language
            .map(|language| language::number(language).ok_or_else(|| WhisperError::Language(language.to_owned())))
            .transpose()?;
        let bytes = fs::read(path).map_err(|error| WhisperError::File(error.to_string()))?;
        let Parts {
            config,
            filters,
            pieces,
            weights,
        } = file::read(&bytes)?;
        if config.vocab_size != VOCABULARY || pieces.len() < END as usize {
            return Err(WhisperError::File("it is for another kind of model".to_owned()));
        }
        let (device, backend) = inference_device();
        let weights = VarBuilder::from_tensors(weights, DType::F32, &device);
        let model = model::Whisper::load(&weights, config.clone()).map_err(|error| WhisperError::File(error.to_string()))?;
        let languages = selected.map_or_else(|| language::spoken(locales), |number| vec![number]);
        let mut opening = Vec::new();
        // The hint is in English, and would pull another language towards it.
        if languages.len() == 1 && languages.first() == Some(&0) {
            opening.push(SAID_BEFORE);
            opening.extend(in_pieces(HINT, &pieces[..END as usize]));
        }
        opening.push(START);
        Ok(Self {
            model,
            device,
            backend,
            config,
            filters,
            pieces,
            languages,
            opening,
        })
    }

    /// The accelerator selected for local speech recognition, or CPU after a safe fallback.
    pub fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn supports_language(language: &str) -> bool {
        language::number(language).is_some()
    }

    pub fn canonical_language(language: &str) -> Option<&'static str> {
        language::canonical(language)
    }

    pub fn language_codes() -> Vec<&'static str> {
        language::codes()
    }

    /// The words said in `sound`, of which the first 30 seconds are heard. Empty when there were none.
    pub fn words(&mut self, sound: &Sound) -> Result<String, WhisperError> {
        self.write_down(&at_rate(sound, SAMPLE_RATE), true)
            .map_err(|error| WhisperError::Failed(error.to_string()))
    }

    /// The words at the end of a phrase that might interrupt speech. This is deliberately a
    /// short, single-pass check; a slow stop detector would make hands-free conversation feel stuck.
    pub fn stop_words(&mut self, sound: &Sound) -> Result<String, WhisperError> {
        let samples = at_rate(sound, SAMPLE_RATE);
        let from = samples.len().saturating_sub(STOP_ONLY_SECONDS * SAMPLE_RATE);
        self.write_down(&samples[from..], false)
            .map_err(|error| WhisperError::Failed(error.to_string()))
    }

    fn write_down(&mut self, samples: &[f32], retry_full_context: bool) -> candle_core::Result<String> {
        let samples = &samples[..samples.len().min(CHUNK_LENGTH * SAMPLE_RATE)];
        let seconds = samples.len().div_ceil(SAMPLE_RATE);
        let most = (seconds * FASTEST).min(self.config.max_target_positions / 2);
        let short_look = (seconds + QUIET_AFTER).clamp(SHORTEST_LOOK, CHUNK_LENGTH);
        let looks = if retry_full_context && short_look < CHUNK_LENGTH {
            vec![short_look, CHUNK_LENGTH]
        } else {
            vec![short_look]
        };
        for look in looks {
            let seen = self.look(samples, look)?;
            if let Some(written) = self.write(&seen, most)? {
                return Ok(said(&written));
            }
            // It went round in circles. Shown all it is made for, it seldom does.
        }
        Ok(String::new())
    }

    /// Writes down what is in the sound, in at most this many pieces. Nothing when that was not enough.
    fn write(&mut self, seen: &Tensor, most: usize) -> candle_core::Result<Option<String>> {
        let first = softmax(&self.after(&[START], seen, true)?, D::Minus1)?.to_vec1::<f32>()?;
        // This is asked without the hint: with it, the model takes any noise for words.
        if first[NOTHING_SAID as usize] > LIKELY_NOTHING {
            return Ok(Some(String::new()));
        }
        let language = self
            .languages
            .iter()
            .map(|number| START + 1 + number)
            .max_by(|&a, &b| first[a as usize].total_cmp(&first[b as usize]))
            .unwrap_or(START + 1);

        let mut written = self.opening.clone();
        written.extend([language, WRITE_DOWN, NO_TIMES]);
        let mut words = Vec::new();
        for _ in 0..=most {
            // Of the marks, only the end is for the model to write here.
            let next = self.after(&written, seen, false)?.i(..=END as usize)?;
            let piece = next.argmax(D::Minus1)?.to_scalar::<u32>()?;
            if piece == END {
                return Ok(Some(String::from_utf8_lossy(&words).into_owned()));
            }
            written.push(piece);
            words.extend_from_slice(&self.pieces[piece as usize]);
        }
        Ok(None)
    }

    /// What the model makes of the first `seconds` of the sound.
    fn look(&mut self, samples: &[f32], seconds: usize) -> candle_core::Result<Tensor> {
        let looks = audio::pcm_to_mel(&self.config, samples, &self.filters);
        let shape = (1, self.config.num_mel_bins, looks.len() / self.config.num_mel_bins);
        let looks = Tensor::from_vec(looks, shape, &self.device)?.narrow(2, 0, seconds * LOOKS)?;
        self.model.encoder.forward(&looks, true)
    }

    /// How likely each piece and mark is to come after those `written`.
    fn after(&mut self, written: &[u32], seen: &Tensor, new_sound: bool) -> candle_core::Result<Tensor> {
        let written = Tensor::new(written, &self.device)?.unsqueeze(0)?;
        let thought = self.model.decoder.forward(&written, seen, new_sound)?;
        let last = thought.dim(1)? - 1;
        self.model.decoder.final_linear(&thought.i((.., last..))?)?.i((0, 0))
    }
}

fn inference_device() -> (Device, &'static str) {
    #[cfg(all(target_os = "windows", feature = "cuda"))]
    if let Ok(device) = Device::cuda_if_available(0)
        && !device.is_cpu()
    {
        return (device, "CUDA");
    }

    #[cfg(target_os = "macos")]
    if let Ok(device) = Device::metal_if_available(0)
        && !device.is_cpu()
    {
        return (device, "Metal");
    }

    (Device::Cpu, "CPU")
}

/// The numbers of the pieces that spell `text`, taking the longest that fits each time.
fn in_pieces(text: &str, pieces: &[Vec<u8>]) -> Vec<u32> {
    let mut rest = text.as_bytes();
    let mut spelled = Vec::new();
    while let Some((number, piece)) = (0..)
        .zip(pieces)
        .filter(|(_, piece)| !piece.is_empty() && rest.starts_with(piece))
        .max_by_key(|(_, piece)| piece.len())
    {
        spelled.push(number);
        rest = &rest[piece.len()..];
    }
    spelled
}

/// The sound at `rate` samples a second, from -1 to 1.
fn at_rate(sound: &Sound, rate: usize) -> Vec<f32> {
    let samples = sound.samples();
    let sample = |at: usize| samples.get(at).map_or(0.0, |&sample| f32::from(sample) / f32::from(i16::MAX));
    let step = f64::from(sound.rate()) / rate as f64;
    (0..(samples.len() as f64 / step) as usize)
        .map(|moment| {
            let place = moment as f64 * step;
            let before = place as usize;
            let past = (place - before as f64) as f32;
            sample(before) * (1.0 - past) + sample(before + 1) * past
        })
        .collect()
}

/// Only what was said. The model also writes what it heard besides, as in `(door closes)` or
/// `[Music]`, and that must never be taken for something a person asked for.
fn said(written: &str) -> String {
    let mut inside = false;
    let said: String = written
        .chars()
        .filter(|letter| match letter {
            '(' | '[' => {
                inside = true;
                false
            }
            ')' | ']' => {
                inside = false;
                false
            }
            _ => !inside && !matches!(letter, '♪' | '*'),
        })
        .collect();
    if !said.contains(char::is_alphanumeric) {
        return String::new();
    }
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_heard_besides_words_is_left_out() {
        assert_eq!(said(" (crickets chirping)"), "");
        assert_eq!(said(" [Music] Scroll down."), "Scroll down.");
        assert_eq!(said(" ♪♪ ..."), "");
        assert_eq!(said(" Open Notepad."), "Open Notepad.");
        assert_eq!(said(" नीचे जाओ"), "नीचे जाओ");
    }

    #[test]
    fn text_is_spelled_with_the_longest_pieces() {
        let pieces = ["", "a", "ab", "abc", "d"].map(|piece| piece.as_bytes().to_vec());

        assert_eq!(in_pieces("abcdab", &pieces), [3, 4, 2]);
    }

    #[test]
    fn sound_is_brought_to_the_rate_the_model_hears() {
        let heard = at_rate(&Sound::new(22_050, vec![i16::MAX; 22_050]), SAMPLE_RATE);

        assert_eq!(heard.len(), SAMPLE_RATE);
        assert!(heard[..SAMPLE_RATE - 1].iter().all(|&sample| (sample - 1.0).abs() < 0.001));
    }

    #[test]
    fn sound_already_at_that_rate_is_left_as_it_is() {
        let heard = at_rate(&Sound::new(16_000, vec![0, i16::MAX, -i16::MAX]), SAMPLE_RATE);

        assert_eq!(heard, [0.0, 1.0, -1.0]);
    }
}
