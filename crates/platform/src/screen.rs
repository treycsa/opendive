//! Screen capture with `xcap`: Windows, macOS and Linux behind one call.

use opendive_core::{DesktopError, Display, Frame, Point, Screen, Size};
use xcap::Monitor;

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemScreen;

impl Screen for SystemScreen {
    fn displays(&self) -> Result<Vec<Display>, DesktopError> {
        monitors()?.iter().map(display_of).collect()
    }

    fn capture(&self, display: &Display) -> Result<Frame, DesktopError> {
        let monitors = monitors()?;
        let monitor = monitors
            .iter()
            .find(|monitor| monitor.id().is_ok_and(|id| id == display.id))
            .ok_or(DesktopError::NoDisplay)?;
        picture(monitor)
    }

    fn capture_display(&self, id: Option<u32>, max_width: u32) -> Result<Frame, DesktopError> {
        let monitors = monitors()?;
        let monitor = match id {
            Some(id) => monitors.iter().find(|monitor| monitor.id().is_ok_and(|known| known == id)),
            None => monitors.iter().find(|monitor| monitor.is_primary().unwrap_or(false)).or(monitors.first()),
        }
        .ok_or(DesktopError::NoDisplay)?;
        Ok(picture(monitor)?.fit_width(max_width))
    }
}

fn picture(monitor: &Monitor) -> Result<Frame, DesktopError> {
    let image = monitor.capture_image().map_err(failed)?;
    let size = Size::new(image.width(), image.height());
    // Measured again: the display may have changed size since it was listed.
    Frame::new(display_of(monitor)?, size, image.into_raw())
}

fn monitors() -> Result<Vec<Monitor>, DesktopError> {
    Monitor::all().map_err(failed)
}

fn display_of(monitor: &Monitor) -> Result<Display, DesktopError> {
    Ok(Display {
        id: monitor.id().map_err(failed)?,
        origin: Point::new(monitor.x().map_err(failed)?, monitor.y().map_err(failed)?),
        size: Size::new(monitor.width().map_err(failed)?, monitor.height().map_err(failed)?),
        primary: monitor.is_primary().map_err(failed)?,
    })
}

fn failed(error: xcap::XCapError) -> DesktopError {
    DesktopError::Capture(error.to_string())
}
