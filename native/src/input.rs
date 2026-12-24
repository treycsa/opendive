//! The mouse and keyboard, with what macOS only allows on the main thread done there.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opendive_core::{Button, DesktopError, Input, Key, Point};
use opendive_platform::SystemInput;

use crate::desktop::PointerSpeed;

/// [`SystemInput`], with keys pressed and words typed from the main thread. A letter is pressed by
/// looking it up in the keyboard layout, and macOS ends an app that asks for the layout from any
/// other thread. The thread that asked waits until it is done.
#[derive(Debug, Clone)]
pub struct MainInput {
    speed: Arc<AtomicU8>,
    stop: opendive_core::Stop,
}

impl MainInput {
    pub fn new(speed: Arc<AtomicU8>, stop: opendive_core::Stop) -> Self {
        Self { speed, stop }
    }

    fn duration(&self) -> Duration {
        Duration::from_millis(PointerSpeed::from_code(self.speed.load(Ordering::Relaxed)).milliseconds())
    }

    fn stopped(&self) -> bool {
        self.stop.asked()
    }
}

impl Input for MainInput {
    fn move_to(&mut self, at: Point) -> Result<(), DesktopError> {
        let stop = self.stop.clone();
        SystemInput.move_to_at_speed(at, self.duration(), move || stop.asked())
    }

    fn pointer(&mut self) -> Result<Point, DesktopError> {
        SystemInput.pointer()
    }

    fn click(&mut self, button: Button) -> Result<(), DesktopError> {
        if self.stopped() {
            return Ok(());
        }
        SystemInput.click(button)
    }

    fn drag(&mut self, from: Point, to: Point) -> Result<(), DesktopError> {
        let stop = self.stop.clone();
        SystemInput.drag_at_speed(from, to, self.duration(), move || stop.asked())
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), DesktopError> {
        if self.stopped() {
            return Ok(());
        }
        SystemInput.scroll(dx, dy)
    }

    fn type_text(&mut self, text: &str) -> Result<(), DesktopError> {
        if self.stopped() {
            return Ok(());
        }
        opendive_window::on_main(|| SystemInput.type_text(text))
    }

    fn press(&mut self, keys: &[Key]) -> Result<(), DesktopError> {
        if self.stopped() {
            return Ok(());
        }
        opendive_window::on_main(|| SystemInput.press(keys))
    }
}
