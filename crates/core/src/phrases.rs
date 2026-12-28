//! What an open microphone hears, cut into the things a person said: a phrase starts when a local
//! speech detector finds a voice above the user's level and noise settings, then ends after a
//! quiet moment. Quiet is never kept, so it is never sent anywhere.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sound::Sound;

/// The sound is judged in pieces this long.
const PIECE: Duration = Duration::from_millis(16);

/// How much of the quiet before a phrase is kept with it, so its first sound is whole.
const LEAD: Duration = Duration::from_millis(300);

/// A phrase with less loud sound than this is a knock or a key, not a word.
const SHORTEST: Duration = Duration::from_millis(200);

/// A phrase is cut here even with no pause, so sound that never stops is not kept without end.
const LONGEST: Duration = Duration::from_secs(30);

/// How fast the level of the room follows the quiet pieces, from 0 to 1.
const ROOM_FOLLOWS: f32 = 0.1;

/// The lowest VAD confidence that starts a phrase.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpeechThreshold {
    Quiet,
    #[default]
    Normal,
    Loud,
}

impl SpeechThreshold {
    fn probability(self) -> f32 {
        match self {
            Self::Quiet => 0.35,
            Self::Normal => 0.5,
            Self::Loud => 0.65,
        }
    }

    fn level(self) -> f32 {
        match self {
            Self::Quiet => 0.005,
            Self::Normal => 0.01,
            Self::Loud => 0.02,
        }
    }
}

/// How far a sound must rise above the room before it counts as speech.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoiseFilter {
    Less,
    #[default]
    Balanced,
    More,
}

impl NoiseFilter {
    fn multiplier(self) -> f32 {
        match self {
            Self::Less => 1.5,
            Self::Balanced => 3.0,
            Self::More => 6.0,
        }
    }
}

/// How long the microphone waits after speech before sending a phrase to transcription.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PhrasePause {
    Short,
    #[default]
    Normal,
    Long,
}

impl PhrasePause {
    fn duration(self) -> Duration {
        match self {
            Self::Short => Duration::from_millis(500),
            Self::Normal => Duration::from_millis(900),
            Self::Long => Duration::from_millis(1400),
        }
    }
}

/// Voice activity preferences for hands-free phrases.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhraseSettings {
    pub threshold: SpeechThreshold,
    pub noise_filter: NoiseFilter,
    pub pause: PhrasePause,
}

#[derive(Default)]
pub struct Phrases {
    settings: PhraseSettings,
    /// Samples a second of the sound heard so far.
    rate: u32,
    /// Samples that are not a whole piece yet.
    rest: Vec<i16>,
    /// The newest quiet, at most [`LEAD`] of it.
    lead: VecDeque<i16>,
    /// The phrase being said, or nothing between phrases.
    phrase: Option<Phrase>,
    /// The level of the room when nobody speaks.
    room: f32,
    /// Speech probability from the local, streaming VAD.
    detector: earshot::Detector,
}

impl std::fmt::Debug for Phrases {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Phrases")
            .field("settings", &self.settings)
            .field("rate", &self.rate)
            .field("speaking", &self.speaking())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Phrase {
    samples: Vec<i16>,
    /// How many of its pieces were loud.
    loud: usize,
    /// How many quiet pieces came last, one after another.
    quiet: usize,
    /// The levels of all its pieces, added up.
    levels: f32,
    pieces: usize,
}

impl Phrases {
    /// Uses the supplied preferences for phrases heard from now on.
    pub fn with_settings(settings: PhraseSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    /// Takes the next sound the microphone heard and gives the phrases that ended in it, oldest
    /// first. A phrase still being said is given by a later call.
    pub fn hear(&mut self, sound: &Sound) -> Vec<Sound> {
        if sound.rate() != self.rate {
            // Another microphone: what the old one left half-said cannot be joined to it.
            *self = Self {
                rate: sound.rate(),
                settings: self.settings,
                ..Self::default()
            };
        }
        let piece_len = samples_in(self.rate, PIECE).max(1);
        self.rest.extend_from_slice(sound.samples());
        let whole = self.rest.len() - self.rest.len() % piece_len;
        let heard: Vec<i16> = self.rest.drain(..whole).collect();
        heard.chunks_exact(piece_len).filter_map(|piece| self.take(piece)).collect()
    }

    /// Whether someone is in the middle of saying something.
    pub fn speaking(&self) -> bool {
        self.phrase.is_some()
    }

    /// Takes one piece, and gives the phrase it ended, if it ended one worth keeping.
    fn take(&mut self, piece: &[i16]) -> Option<Sound> {
        let level = level(piece);
        let score = self.detector.predict_i16(&vad_frame(piece));
        let voice = score >= self.settings.threshold.probability();
        let loud = voice
            && level
                > self
                    .settings
                    .threshold
                    .level()
                    .max(self.room * self.settings.noise_filter.multiplier());
        let Some(phrase) = &mut self.phrase else {
            if loud {
                let mut phrase = Phrase::default();
                phrase.samples.extend(self.lead.drain(..));
                phrase.add(piece, level, true);
                self.phrase = Some(phrase);
            } else {
                self.room += (level - self.room) * ROOM_FOLLOWS;
                self.lead.extend(piece);
                let over = self.lead.len().saturating_sub(samples_in(self.rate, LEAD));
                self.lead.drain(..over);
            }
            return None;
        };

        phrase.add(piece, level, loud);
        let paused = phrase.quiet * piece.len() >= samples_in(self.rate, self.settings.pause.duration());
        let full = phrase.samples.len() >= samples_in(self.rate, LONGEST);
        if !paused && !full {
            return None;
        }
        let phrase = self.phrase.take()?;
        if full {
            // It never paused, so it may be the room that got louder, as when a fan starts.
            // What it sounded like is the room from now on, and only more than that is loud.
            self.room = phrase.levels / phrase.pieces as f32;
        }
        let said = phrase.loud * piece.len() >= samples_in(self.rate, SHORTEST);
        said.then(|| Sound::new(self.rate, phrase.samples))
    }
}

/// Earshot consumes a 16 ms, 16 kHz frame. The microphone is already reduced to roughly speech
/// rate, but devices such as 44.1 kHz inputs leave it at 22.05 kHz, so resample each VAD frame.
fn vad_frame(piece: &[i16]) -> [i16; 256] {
    let mut frame = [0; 256];
    if piece.len() <= 1 {
        return frame;
    }
    let last = piece.len() - 1;
    let denominator = (frame.len() - 1) as f64;
    for (index, output) in frame.iter_mut().enumerate() {
        let position = index as f64 * last as f64 / denominator;
        let left = position.floor() as usize;
        let right = (left + 1).min(last);
        let fraction = position - left as f64;
        *output = (f64::from(piece[left]) * (1.0 - fraction) + f64::from(piece[right]) * fraction).round() as i16;
    }
    frame
}

/// How many samples that much time is.
fn samples_in(rate: u32, time: Duration) -> usize {
    (f64::from(rate) * time.as_secs_f64()).round() as usize
}

impl Phrase {
    fn add(&mut self, piece: &[i16], level: f32, loud: bool) {
        self.samples.extend_from_slice(piece);
        self.levels += level;
        self.pieces += 1;
        if loud {
            self.loud += 1;
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
    }
}

/// How loud a piece is, from 0 to 1: the root of the mean of its samples squared.
fn level(piece: &[i16]) -> f32 {
    let squares: f64 = piece.iter().map(|&sample| f64::from(sample).powi(2)).sum();
    ((squares / piece.len().max(1) as f64).sqrt() / f64::from(i16::MAX)) as f32
}
