//! The real screen, mouse, keyboard and microphone of the computer opendive runs on.
//!
//! This crate only translates: `opendive-core` decides what to do. Nothing here is tested by the
//! test suite, because a test must never move a real mouse or open a real microphone;
//! `examples/probe.rs` tries it by hand.

mod camera;
#[cfg(windows)]
mod controls;
mod front;
mod input;
mod launcher;
#[cfg(not(windows))]
mod mac_controls;
mod microphone;
mod screen;
mod speech;
mod system;

pub use camera::SystemCamera;
#[cfg(windows)]
pub use controls::SystemControls;
pub use input::SystemInput;
pub use launcher::SystemLauncher;
/// The controls of the window in front are read on Windows only, so far.
#[cfg(not(windows))]
pub use mac_controls::SystemControls;
pub use microphone::{InputDevice, InputHealth, Listening, input_devices};
pub use screen::SystemScreen;
pub use speech::{Speaking, speak, speak_at_speed, speak_with_voice_slot};
pub use system::{from_store, system};
