//! Turns a command into mouse and keyboard input, or only shows where it would act.

#[cfg(feature = "chrome-companion")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[cfg(feature = "chrome-companion")]
use crate::browser::{
    BROWSER_PROTOCOL_VERSION, BrowserCommand, BrowserError, BrowserReply, BrowserRequest, BrowserTransport, MAX_BROWSER_RESULT_BYTES,
};
use crate::command::{Command, Place};
use crate::controls::{self, Control, Controls, NoControls};
use crate::desktop::Input;
use crate::error::Error;
use crate::gate::{self, Danger, Front, Scene, Target};
use crate::geometry::{FrameMap, Point, Spot};
use crate::launch::{self, Launcher, NoLauncher, OpenError, Thing};

#[cfg(feature = "chrome-companion")]
static NEXT_BROWSER_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Works out where each command would act and touches nothing.
    #[default]
    DryRun,
    /// Uses the real mouse and keyboard.
    Drive,
}

impl Mode {
    /// Whether this mode performs real mouse and keyboard input.
    pub fn acts(self) -> bool {
        matches!(self, Mode::Drive)
    }

    /// The mode's name as it appears in configuration and messages.
    fn label(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Drive => "drive",
        }
    }
}

/// Who asked for a mode change: the person at this computer, or an agent driving
/// it through an external interface such as MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeChangeOrigin {
    /// The local user, through OpenDive's own UI. The user can always change the mode.
    LocalUser,
    /// An agent or other external caller. It may keep the current mode or
    /// de-escalate to a non-acting mode, but it can never escalate a non-acting
    /// mode into the acting mode.
    Agent,
}

/// A mode change that [`authorize_mode_change`] refused, with the modes involved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeEscalationRefused {
    /// The mode in effect when the change was requested.
    pub current: Mode,
    /// The mode that was asked for.
    pub requested: Mode,
}

impl std::fmt::Display for ModeEscalationRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "agent-originated mode change from {} to {} was refused: only the local user can enable the acting mode",
            self.current.label(),
            self.requested.label()
        )
    }
}

impl std::error::Error for ModeEscalationRefused {}

/// The mode-escalation guard. Following the rule documented for openSkydive's MCP
/// server (Apache-2.0, ThinkFlowLab): an agent may set or keep a non-acting mode
/// and may always de-escalate, but only the local user can escalate from a
/// non-acting mode (dry-run) to the acting mode (drive). A change to the mode
/// already in effect is not an escalation.
pub fn authorize_mode_change(current: Mode, requested: Mode, origin: ModeChangeOrigin) -> Result<(), ModeEscalationRefused> {
    if origin == ModeChangeOrigin::Agent && !current.acts() && requested.acts() {
        return Err(ModeEscalationRefused { current, requested });
    }
    Ok(())
}

/// One command, where it acts, and whether it was carried out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    /// The command as one line.
    pub line: String,
    pub command: Command,
    /// Where it acts on the screen, in the display's units.
    pub at: Option<Point>,
    /// The same place for the overlay.
    pub spot: Option<Spot>,
    /// The control it acts on, such as `button "Save"`, when the command names one by number.
    #[serde(skip)]
    pub control: Option<String>,
    /// What an `open` opens, such as `the app "Google Chrome"`, once that was looked up.
    #[serde(skip)]
    pub opens: Option<String>,
    /// A structured result from the optional browser companion, fed back to the model.
    #[cfg(feature = "chrome-companion")]
    #[serde(skip)]
    pub result: Option<String>,
    /// False in dry-run: nothing was moved, clicked or typed.
    pub performed: bool,
}

/// The longest one `wait` holds things up, whatever the command asks for.
pub const MAX_WAIT: Duration = Duration::from_secs(10);

/// The longest an `open` waits for what it opened to come to the front.
pub const OPEN_LIMIT: Duration = Duration::from_secs(5);

/// How often an `open` looks whether it has.
pub const OPEN_GLANCE: Duration = Duration::from_millis(100);

pub struct Executor<I> {
    input: I,
    mode: Mode,
    pause: Box<dyn FnMut(Duration) + Send>,
    controls: Box<dyn Controls + Send>,
    /// The controls last listed: the ones a command's numbers are of.
    listed: Vec<Control>,
    launcher: Box<dyn Launcher + Send>,
    #[cfg(feature = "chrome-companion")]
    browser_transport: Option<Box<dyn BrowserTransport>>,
    /// What an `open` was last weighed with, and what it opens: looking it up takes a moment, and what
    /// is opened must be what was weighed.
    found: Option<(String, Thing)>,
}

impl<I: Input> Executor<I> {
    /// Starts in dry-run.
    pub fn new(input: I) -> Self {
        Self {
            input,
            mode: Mode::default(),
            pause: Box::new(std::thread::sleep),
            controls: Box::new(NoControls),
            listed: Vec::new(),
            launcher: Box::new(NoLauncher),
            #[cfg(feature = "chrome-companion")]
            browser_transport: None,
            found: None,
        }
    }

    /// Reads controls with this. Without it there are none, and commands point at pixels only.
    pub fn with_controls(mut self, controls: impl Controls + Send + 'static) -> Self {
        self.controls = Box::new(controls);
        self
    }

    /// Opens apps, folders and addresses with this. Without it nothing can be opened.
    pub fn with_launcher(mut self, launcher: impl Launcher + Send + 'static) -> Self {
        self.launcher = Box::new(launcher);
        self
    }

    /// Routes typed browser commands through the local companion adapter.
    #[cfg(feature = "chrome-companion")]
    pub fn with_browser_transport(mut self, transport: impl BrowserTransport + 'static) -> Self {
        self.browser_transport = Some(Box::new(transport));
        self
    }

    /// Replaces how `wait` passes the time. Tests record the wait instead of sleeping.
    pub fn with_pause(mut self, pause: impl FnMut(Duration) + Send + 'static) -> Self {
        self.pause = Box::new(pause);
        self
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// Where the pointer is now, in the display's units.
    pub fn pointer(&mut self) -> Result<Point, Error> {
        Ok(self.input.pointer()?)
    }

    /// Lists the controls of the window in front for a model, one a line, each with its place on the
    /// frame. Numbers in the commands that follow are of this list.
    pub fn list_controls(&mut self, map: &FrameMap) -> String {
        self.listed = controls::pick(self.controls.list(), &map.display);
        controls::table(&self.listed, map)
    }

    /// Drops the last list: the screen has been looked at again, so its numbers mean nothing now.
    pub fn forget_controls(&mut self) {
        self.listed.clear();
    }

    /// Where a command would act, without acting. `map` is the frame the command's place is on.
    pub fn plan(&self, command: &Command, map: Option<&FrameMap>) -> Result<Step, Error> {
        let (at, spot) = match command.at() {
            Some(place) => {
                let map = map.ok_or(Error::NoFrame)?;
                let at = self.locate(place, map)?;
                let pixel = match place {
                    Place::Pixel(pixel) => pixel,
                    Place::Control { .. } => map.to_frame(at),
                };
                (Some(at), Some(map.spot(pixel)?))
            }
            None => (None, None),
        };
        let control = match command.at() {
            Some(Place::Control { control }) => Some(self.listed(control)?.to_string()),
            _ => None,
        };
        // Both ends of a drag are on the picture before anything moves.
        self.drag_end(command, map)?;
        Ok(Step {
            line: command.to_string(),
            command: command.clone(),
            at,
            spot,
            control,
            opens: None,
            #[cfg(feature = "chrome-companion")]
            result: None,
            performed: false,
        })
    }

    /// What is risky about a command as things are now. `map` is the frame the command's place is on.
    pub fn weigh(&mut self, command: &Command, map: Option<&FrameMap>) -> Result<Option<Danger>, Error> {
        if self.mode == Mode::DryRun {
            return Ok(None);
        }
        #[cfg(feature = "chrome-companion")]
        if let Command::Chrome { command } = command {
            return Ok(match command {
                BrowserCommand::Inspect { .. } => None,
                BrowserCommand::MoveBookmark { bookmark, destination } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("Move Chrome bookmark “{}” into “{}”?", bookmark.title, destination.title),
                )),
                BrowserCommand::MoveBookmarks { bookmarks, destination } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("Move {} Chrome bookmarks into “{}”?", bookmarks.len(), destination.title),
                )),
                BrowserCommand::CreateFolder { parent, title } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("Create Chrome bookmark folder “{title}” inside “{}”?", parent.title),
                )),
                BrowserCommand::RenameFolder { folder, title } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("Rename Chrome bookmark folder “{}” to “{title}”?", folder.title),
                )),
                BrowserCommand::SetPinned { tab, pinned } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("{} pin for Chrome tab “{}”?", if *pinned { "Set" } else { "Remove" }, tab.title),
                )),
                BrowserCommand::SetPinnedBatch { tabs, pinned } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("{} pin for {} Chrome tabs?", if *pinned { "Set" } else { "Remove" }, tabs.len()),
                )),
                BrowserCommand::SetGroup { tabs, target } => Some(Danger::explicit(
                    crate::gate::Risk::Run,
                    format!("Change the Chrome group for {} tab(s) to {target:?}?", tabs.len()),
                )),
            });
        }
        if let Command::Open { name } = command {
            let thing = self.find(name)?;
            self.found = Some((name.clone(), thing));
        }
        Ok(gate::weigh(command, &mut Sight { executor: self, map }))
    }

    /// Gives the keyboard back to the window the person works in, if opendive has it. Whether
    /// opendive no longer does.
    pub fn give_back(&mut self) -> bool {
        self.controls.give_back()
    }

    /// What an `open` opens. It is looked up once: what was found when it was weighed is used.
    fn find(&mut self, name: &str) -> Result<Thing, Error> {
        match self.found.take() {
            Some((weighed, thing)) if weighed == name => Ok(thing),
            _ => {
                let windows = self.launcher.windows();
                Ok(launch::find_with(name, || self.launcher.apps(), || windows)?)
            }
        }
    }

    /// Carries a command out in drive mode. In dry-run this is [`Executor::plan`], and
    /// looks up what an `open` would open.
    pub fn run(&mut self, command: &Command, map: Option<&FrameMap>) -> Result<Step, Error> {
        let mut step = self.plan(command, map)?;
        let thing = match command {
            Command::Open { name } => Some(self.find(name)?),
            _ => None,
        };
        step.opens = thing.as_ref().map(ToString::to_string);
        if self.mode == Mode::DryRun {
            return Ok(step);
        }
        self.check(command)?;
        #[cfg(feature = "chrome-companion")]
        if let Command::Chrome { command } = command {
            let (performed, result) = self.run_browser_command(command);
            step.performed = performed;
            step.result = Some(result);
            return Ok(step);
        }
        if let Some(at) = step.at {
            self.input.move_to(at)?;
        }
        match command {
            Command::Move { .. } | Command::Ask { .. } | Command::Done { .. } => {}
            Command::Click { button, count, .. } => {
                for _ in 0..*count {
                    self.input.click(*button)?;
                }
            }
            Command::Drag { .. } => {
                if let (Some(from), Some(to)) = (step.at, self.drag_end(command, map)?) {
                    self.input.drag(from, to)?;
                }
            }
            Command::Scroll { dx, dy, .. } => self.input.scroll(*dx, *dy)?,
            Command::Type { text } => self.input.type_text(text)?,
            Command::Key { keys } => self.input.press(keys)?,
            Command::Open { .. } => {
                if let Some(thing) = thing {
                    self.open(&thing)?;
                }
            }
            Command::Wait { ms } => (self.pause)(Duration::from_millis(*ms).min(MAX_WAIT)),
            #[cfg(feature = "chrome-companion")]
            Command::Chrome { .. } => unreachable!("browser commands return above"),
        }
        step.performed = true;
        Ok(step)
    }

    #[cfg(feature = "chrome-companion")]
    fn run_browser_command(&mut self, command: &BrowserCommand) -> (bool, String) {
        let request_id = format!("opendive-{}", NEXT_BROWSER_REQUEST_ID.fetch_add(1, Ordering::Relaxed));
        let request = BrowserRequest {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: request_id.clone(),
            command: command.clone(),
        };
        if let Err(error) = request.validate() {
            return (
                false,
                encode_browser_reply(&browser_failure(&request_id, error.code, error.message), &request_id),
            );
        }
        let Some(transport) = self.browser_transport.as_mut() else {
            return (
                false,
                encode_browser_reply(
                    &browser_failure(
                        &request_id,
                        "companion_unavailable",
                        "The Chrome companion transport is not configured.",
                    ),
                    &request_id,
                ),
            );
        };
        let reply = match transport.send(request) {
            Ok(reply) => reply,
            Err(error) => {
                return (
                    false,
                    format!(
                        "Chrome companion transport failed: {}",
                        error.chars().take(8_192).collect::<String>()
                    ),
                );
            }
        };
        let performed = reply.ok;
        let result = if reply.request_id != request_id {
            browser_failure(
                &request_id,
                "request_id_mismatch",
                "The Chrome companion returned a different request id.",
            )
        } else if let Err(error) = reply.validate() {
            browser_failure(&request_id, error.code, error.message)
        } else {
            reply
        };
        (performed, encode_browser_reply(&result, &request_id))
    }

    /// Opens a thing and waits until another window, or another page in the same one, is in front,
    /// so the screen is not looked at too early. What is slower than the limit is left to come.
    fn open(&mut self, thing: &launch::Thing) -> Result<(), Error> {
        let before = self.launcher.front();
        self.launcher.open(thing).map_err(|why| OpenError::Failed {
            thing: thing.to_string(),
            why,
        })?;
        for _ in 0..OPEN_LIMIT.as_millis() / OPEN_GLANCE.as_millis() {
            (self.pause)(OPEN_GLANCE);
            let now = self.launcher.front();
            if now.is_some() && now != before {
                break;
            }
        }
        Ok(())
    }

    /// Reads the controls a command names again, and refuses the command when one is no longer as
    /// it was listed: a click would land on whatever is there now.
    fn check(&mut self, command: &Command) -> Result<(), Error> {
        let end = match command {
            Command::Drag { to, .. } => Some(*to),
            _ => None,
        };
        for place in command.at().into_iter().chain(end) {
            if let Place::Control { control } = place {
                let now = self.controls.again(control);
                let listed = self.listed(control)?;
                if !now.is_some_and(|now| listed.still(&now)) {
                    return Err(Error::Stale(listed.to_string()));
                }
            }
        }
        Ok(())
    }

    fn listed(&self, number: u32) -> Result<&Control, Error> {
        self.listed
            .iter()
            .find(|control| control.number == number)
            .ok_or(Error::NotListed(number))
    }

    /// Where a place is on the screen.
    fn locate(&self, place: Place, map: &FrameMap) -> Result<Point, Error> {
        match place {
            Place::Pixel(at) => Ok(map.to_screen(at)?),
            Place::Control { control } => Ok(self.listed(control)?.bounds.middle()),
        }
    }

    /// Where a drag ends on the screen. Nothing for a command that is not a drag.
    fn drag_end(&self, command: &Command, map: Option<&FrameMap>) -> Result<Option<Point>, Error> {
        match command {
            Command::Drag { to, .. } => self.locate(*to, map.ok_or(Error::NoFrame)?).map(Some),
            _ => Ok(None),
        }
    }
}

#[cfg(feature = "chrome-companion")]
fn browser_failure(request_id: &str, code: impl Into<String>, message: impl Into<String>) -> BrowserReply {
    BrowserReply {
        version: BROWSER_PROTOCOL_VERSION,
        request_id: request_id.to_owned(),
        ok: false,
        data: None,
        error: Some(BrowserError::new(code, message)),
    }
}

#[cfg(feature = "chrome-companion")]
fn encode_browser_reply(reply: &BrowserReply, request_id: &str) -> String {
    if let Ok(encoded) = serde_json::to_string(reply)
        && encoded.len() <= MAX_BROWSER_RESULT_BYTES
    {
        return encoded;
    }
    let too_large = browser_failure(
        request_id,
        "result_too_large",
        "The Chrome companion reply exceeded 65536 bytes. Retry inspection with a narrower query or smaller limit.",
    );
    serde_json::to_string(&too_large).expect("a fixed browser error reply serializes")
}

/// What the gate can read of the screen.
struct Sight<'a, I> {
    executor: &'a mut Executor<I>,
    map: Option<&'a FrameMap>,
}

impl<I: Input> Scene for Sight<'_, I> {
    fn at(&mut self, place: Place) -> Option<Target> {
        match place {
            // It is read again, and must still be this one, before anything is done to it.
            Place::Control { control } => self.executor.listed(control).ok().map(|control| Target {
                role: control.role,
                name: control.name.clone(),
                secret: false,
            }),
            Place::Pixel(_) => {
                let at = self.executor.locate(place, self.map?).ok()?;
                self.executor.controls.under(at)
            }
        }
    }

    fn focused(&mut self) -> Option<Target> {
        self.executor.controls.focused()
    }

    fn front(&mut self) -> Option<Front> {
        self.executor.controls.front()
    }

    fn opens(&mut self, _: &str) -> Option<Thing> {
        self.executor.found.as_ref().map(|(_, thing)| thing.clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_escalation_from_dry_run_to_drive_is_refused_with_a_reason() {
        let refused = authorize_mode_change(Mode::DryRun, Mode::Drive, ModeChangeOrigin::Agent)
            .expect_err("an agent must not escalate dry-run into drive");
        assert_eq!(refused.current, Mode::DryRun);
        assert_eq!(refused.requested, Mode::Drive);
        assert!(
            refused.to_string().contains("only the local user can enable the acting mode"),
            "the refusal must say why: {refused}"
        );
    }

    #[test]
    fn agent_may_keep_or_de_escalate_the_mode() {
        assert!(authorize_mode_change(Mode::DryRun, Mode::DryRun, ModeChangeOrigin::Agent).is_ok());
        assert!(authorize_mode_change(Mode::Drive, Mode::Drive, ModeChangeOrigin::Agent).is_ok());
        assert!(authorize_mode_change(Mode::Drive, Mode::DryRun, ModeChangeOrigin::Agent).is_ok());
    }

    #[test]
    fn local_user_may_change_the_mode_either_way() {
        assert!(authorize_mode_change(Mode::DryRun, Mode::Drive, ModeChangeOrigin::LocalUser).is_ok());
        assert!(authorize_mode_change(Mode::Drive, Mode::DryRun, ModeChangeOrigin::LocalUser).is_ok());
    }
}
