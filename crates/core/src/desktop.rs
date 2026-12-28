//! The two things opendive needs from a computer: a picture of the screen, and a pointer and
//! keyboard to use. Each operating system gives them in `opendive-platform`; tests use
//! [`crate::fakes`].

use thiserror::Error;

use crate::command::{Button, Key};
use crate::frame::Frame;
use crate::geometry::{Display, Point};
use crate::model::CameraFrame;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DesktopError {
    #[error("No display was found.")]
    NoDisplay,
    #[error("The screen could not be captured: {0}")]
    Capture(String),
    #[error("The mouse or keyboard could not be used: {0}")]
    Input(String),
    #[error("No microphone was found.")]
    NoMicrophone,
    #[error("The microphone could not be used: {0}")]
    Microphone(String),
}

pub trait Screen {
    fn displays(&self) -> Result<Vec<Display>, DesktopError>;

    /// A picture of one display as it is now.
    fn capture(&self, display: &Display) -> Result<Frame, DesktopError>;

    /// The latest camera still, if the user explicitly shared it with the configured model.
    /// Implementations must keep it transient and return `None` when sharing is off.
    fn camera_frame(&self) -> Option<CameraFrame> {
        None
    }

    /// A picture of the display with this id, or the main one when there is none, at most
    /// `max_width` wide. A system that lists its displays slowly may take it from one listing.
    fn capture_display(&self, id: Option<u32>, max_width: u32) -> Result<Frame, DesktopError> {
        let displays = self.displays()?;
        let display = match id {
            Some(id) => displays.iter().find(|display| display.id == id),
            None => displays.iter().find(|display| display.primary).or(displays.first()),
        }
        .ok_or(DesktopError::NoDisplay)?;
        Ok(self.capture(display)?.fit_width(max_width))
    }
}

/// The mouse and keyboard. Places are in the units of [`Display`].
pub trait Input {
    fn move_to(&mut self, at: Point) -> Result<(), DesktopError>;

    /// Where the pointer is now.
    fn pointer(&mut self) -> Result<Point, DesktopError>;

    /// Press and release a button where the pointer is.
    fn click(&mut self, button: Button) -> Result<(), DesktopError>;

    /// Hold the left button down at `from`, where the pointer already is, move to `to`, and let
    /// go. The button comes up again even when the move fails.
    fn drag(&mut self, from: Point, to: Point) -> Result<(), DesktopError>;

    /// Turn the wheel by notches: a positive `dy` scrolls down, a positive `dx` right.
    fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), DesktopError>;

    fn type_text(&mut self, text: &str) -> Result<(), DesktopError>;

    /// Press keys together, as a shortcut is pressed: they go down in order and come up in
    /// reverse. Every key that went down comes up again, even when a later one fails.
    fn press(&mut self, keys: &[Key]) -> Result<(), DesktopError>;
}
