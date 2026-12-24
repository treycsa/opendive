//! What an open microphone hears, cut into the things a person said: a phrase starts when the
//! sound gets loud and ends once it has been quiet for a moment. Quiet is never kept, so it is
//! never sent anywhere.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sound::Sound;

/// The sound is judged in pieces this long.
const PIECE: Duration = Duration::from_millis(20);

/// How much of the quiet before a phrase is kept with it, so its first sound is whole.
const LEAD: Duration = Duration::from_millis(300);

/// A phrase with less loud sound than this is a knock or a key, not a word.
const SHORTEST: Duration = Duration::from_millis(200);

/// A phrase is cut here even with no pause, so sound that never stops is not kept without end.
const LONGEST: Duration = Duration::from_secs(30);

/// How fast the level of the room follows the quiet pieces, from 0 to 1.
const ROOM_FOLLOWS: f32 = 0.1;

/// The lowest sound level that starts a phrase.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpeechThreshold {
    Quiet,
    #[default]
    Normal,
    Loud,
}

impl SpeechThreshold {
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

/// Voice activity preferences. Defaults keep the detector's earlier behavior.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhraseSettings {
    pub threshold: SpeechThreshold,
    pub noise_filter: NoiseFilter,
    pub pause: PhrasePause,
}

#[derive(Debug, Default)]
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
        Self { settings, ..Self::default() }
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
        let piece = samples_in(self.rate, PIECE).max(1);
        self.rest.extend_from_slice(sound.samples());
        let whole = self.rest.len() - self.rest.len() % piece;
        let heard: Vec<i16> = self.rest.drain(..whole).collect();
        heard.chunks_exact(piece).filter_map(|piece| self.take(piece)).collect()
    }

    /// Whether someone is in the middle of saying something.
    pub fn speaking(&self) -> bool {
        self.phrase.is_some()
    }

    /// Takes one piece, and gives the phrase it ended, if it ended one worth keeping.
    fn take(&mut self, piece: &[i16]) -> Option<Sound> {
        let level = level(piece);
        let loud = level > self.settings.threshold.level().max(self.room * self.settings.noise_filter.multiplier());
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
