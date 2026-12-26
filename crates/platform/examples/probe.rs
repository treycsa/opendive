//! Tries the real screen, mouse and microphone by hand.
//!
//! ```sh
//! cargo run -p opendive-platform --example probe -- displays
//! cargo run -p opendive-platform --example probe -- shot screen.png [max width]
//! cargo run -p opendive-platform --example probe -- pointer                 # where the pointer is
//! cargo run -p opendive-platform --example probe -- act "move 640 360"      # dry-run
//! cargo run -p opendive-platform --example probe -- drive "click 640 360"   # really clicks
//! cargo run -p opendive-platform --example probe -- controls [seconds]      # of the window in front
//! cargo run -p opendive-platform --example probe -- weigh "key alt+f4" [seconds]   # whether it is asked about
//! cargo run -p opendive-platform --example probe -- apps                    # what `open` can start
//! cargo run -p opendive-platform --example probe -- hear speech.wav [seconds]
//! ```
//!
//! `act` and `drive` point at places on a 1280-wide picture of the main display, or at a control by its
//! number: `drive "click #12"`.
//! `controls` waits for the seconds first, to bring a window in front.

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use opendive_core::{Executor, Launcher, Mode, Screen, Session};
use opendive_platform::{InputDevice, Listening, SystemControls, SystemInput, SystemLauncher, SystemScreen, input_devices};

/// The width of the picture `act` and `drive` point at.
const FRAME_WIDTH: u32 = 1280;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    let executor = Executor::new(SystemInput)
        .with_controls(SystemControls::default())
        .with_launcher(SystemLauncher);
    let mut session = Session::new(SystemScreen, executor);
    match args {
        ["displays"] => {
            for display in SystemScreen.displays().map_err(|error| error.to_string())? {
                println!("{display:?}");
            }
        }
        ["inputs"] => {
            let default = cpal::default_host()
                .default_input_device()
                .and_then(|device| device.description().ok().map(|description| description.name().to_owned()));
            println!("default\t{}", default.as_deref().unwrap_or("none"));
            for input in input_devices().map_err(|error| error.to_string())? {
                println!("{}\t{}", input.id, input.name);
            }
        }
        ["meter", rest @ ..] => {
            let seconds = rest
                .first()
                .map_or(Ok(8), |seconds| seconds.parse())
                .map_err(|_| "The seconds must be a number.")?;
            let listening = Listening::start().map_err(|error| error.to_string())?;
            meter(listening, seconds);
        }
        ["meter-device", id, name, rest @ ..] => {
            let seconds = rest
                .first()
                .map_or(Ok(8), |seconds| seconds.parse())
                .map_err(|_| "The seconds must be a number.")?;
            let selected = InputDevice {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
            };
            let listening = Listening::start_with_device(Some(&selected)).map_err(|error| error.to_string())?;
            meter(listening, seconds);
        }
        ["shot", path, rest @ ..] => {
            let max_width = rest
                .first()
                .map_or(Ok(u32::MAX), |width| width.parse())
                .map_err(|_| "The width must be a number.")?;
            let started = Instant::now();
            let frame = session.look(max_width).map_err(|error| error.to_string())?;
            let took = started.elapsed();
            std::fs::write(path, frame.png().map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
            let size = frame.size();
            println!("{}×{} in {} ms, saved to {path}", size.width, size.height, took.as_millis());
        }
        ["pointer"] => println!("{:?}", session.pointer().map_err(|error| error.to_string())?),
        ["controls", rest @ ..] => {
            let seconds: u64 = rest
                .first()
                .map_or(Ok(0), |seconds| seconds.parse())
                .map_err(|_| "The seconds must be a number.")?;
            thread::sleep(Duration::from_secs(seconds));
            session.look(FRAME_WIDTH).map_err(|error| error.to_string())?;
            let started = Instant::now();
            let controls = session.list_controls();
            let took = started.elapsed();
            print!("{controls}");
            println!("{} controls in {} ms", controls.lines().count(), took.as_millis());
        }
        ["weigh", line, rest @ ..] => {
            let seconds: u64 = rest
                .first()
                .map_or(Ok(0), |seconds| seconds.parse())
                .map_err(|_| "The seconds must be a number.")?;
            thread::sleep(Duration::from_secs(seconds));
            session.set_mode(Mode::Drive);
            session.look(FRAME_WIDTH).map_err(|error| error.to_string())?;
            session.list_controls();
            for _ in 0..5 {
                let started = Instant::now();
                let danger = session.weigh(line).map_err(|error| error.to_string())?;
                let took = started.elapsed();
                println!("{:?} in {took:?}", danger.map(|danger| (danger.risk, danger.question)));
            }
        }
        [mode @ ("act" | "drive"), line] => {
            session.set_mode(if *mode == "drive" { Mode::Drive } else { Mode::DryRun });
            session.look(FRAME_WIDTH).map_err(|error| error.to_string())?;
            session.list_controls();
            let step = session.act(line).map_err(|error| error.to_string())?;
            println!("{step:?}");
        }
        ["apps"] => {
            let started = Instant::now();
            let apps = SystemLauncher.apps();
            let took = started.elapsed();
            for app in &apps {
                println!("{}{} = {}", app.name, if app.file { " (file)" } else { "" }, app.id);
            }
            println!("{} apps in {} ms", apps.len(), took.as_millis());
        }
        ["hear", path, rest @ ..] => {
            let seconds: u64 = rest
                .first()
                .map_or(Ok(3), |seconds| seconds.parse())
                .map_err(|_| "The seconds must be a number.")?;
            let listening = Listening::start().map_err(|error| error.to_string())?;
            println!("Listening for {seconds} s. Say something.");
            thread::sleep(Duration::from_secs(seconds));
            let sound = listening.finish();
            std::fs::write(path, sound.wav()).map_err(|error| error.to_string())?;
            let loudest = sound.samples().iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
            println!(
                "{} ms at {} a second, loudest {loudest} of 32767, saved to {path}",
                sound.duration().as_millis(),
                sound.rate()
            );
        }
        _ => {
            return Err(
                "Use: probe displays | inputs | meter [SECONDS] | meter-device ID NAME [SECONDS] | shot FILE [MAX WIDTH] | pointer | controls [SECONDS] | apps | act \"COMMAND\" | drive \"COMMAND\" | hear FILE [SECONDS]".into(),
            );
        }
    }
    Ok(())
}

fn meter(listening: Listening, seconds: u64) {
    let health = listening.health();
    println!(
        "Reading numeric input levels from {:?} ({}, {} Hz, {} channels) for {seconds} seconds; audio is not saved.",
        health.device, health.format, health.rate, health.channels
    );
    for second in 1..=seconds {
        thread::sleep(Duration::from_secs(1));
        let sound = listening.take();
        let samples = sound.samples();
        let peak = samples.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
        let rms = if samples.is_empty() {
            0.0
        } else {
            (samples.iter().map(|sample| f64::from(*sample).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
        };
        println!("{second}s: {} samples, RMS {rms:.0}, peak {peak} of 32767", samples.len());
    }
    let health = listening.health();
    println!(
        "Total: {} callbacks, {} sample values, {} nonzero.",
        health.callbacks, health.sample_values, health.nonzero_values
    );
}
