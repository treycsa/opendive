//! One screen and one pointer, used together: look at the screen, then act on what was seen.

use crate::command::Command;
use crate::desktop::{DesktopError, Input, Screen};
use crate::error::Error;
use crate::executor::{Executor, Mode, ModeChangeOrigin, ModeEscalationRefused, Step, authorize_mode_change};
use crate::frame::Frame;
use crate::gate::Danger;
use crate::geometry::{FrameMap, Point, Scale};

/// The widest picture of the screen that is looked at. Commands point at its pixels.
pub const FRAME_WIDTH: u32 = 1280;

pub struct Session<S, I> {
    screen: S,
    executor: Executor<I>,
    /// The last frame looked at: the one a command's places are on.
    map: Option<FrameMap>,
    scale: Scale,
    /// A chosen display, or the primary display when none was chosen.
    display_id: Option<u32>,
}

impl<S: Screen, I: Input> Session<S, I> {
    pub fn new(screen: S, executor: Executor<I>) -> Self {
        Self {
            screen,
            executor,
            map: None,
            scale: Scale::default(),
            display_id: None,
        }
    }

    /// What the places of the commands that follow count. Pixels, until this says otherwise.
    pub fn set_scale(&mut self, scale: Scale) {
        self.scale = scale;
    }

    /// The last frame, divided into places on the scale in use.
    fn places(&self) -> Option<FrameMap> {
        self.map.map(|map| FrameMap {
            frame: self.scale.places(map.frame),
            ..map
        })
    }

    pub fn mode(&self) -> Mode {
        self.executor.mode()
    }

    /// The local user's own mode change, from OpenDive's UI. External and agent
    /// callers must use [`Self::set_mode_as`] so the escalation guard applies.
    pub fn set_mode(&mut self, mode: Mode) {
        self.executor.set_mode(mode);
    }

    /// Changes the mode on behalf of `origin`, enforcing the mode-escalation
    /// guard: an agent cannot escalate dry-run into drive; only the local user
    /// can. On refusal the mode is left unchanged.
    pub fn set_mode_as(&mut self, origin: ModeChangeOrigin, mode: Mode) -> Result<(), ModeEscalationRefused> {
        authorize_mode_change(self.mode(), mode, origin)?;
        self.set_mode(mode);
        Ok(())
    }

    /// The selected display, or the system's primary display when none was selected.
    pub fn display_id(&self) -> Option<u32> {
        self.display_id
    }

    /// The displays currently connected to the computer.
    pub fn displays(&self) -> Result<Vec<crate::geometry::Display>, Error> {
        Ok(self.screen.displays()?)
    }

    /// Select a display. The next command must use a new picture so coordinates from the old
    /// display cannot be reused.
    pub fn select_display(&mut self, id: u32) -> Result<(), Error> {
        if !self.screen.displays()?.iter().any(|display| display.id == id) {
            return Err(DesktopError::NoDisplay.into());
        }
        self.display_id = Some(id);
        self.map = None;
        self.executor.forget_controls();
        Ok(())
    }

    /// A picture of the selected display, or the main display by default, at most `max_width`
    /// wide. Commands that follow point at places on this picture.
    pub fn look(&mut self, max_width: u32) -> Result<Frame, Error> {
        let frame = self.peek(max_width)?;
        self.map = Some(FrameMap {
            frame: frame.size(),
            display: frame.display(),
        });
        self.executor.forget_controls();
        Ok(frame)
    }

    /// A fresh picture without changing the frame that the current commands point at.
    pub fn peek(&self, max_width: u32) -> Result<Frame, Error> {
        Ok(self.screen.capture_display(self.display_id, max_width)?)
    }

    /// A transient camera still explicitly shared with the configured model.
    pub fn camera_frame(&self) -> Option<crate::model::CameraFrame> {
        self.screen.camera_frame()
    }

    /// The controls of the window in front, one a line, with their places on the last picture.
    /// Commands that follow can name them by number. Empty when they cannot be read.
    pub fn list_controls(&mut self) -> String {
        match self.places() {
            Some(map) => self.executor.list_controls(&map),
            None => String::new(),
        }
    }

    /// Where the pointer is now, in the display's units.
    pub fn pointer(&mut self) -> Result<Point, Error> {
        self.executor.pointer()
    }

    /// Where a command line would act, without acting.
    pub fn plan(&self, line: &str) -> Result<Step, Error> {
        let command: Command = line.parse()?;
        self.executor.plan(&command, self.places().as_ref())
    }

    /// What is risky about a command line as things are now, or nothing when the person need not be
    /// asked. Never anything in dry-run, which touches nothing.
    pub fn weigh(&mut self, line: &str) -> Result<Option<Danger>, Error> {
        let command: Command = line.parse()?;
        self.executor.weigh(&command, self.places().as_ref())
    }

    /// Gives the keyboard back to the window it was in before the person answered in opendive's. Whether
    /// opendive no longer has it.
    pub fn give_back(&mut self) -> bool {
        self.executor.give_back()
    }

    /// Carries a command line out, or in dry-run only says where it would act.
    pub fn act(&mut self, line: &str) -> Result<Step, Error> {
        let command: Command = line.parse()?;
        self.executor.run(&command, self.places().as_ref())
    }
}
