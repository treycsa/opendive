use opendive_core::{Phrases, Sound};

const RATE: u32 = 16_000;

/// Sound at one level, from 0 to 1, for so many milliseconds.
fn sound(level: f32, ms: u64) -> Sound {
    let samples = (u64::from(RATE) * ms / 1000) as usize;
    Sound::new(RATE, vec![(level * f32::from(i16::MAX)) as i16; samples])
}

fn quiet(ms: u64) -> Sound {
    sound(0.001, ms)
}

fn speech(ms: u64) -> Sound {
    speech_at_rate(RATE, ms)
}

fn speech_at_rate(rate: u32, ms: u64) -> Sound {
    let samples = (u64::from(rate) * ms / 1_000) as usize;
    let samples = (0..samples)
        .map(|index| {
            let time = index as f32 / rate as f32;
            let frequency = 145.0 + 18.0 * (std::f32::consts::TAU * 2.0 * time).sin();
            let fundamental = std::f32::consts::TAU * frequency * time;
            let voiced = fundamental.sin()
                + 0.55 * (2.0 * fundamental + 0.2).sin()
                + 0.32 * (3.0 * fundamental + 0.5).sin()
                + 0.16 * (5.0 * fundamental + 0.9).sin();
            let syllable = if (time * 4.0).fract() < 0.72 { 1.0 } else { 0.25 };
            (0.14 * syllable * voiced * f32::from(i16::MAX)) as i16
        })
        .collect();
    Sound::new(rate, samples)
}

fn noise(level: f32, ms: u64, seed: u32) -> Sound {
    let samples = (u64::from(RATE) * ms / 1_000) as usize;
    let mut state = seed.max(1);
    let samples = (0..samples)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let random = (state >> 1) as f32 / (u32::MAX >> 1) as f32 * 2.0 - 1.0;
            (level * random * f32::from(i16::MAX)) as i16
        })
        .collect();
    Sound::new(RATE, samples)
}

fn voice_with_noise(ms: u64, noise_level: f32, seed: u32) -> Sound {
    let voice = speech(ms);
    let noise = noise(noise_level, ms, seed);
    let samples = voice
        .samples()
        .iter()
        .zip(noise.samples())
        .map(|(&voice, &noise)| voice.saturating_add(noise))
        .collect();
    Sound::new(RATE, samples)
}

/// Everything heard, one sound after another, and the phrases that ended.
fn hear(phrases: &mut Phrases, sounds: &[Sound]) -> Vec<Sound> {
    sounds.iter().flat_map(|sound| phrases.hear(sound)).collect()
}

fn millis(sound: &Sound) -> u128 {
    sound.duration().as_millis()
}

#[test]
fn quiet_is_no_phrase() {
    let mut phrases = Phrases::default();

    assert_eq!(hear(&mut phrases, &[quiet(5_000)]), []);
    assert!(!phrases.speaking());
}

#[test]
fn a_phrase_ends_once_it_has_been_quiet_for_a_moment() {
    let mut phrases = Phrases::default();

    assert_eq!(hear(&mut phrases, &[quiet(1_000), speech(1_000), quiet(800)]), []);
    assert!(phrases.speaking());

    let ended = hear(&mut phrases, &[quiet(120)]);
    assert_eq!(ended.len(), 1);
    assert!(!phrases.speaking());
    // The quiet just before it, the words, and roughly the configured pause.
    assert!(millis(&ended[0]).abs_diff(300 + 1_000 + 900) <= 64);
    assert_eq!(ended[0].rate(), RATE);
}

#[test]
fn a_breath_between_words_does_not_end_it() {
    let mut phrases = Phrases::default();

    let ended = hear(&mut phrases, &[speech(500), quiet(600), speech(500), quiet(1_000)]);

    assert_eq!(ended.len(), 1);
    assert!(millis(&ended[0]).abs_diff(500 + 600 + 500 + 900) <= 64);
}

#[test]
fn two_things_said_are_two_phrases() {
    let mut phrases = Phrases::default();

    let ended = hear(&mut phrases, &[speech(500), quiet(1_500), speech(700), quiet(1_000)]);

    let durations = ended.iter().map(millis).collect::<Vec<_>>();
    assert_eq!(durations.len(), 2);
    assert!(durations[0].abs_diff(500 + 900) <= 64);
    assert!(durations[1].abs_diff(300 + 700 + 900) <= 64);
}

#[test]
fn it_does_not_matter_how_the_sound_is_cut_up() {
    let mut phrases = Phrases::default();
    // Seven milliseconds at a time: no call brings a whole piece.
    let mut ended = Vec::new();
    for sound in [speech(700), quiet(1_001)] {
        for part in sound.samples().chunks(112) {
            ended.extend(phrases.hear(&Sound::new(RATE, part.to_vec())));
        }
    }

    assert_eq!(ended.len(), 1);
    assert!(millis(&ended[0]).abs_diff(700 + 900) <= 64);
}

#[test]
fn a_knock_is_not_a_phrase() {
    let mut phrases = Phrases::default();

    assert_eq!(hear(&mut phrases, &[quiet(500), speech(100), quiet(1_000)]), []);
    assert!(!phrases.speaking());
}

#[test]
fn a_noisy_room_is_not_speech_but_talking_over_it_is() {
    let mut phrases = Phrases::default();

    assert_eq!(hear(&mut phrases, &[quiet(1_000)]), []);
    let background: Vec<Sound> = (0..20).map(|seed| noise(0.03, 2_000, seed + 1)).collect();
    let taken = hear(&mut phrases, &background);
    assert!(taken.is_empty());
    assert!(!phrases.speaking());

    let ended = hear(&mut phrases, &[voice_with_noise(600, 0.03, 101), noise(0.03, 2_000, 202)]);
    assert_eq!(ended.len(), 1);
}

#[test]
fn another_microphone_starts_again() {
    let mut phrases = Phrases::default();
    hear(&mut phrases, &[speech(500)]);

    let ended = phrases.hear(&Sound::new(8_000, vec![0; 8_000]));

    assert_eq!(ended, []);
    assert!(!phrases.speaking());
}

#[test]
fn a_44khz_mic_path_is_resampled_for_speech_detection() {
    let rate = 22_050;
    let quiet = Sound::new(rate, vec![0; rate as usize * 1_200 / 1_000]);
    let mut phrases = Phrases::default();

    let ended = hear(&mut phrases, &[speech_at_rate(rate, 600), quiet]);

    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].rate(), rate);
    assert!(millis(&ended[0]).abs_diff(600 + 900) <= 64);
}

#[test]
fn the_local_vad_separates_voice_from_background_noise() {
    let mut averages = Vec::new();
    for sound in [speech(1_000), noise(0.03, 1_000, 1337)] {
        let mut detector = earshot::Detector::default();
        let scores: Vec<f32> = sound
            .samples()
            .as_chunks::<256>()
            .0
            .iter()
            .map(|frame| detector.predict_i16(frame))
            .collect();
        averages.push(scores.iter().sum::<f32>() / scores.len() as f32);
    }
    assert!(averages[0] >= 0.6, "voice score was only {:.3}", averages[0]);
    assert!(averages[1] < 0.5, "noise score was {:.3}", averages[1]);
}
