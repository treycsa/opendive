//! Writes down sound files on this computer, by hand, with the real model, which is downloaded
//! first when it is not at `MODEL`. That is why this is an example and not a test.
//!
//!     cargo run -p opendive-whisper --example write_down -- MODEL SPEECH.wav...
//!
//! The files are plain 16-bit WAV files of one channel, which is what `probe hear` saves.

use std::error::Error;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use opendive_core::Sound;
use opendive_whisper::Whisper;
use opendive_whisper::download::{LENGTH, Web, download};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (model, files) = args.split_first().ok_or("Write it as: write_down MODEL SPEECH.wav...")?;
    let model = Path::new(model);
    let started = Instant::now();
    if !model.exists() {
        download(&Web::default(), model, &AtomicBool::new(false), |came| {
            eprint!("\r{}%", came * 100 / LENGTH);
        })?;
        eprintln!(" in {} ms", started.elapsed().as_millis());
    }
    let started = Instant::now();
    let mut whisper = Whisper::open(model, &[])?;
    println!("opened in {} ms on {}", started.elapsed().as_millis(), whisper.backend());
    for file in files {
        let bytes = std::fs::read(file)?;
        let rate = bytes.get(24..28).ok_or("That is not a WAV file.")?;
        let data = bytes.windows(4).position(|name| name == b"data").ok_or("That is not a WAV file.")?;
        let samples = bytes.get(data + 8..).unwrap_or_default().as_chunks().0;
        let sound = Sound::new(
            u32::from_le_bytes([rate[0], rate[1], rate[2], rate[3]]),
            samples.iter().map(|&sample| i16::from_le_bytes(sample)).collect(),
        );
        let started = Instant::now();
        let words = whisper.words(&sound)?;
        println!(
            "{} ms of sound in {} ms: {words}",
            sound.duration().as_millis(),
            started.elapsed().as_millis()
        );
    }
    Ok(())
}
