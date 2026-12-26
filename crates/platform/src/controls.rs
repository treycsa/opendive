//! The controls of the window in front, with UI Automation, which is how Windows tells a screen
//! reader what is on the screen.
//!
//! Only what a control is, what it is called and where it is are asked for. The text in a field
//! never is, so neither is a password.

use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::thread;
use std::time::Duration;

use opendive_core::{Bounds, Control, Controls, Front, Target};
use uiautomation::core::{UICacheRequest, UICondition};
use uiautomation::types::{ControlType, Handle, Point, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{Result, UIAutomation, UIElement, UITreeWalker};

use crate::front::InFront;

/// The longest a turn waits for the list. A program answers for its own window, so a slow or hung
/// one could hold it up for as long as it likes.
const LIST_LIMIT: Duration = Duration::from_millis(300);

/// The longest a command waits to have one control read again.
const AGAIN_LIMIT: Duration = Duration::from_millis(500);

/// How long a window is given to put the keyboard where it was in it.
const FOCUS_PAUSE: Duration = Duration::from_millis(50);

/// How many elements up the button is looked for that a picture or a text is on.
const HIGHEST: usize = 4;

/// The kinds of control that are listed, and the word a model is told for each.
const ROLES: [(ControlType, &str); 17] = [
    (ControlType::Button, "button"),
    (ControlType::SplitButton, "button"),
    (ControlType::CheckBox, "checkbox"),
    (ControlType::RadioButton, "radio"),
    (ControlType::ComboBox, "combobox"),
    (ControlType::Edit, "field"),
    (ControlType::Document, "document"),
    (ControlType::Hyperlink, "link"),
    (ControlType::MenuItem, "menuitem"),
    (ControlType::TabItem, "tab"),
    (ControlType::ListItem, "listitem"),
    (ControlType::TreeItem, "treeitem"),
    (ControlType::DataItem, "row"),
    (ControlType::HeaderItem, "header"),
    (ControlType::Slider, "slider"),
    (ControlType::Spinner, "spinner"),
    (ControlType::Calendar, "calendar"),
];

/// Reads the controls of this computer's window in front.
///
/// The reading is done on a thread of its own. When a program does not answer in time that thread
/// is left behind, to end by itself once it does, and the next reading starts another.
#[derive(Debug, Default)]
pub struct SystemControls {
    reader: Option<SyncSender<Request>>,
}

/// What the reading thread is asked, and where its answer goes.
#[derive(Debug)]
enum Request {
    List(Sender<Vec<Control>>),
    Again(u32, Sender<Option<Control>>),
    Under(opendive_core::Point, Sender<Option<Target>>),
    Focused(Sender<Option<Target>>),
    Front(Sender<Option<Front>>),
    GiveBack(Sender<bool>),
}

impl Controls for SystemControls {
    fn list(&mut self) -> Vec<Control> {
        self.ask(LIST_LIMIT, Request::List).unwrap_or_default()
    }

    fn again(&mut self, number: u32) -> Option<Control> {
        self.ask(AGAIN_LIMIT, |answer| Request::Again(number, answer)).flatten()
    }

    fn under(&mut self, at: opendive_core::Point) -> Option<Target> {
        self.ask(AGAIN_LIMIT, |answer| Request::Under(at, answer)).flatten()
    }

    fn focused(&mut self) -> Option<Target> {
        self.ask(AGAIN_LIMIT, Request::Focused).flatten()
    }

    fn front(&mut self) -> Option<Front> {
        self.ask(AGAIN_LIMIT, Request::Front).flatten()
    }

    fn give_back(&mut self) -> bool {
        self.ask(AGAIN_LIMIT, Request::GiveBack).unwrap_or(false)
    }
}

impl SystemControls {
    /// The answer, or nothing when there is none in time.
    fn ask<T>(&mut self, limit: Duration, request: impl FnOnce(Sender<T>) -> Request) -> Option<T> {
        if self.reader.is_none() {
            let (reader, requests) = sync_channel(1);
            thread::spawn(move || read(&requests));
            self.reader = Some(reader);
        }
        ask_over(&mut self.reader, limit, request)
    }
}

/// Sends one request without blocking behind a slow UI Automation provider. A timed-out worker is
/// reused, and its one-item queue prevents later turns from building an unbounded backlog.
fn ask_over<T>(reader: &mut Option<SyncSender<Request>>, limit: Duration, request: impl FnOnce(Sender<T>) -> Request) -> Option<T> {
    let (answer, answered) = channel();
    let sent = reader.as_ref()?.try_send(request(answer));
    match sent {
        Ok(()) => answered.recv_timeout(limit).ok(),
        Err(TrySendError::Full(_)) => None,
        Err(TrySendError::Disconnected(_)) => {
            *reader = None;
            None
        }
    }
}

/// Answers requests until nobody can make any. An answer nobody waits for any more is dropped.
fn read(requests: &Receiver<Request>) {
    let Ok(mut reader) = Reader::new() else {
        return;
    };
    for request in requests {
        match request {
            Request::List(answer) => drop(answer.send(reader.list())),
            Request::Again(number, answer) => drop(answer.send(reader.again(number))),
            Request::Under(at, answer) => drop(answer.send(reader.under(at).ok().flatten())),
            Request::Focused(answer) => drop(answer.send(reader.focused().ok().flatten())),
            Request::Front(answer) => drop(answer.send(InFront::find().and_then(|front| front.told()))),
            Request::GiveBack(answer) => drop(answer.send(reader.give_back().unwrap_or(false))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_out_control_reader_keeps_one_bounded_queued_request() {
        let (sender, requests) = sync_channel(1);
        let worker = thread::spawn(move || {
            if let Ok(Request::Front(answer)) = requests.recv() {
                thread::sleep(Duration::from_millis(50));
                let _ = answer.send(None);
            }
            let _ = requests.recv();
        });
        let mut reader = Some(sender);

        assert!(ask_over(&mut reader, Duration::from_millis(5), Request::Front).is_none());
        assert!(reader.is_some());
        assert!(ask_over(&mut reader, Duration::from_millis(5), Request::Front).is_none());

        let started = std::time::Instant::now();
        assert!(ask_over(&mut reader, Duration::from_secs(1), Request::Front).is_none());
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(reader.is_some());
        worker.join().unwrap();
    }

    #[test]
    fn disconnected_control_reader_is_discarded() {
        let (sender, requests) = sync_channel(1);
        drop(requests);
        let mut reader = Some(sender);

        assert!(ask_over(&mut reader, Duration::from_millis(5), Request::Front).is_none());
        assert!(reader.is_none());
    }

    #[test]
    fn accessibility_listing_has_a_short_per_turn_budget() {
        assert_eq!(LIST_LIMIT, Duration::from_millis(300));
    }
}

struct Reader {
    automation: UIAutomation,
    /// Which controls are listed.
    wanted: UICondition,
    /// What is asked about each, all in one call to the program: a call for each would be slow.
    asked: UICacheRequest,
    /// Goes from an element to the one it is in.
    walker: UITreeWalker,
    /// The controls last listed. Control 1 is the first.
    listed: Vec<UIElement>,
    /// What last had the keyboard, outside opendive.
    focus: Option<UIElement>,
}

impl Reader {
    fn new() -> Result<Self> {
        let automation = UIAutomation::new()?;
        let mut wanted = automation.create_false_condition()?;
        for (kind, _) in ROLES {
            let kind = automation.create_property_condition(UIProperty::ControlType, Variant::from(kind as i32), None)?;
            wanted = automation.create_or_condition(wanted, kind)?;
        }
        let seen = automation.create_property_condition(UIProperty::IsOffscreen, Variant::from(false), None)?;
        let wanted = automation.create_and_condition(seen, wanted)?;
        let asked = automation.create_cache_request()?;
        for property in [
            UIProperty::ControlType,
            UIProperty::Name,
            UIProperty::BoundingRectangle,
            UIProperty::IsEnabled,
            UIProperty::IsOffscreen,
            UIProperty::ProcessId,
            UIProperty::IsPassword,
        ] {
            asked.add_property(property)?;
        }
        Ok(Self {
            walker: automation.get_control_view_walker()?,
            automation,
            wanted,
            asked,
            listed: Vec::new(),
            focus: None,
        })
    }

    fn list(&mut self) -> Vec<Control> {
        self.listed.clear();
        let Some(front) = InFront::find() else {
            return Vec::new();
        };
        // A window of a program run as administrator cannot be read, and gives an error or nothing.
        self.listed = self
            .automation
            .element_from_handle(handle(&front))
            .and_then(|window| window.find_all_build_cache(TreeScope::Descendants, &self.wanted, &self.asked))
            .unwrap_or_default();
        (1..)
            .zip(&self.listed)
            .filter_map(|(number, element)| control(number, element).ok().flatten())
            .filter(|control| !front.covered.iter().any(|panel| panel.contains(control.bounds.middle())))
            .collect()
    }

    fn again(&self, number: u32) -> Option<Control> {
        let listed = self.listed.get(usize::try_from(number).ok()?.checked_sub(1)?)?;
        let element = listed.build_updated_cache(&self.asked).ok()?;
        let control = control(number, &element).ok()??;
        let middle = control.bounds.middle();
        // Another program's window may have come in front of it.
        let hit = self
            .automation
            .element_from_point_build_cache(Point::new(middle.x, middle.y), &self.asked)
            .ok()?;
        (hit.get_cached_process_id().ok()? == element.get_cached_process_id().ok()?).then_some(control)
    }

    /// What a click at a place would press.
    fn under(&self, at: opendive_core::Point) -> Result<Option<Target>> {
        let hit = self
            .automation
            .element_from_point_build_cache(Point::new(at.x, at.y), &self.asked)?;
        if is_own(&hit)? {
            return Ok(None);
        }
        let found = target(&hit)?;
        if !found.role.is_empty() {
            return Ok(Some(found));
        }
        // A page can make a button of anything. Then all that names it is the text in it.
        let text = self.walker.get_first_child_build_cache(&hit, &self.asked).ok();
        let text = text.filter(|text| found.name.is_empty() && text.get_cached_control_type().is_ok_and(|kind| kind == ControlType::Text));
        let found = text.and_then(|text| target(&text).ok()).unwrap_or(found);
        // The text or the picture of a button was hit.
        let mut element = hit;
        for _ in 0..HIGHEST {
            let Ok(parent) = self.walker.get_parent_build_cache(&element, &self.asked) else {
                break;
            };
            let parent_target = target(&parent)?;
            match parent_target.role {
                "" => element = parent,
                "document" => break,
                _ => return Ok(Some(parent_target)),
            }
        }
        Ok(Some(found))
    }

    fn focused(&mut self) -> Result<Option<Target>> {
        let element = self.automation.get_focused_element_build_cache(&self.asked)?;
        if is_own(&element)? {
            return Ok(None);
        }
        let target = target(&element)?;
        self.focus = Some(element);
        Ok(Some(target))
    }

    fn give_back(&self) -> Result<bool> {
        let Some(front) = InFront::find() else {
            return Ok(false);
        };
        if !front.own_has_keyboard {
            return Ok(true);
        }
        self.automation.element_from_handle(handle(&front))?.set_focus()?;
        thread::sleep(FOCUS_PAUSE);
        // Most windows put the keyboard where it was by themselves.
        if let Some(focus) = &self.focus
            && !self.automation.compare_elements(focus, &self.automation.get_focused_element()?)?
        {
            focus.set_focus()?;
        }
        Ok(InFront::find().is_some_and(|front| !front.own_has_keyboard))
    }
}

fn handle(front: &InFront) -> Handle {
    // Windows keeps the number of a window in 32 bits, with its sign.
    Handle::from(front.window.id().unwrap_or_default().cast_signed() as isize)
}

fn is_own(element: &UIElement) -> Result<bool> {
    Ok(u32::try_from(element.get_cached_process_id()?).is_ok_and(|pid| pid == std::process::id()))
}

/// What was read about an element, also one of a kind that is not listed.
fn target(element: &UIElement) -> Result<Target> {
    let kind = element.get_cached_control_type()?;
    let role = ROLES.into_iter().find(|(listed, _)| *listed == kind).map_or("", |(_, role)| role);
    let name = element.get_cached_name().unwrap_or_default();
    // As in the list: on one line, and cut when it is long.
    let name = Control::new(0, role, &name, Bounds::new(0, 0, 1, 1), true).name;
    Ok(Target {
        role,
        name,
        secret: element.is_cached_password().unwrap_or(false),
    })
}

/// What was read about an element. Nothing for one that cannot be seen.
fn control(number: u32, element: &UIElement) -> Result<Option<Control>> {
    let kind = element.get_cached_control_type()?;
    let Some((_, role)) = ROLES.into_iter().find(|(listed, _)| *listed == kind) else {
        return Ok(None);
    };
    let place = element.get_cached_bounding_rectangle()?;
    let (Ok(width @ 1..), Ok(height @ 1..)) = (u32::try_from(place.get_width()), u32::try_from(place.get_height())) else {
        return Ok(None);
    };
    if element.is_cached_offscreen()? {
        return Ok(None);
    }
    let bounds = Bounds::new(place.get_left(), place.get_top(), width, height);
    // Some programs leave the name out, and the place is still worth knowing.
    let name = element.get_cached_name().unwrap_or_default();
    Ok(Some(Control::new(number, role, &name, bounds, element.is_cached_enabled()?)))
}
