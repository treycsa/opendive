//! Mouse and keyboard input with `enigo`.

use std::thread;
use std::time::Duration;

use enigo::{Axis, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};
use opendive_core::{Button, DesktopError, Input, Key, Point};

/// The real mouse and keyboard.
///
/// It holds nothing: each request opens its own connection to the system. That keeps it safe to
/// move between threads on every system, and a connection costs far less than the input it sends.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemInput;

impl Input for SystemInput {
    fn move_to(&mut self, at: Point) -> Result<(), DesktopError> {
        connect()?.move_mouse(at.x, at.y, Coordinate::Abs).map_err(failed)
    }

    fn pointer(&mut self) -> Result<Point, DesktopError> {
        let (x, y) = connect()?.location().map_err(failed)?;
        Ok(Point::new(x, y))
    }

    fn click(&mut self, button: Button) -> Result<(), DesktopError> {
        let button = match button {
            Button::Left => enigo::Button::Left,
            Button::Right => enigo::Button::Right,
            Button::Middle => enigo::Button::Middle,
        };
        connect()?.button(button, Direction::Click).map_err(failed)
    }

    fn drag(&mut self, from: Point, to: Point) -> Result<(), DesktopError> {
        let mut enigo = connect()?;
        enigo.button(enigo::Button::Left, Direction::Press).map_err(failed)?;
        let moved = glide(&mut enigo, from, to);
        // The button comes up even when the move failed: a button left held would drag
        // everything the pointer passed over afterwards.
        let released = enigo.button(enigo::Button::Left, Direction::Release).map_err(failed);
        moved.and(released)
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), DesktopError> {
        let mut enigo = connect()?;
        if dy != 0 {
            enigo.scroll(dy, Axis::Vertical).map_err(failed)?;
        }
        if dx != 0 {
            enigo.scroll(dx, Axis::Horizontal).map_err(failed)?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), DesktopError> {
        connect()?.text(text).map_err(failed)
    }

    fn press(&mut self, keys: &[Key]) -> Result<(), DesktopError> {
        let mut enigo = connect()?;
        let mut down = Vec::with_capacity(keys.len());
        let mut result = Ok(());
        for key in keys.iter().copied().map(system_key) {
            match enigo.key(key, Direction::Press) {
                Ok(()) => down.push(key),
                Err(error) => {
                    result = Err(failed(error));
                    break;
                }
            }
        }
        // Whatever went down comes up, even after a failure: a key left held, such as Ctrl,
        // would change everything typed after it.
        for key in down.into_iter().rev() {
            let released = enigo.key(key, Direction::Release).map_err(failed);
            result = result.and(released);
        }
        result
    }
}

impl SystemInput {
    /// Moves along a short, smooth path. `cancelled` is checked between steps so stopping a goal
    /// does not leave the pointer moving through the rest of the requested path.
    pub fn move_to_at_speed(
        &mut self,
        at: Point,
        duration: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), DesktopError> {
        if cancelled() {
            return Ok(());
        }
        let mut enigo = connect()?;
        let (x, y) = enigo.location().map_err(failed)?;
        glide_for(&mut enigo, Point::new(x, y), at, duration, cancelled)
    }

    /// Drags at the selected speed, always releasing the mouse button even when the goal stops.
    pub fn drag_at_speed(
        &mut self,
        from: Point,
        to: Point,
        duration: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), DesktopError> {
        if cancelled() {
            return Ok(());
        }
        let mut enigo = connect()?;
        enigo.button(enigo::Button::Left, Direction::Press).map_err(failed)?;
        let moved = glide_for(&mut enigo, from, to, duration, cancelled);
        let released = enigo.button(enigo::Button::Left, Direction::Release).map_err(failed);
        moved.and(released)
    }
}

/// How many moves a drag is made in. A program takes one jump with the button held for a click
/// that slipped, and a run of small moves for a drag.
const DRAG_MOVES: i32 = 12;

/// The time between those moves, and before the first and after the last.
const DRAG_PAUSE: Duration = Duration::from_millis(15);

/// Moves the pointer from one place to another in small, even moves.
fn glide(enigo: &mut Enigo, from: Point, to: Point) -> Result<(), DesktopError> {
    thread::sleep(DRAG_PAUSE);
    for step in 1..=DRAG_MOVES {
        let x = from.x + (to.x - from.x) * step / DRAG_MOVES;
        let y = from.y + (to.y - from.y) * step / DRAG_MOVES;
        enigo.move_mouse(x, y, Coordinate::Abs).map_err(failed)?;
        thread::sleep(DRAG_PAUSE);
    }
    Ok(())
}

fn glide_for(
    enigo: &mut Enigo,
    from: Point,
    to: Point,
    duration: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<(), DesktopError> {
    let pause = duration / DRAG_MOVES as u32;
    for step in 1..=DRAG_MOVES {
        if cancelled() {
            return Ok(());
        }
        if !pause.is_zero() {
            thread::sleep(pause);
        }
        if cancelled() {
            return Ok(());
        }
        let x = from.x + (to.x - from.x) * step / DRAG_MOVES;
        let y = from.y + (to.y - from.y) * step / DRAG_MOVES;
        enigo.move_mouse(x, y, Coordinate::Abs).map_err(failed)?;
    }
    Ok(())
}

fn system_key(key: Key) -> enigo::Key {
    match key {
        Key::Ctrl => enigo::Key::Control,
        Key::Shift => enigo::Key::Shift,
        Key::Alt => enigo::Key::Alt,
        Key::Win => enigo::Key::Meta,
        Key::Enter => enigo::Key::Return,
        Key::Tab => enigo::Key::Tab,
        Key::Backspace => enigo::Key::Backspace,
        Key::Delete => enigo::Key::Delete,
        Key::Space => enigo::Key::Space,
        Key::Up => enigo::Key::UpArrow,
        Key::Down => enigo::Key::DownArrow,
        Key::Left => enigo::Key::LeftArrow,
        Key::Right => enigo::Key::RightArrow,
        Key::Home => enigo::Key::Home,
        Key::End => enigo::Key::End,
        Key::PageUp => enigo::Key::PageUp,
        Key::PageDown => enigo::Key::PageDown,
        Key::F1 => enigo::Key::F1,
        Key::F2 => enigo::Key::F2,
        Key::F3 => enigo::Key::F3,
        Key::F4 => enigo::Key::F4,
        Key::F5 => enigo::Key::F5,
        Key::F6 => enigo::Key::F6,
        Key::F7 => enigo::Key::F7,
        Key::F8 => enigo::Key::F8,
        Key::F9 => enigo::Key::F9,
        Key::F10 => enigo::Key::F10,
        Key::F11 => enigo::Key::F11,
        Key::F12 => enigo::Key::F12,
        Key::Char(ch) => enigo::Key::Unicode(ch),
    }
}

fn connect() -> Result<Enigo, DesktopError> {
    Enigo::new(&Settings::default()).map_err(failed)
}

fn failed(error: impl std::fmt::Display) -> DesktopError {
    DesktopError::Input(error.to_string())
}
