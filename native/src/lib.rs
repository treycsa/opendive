//! The opendive desktop app, drawn with GPUI.
//!
//! Nothing is decided here. `opendive-core` decides what a command does and `opendive-platform`
//! does it to the real computer. This crate shows it, in windows of its own.
//!
//! What the windows say and do is kept apart from the drawing: [`panel`], [`companion`] and the
//! settings are plain state, told what happened one [`desktop::Message`] at a time, so tests read
//! them with no window and no waiting. [`fakes`] stands in for the computer.

pub mod agentbus;
mod camera_bridge;
pub mod cctv;
pub mod fleet;
pub mod chrome_companion;
pub mod companion;
pub mod cursor_speed;
pub mod desktop;
pub mod fakes;
pub mod hotkeys;
pub mod input;
mod listen_in;
pub mod log;
pub mod mesh_discovery;
pub mod mesh_identity;
pub mod mesh_transport;
pub mod microphone;
pub mod model_settings;
pub mod models;
mod notes;
pub mod panel;
pub mod place;
pub mod preview;
mod roundtable;
pub mod shell;
pub mod shortcut;
pub mod spent;
pub mod steps;
pub mod system;
pub mod tray;
pub mod voice_language;
pub mod ui;
