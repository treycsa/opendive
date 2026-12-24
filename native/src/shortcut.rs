//! The shortcut that shows the panel from any program. Pressing it in the settings waits for the
//! keys to use instead, which work at once. Esc leaves it as it was.

use std::rc::Rc;

use crate::desktop::{Desktop, PushToTalk, Summon, message_of};

/// The names of the keys that are only ever held with another.
const MODIFIERS: [&str; 5] = ["Control", "Shift", "Alt", "Meta", "AltGraph"];

/// Said while keys are waited for and only those held with them came: the rest went to the program
/// that holds them.
pub const HELD_ELSEWHERE: &str = "Nothing happened. Another app may be using those keys.";

/// Said when the shortcut does nothing because another program holds it.
pub const TAKEN: &str = "Another app is using these keys. Please choose others.";

/// One key pressed or let go, with the keys held with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPress {
    /// Where the key is, by the name a US keyboard gives it: "KeyO", "Space", "ControlLeft".
    pub code: String,
    /// What the key writes or is called: "o", " ", "Control", "Escape".
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on a Mac, the Windows key elsewhere.
    pub meta: bool,
    /// The key is held, and says so again.
    pub repeat: bool,
}

impl KeyPress {
    /// Whether the key is only ever held with another.
    pub fn is_modifier(&self) -> bool {
        MODIFIERS.contains(&self.key.as_str())
    }

    /// Whether any key is held with it.
    pub fn held(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.meta
    }
}

/// The keys pressed together, as the shortcut is read: "ctrl+shift+Space".
///
/// Windows finds a letter by what is printed on the key and macOS by where the key is, so on a
/// keyboard that is not laid out as a US one the same press has to be named differently.
pub fn keys_of(press: &KeyPress, mac: bool) -> String {
    let mut keys: Vec<String> = [
        (press.ctrl, "ctrl"),
        (press.alt, "alt"),
        (press.shift, "shift"),
        (press.meta, "super"),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, name)| name.to_owned())
    .collect();
    let mut letters = press.key.chars();
    let key = match (letters.next(), letters.next()) {
        (Some(letter), None) if !mac && letter.is_ascii_alphabetic() => format!("Key{}", letter.to_ascii_uppercase()),
        _ => press.code.clone(),
    };
    keys.push(key);
    keys.join("+")
}

/// The shortcut's row in the settings.
pub struct ShortcutSetting {
    desktop: Rc<dyn Desktop>,
    mac: bool,
    shortcut: Option<Summon>,
    recording: bool,
    problem: String,
}

impl ShortcutSetting {
    pub fn new(desktop: Rc<dyn Desktop>, mac: bool) -> Self {
        let (shortcut, problem) = match desktop.shortcut() {
            Ok(shortcut) => (Some(shortcut), String::new()),
            Err(failure) => (None, message_of(&failure)),
        };
        Self {
            desktop,
            mac,
            shortcut,
            recording: false,
            problem,
        }
    }

    /// Whether the row is there at all: not while nothing is known of the shortcut.
    pub fn shown(&self) -> bool {
        self.shortcut.is_some() || !self.problem.is_empty()
    }

    /// What is said under the row: why something failed, or that the shortcut does nothing.
    pub fn note(&self) -> &str {
        if !self.problem.is_empty() {
            &self.problem
        } else if self.shortcut.as_ref().is_some_and(|shortcut| shortcut.taken) {
            TAKEN
        } else {
            ""
        }
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    /// What the button says: the keys, or that new ones are waited for.
    pub fn button(&self) -> Option<String> {
        let shortcut = self.shortcut.as_ref()?;
        Some(if self.recording {
            "Press keys".to_owned()
        } else {
            shortcut.keys.clone()
        })
    }

    /// Whether there is a way back to the usual shortcut: there is none from the usual one itself.
    pub fn offers_default(&self) -> bool {
        self.shortcut.as_ref().is_some_and(|shortcut| !shortcut.usual) && !self.recording
    }

    /// The button: it starts waiting for keys, or stops.
    pub fn press(&mut self) {
        if self.shortcut.is_none() {
            return;
        }
        self.problem.clear();
        self.recording = !self.recording;
    }

    pub fn use_default(&mut self) {
        self.change(None);
    }

    /// A key, while the row is in front. The keys go nowhere else while they are waited for.
    pub fn key_down(&mut self, press: &KeyPress) {
        if !self.recording || press.repeat || press.is_modifier() {
            return;
        }
        if press.key == "Escape" && !press.held() {
            self.recording = false;
        } else {
            let keys = keys_of(press, self.mac);
            self.change(Some(&keys));
        }
    }

    /// A key let go. Keys another program holds never get here: only the Ctrl or Alt held with them does.
    pub fn key_up(&mut self, press: &KeyPress) {
        if self.recording && press.is_modifier() {
            HELD_ELSEWHERE.clone_into(&mut self.problem);
        }
    }

    /// Another window came in front: the keys pressed there are not for this.
    pub fn blur(&mut self) {
        self.recording = false;
    }

    /// Whether a key pressed on the button is kept from pressing it: a shortcut with Space in it,
    /// tried out here, is not a press of the button.
    pub fn swallows(press: &KeyPress) -> bool {
        press.ctrl || press.alt || press.meta
    }

    fn change(&mut self, keys: Option<&str>) {
        self.recording = false;
        self.problem.clear();
        match self.desktop.set_shortcut(keys) {
            Ok(shortcut) => self.shortcut = Some(shortcut),
            Err(failure) => self.problem = message_of(&failure),
        }
    }
}

/// The separately configurable global key that records while held.
pub struct PushToTalkSetting {
    desktop: Rc<dyn Desktop>,
    mac: bool,
    shortcut: Option<PushToTalk>,
    recording: bool,
    problem: String,
}

impl PushToTalkSetting {
    pub fn new(desktop: Rc<dyn Desktop>, mac: bool) -> Self {
        let (shortcut, problem) = match desktop.push_to_talk() {
            Ok(shortcut) => (shortcut, String::new()),
            Err(failure) => (None, message_of(&failure)),
        };
        Self { desktop, mac, shortcut, recording: false, problem }
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    pub fn button(&self) -> String {
        if self.recording {
            "Press keys".to_owned()
        } else {
            self.shortcut.as_ref().map_or_else(|| "Set Shortcut".to_owned(), |shortcut| shortcut.keys.clone())
        }
    }

    pub fn offers_disable(&self) -> bool {
        self.shortcut.is_some() && !self.recording
    }

    pub fn note(&self) -> &str {
        if !self.problem.is_empty() {
            &self.problem
        } else if self.shortcut.as_ref().is_some_and(|shortcut| shortcut.taken) {
            TAKEN
        } else {
            ""
        }
    }

    pub fn press(&mut self) {
        self.problem.clear();
        self.recording = !self.recording;
    }

    pub fn disable(&mut self) {
        self.change(None);
    }

    pub fn key_down(&mut self, press: &KeyPress) {
        if !self.recording || press.repeat || press.is_modifier() {
            return;
        }
        if press.key == "Escape" && !press.held() {
            self.recording = false;
        } else {
            let keys = keys_of(press, self.mac);
            self.change(Some(&keys));
        }
    }

    pub fn key_up(&mut self, press: &KeyPress) {
        if self.recording && press.is_modifier() {
            HELD_ELSEWHERE.clone_into(&mut self.problem);
        }
    }

    pub fn blur(&mut self) {
        self.recording = false;
    }

    fn change(&mut self, keys: Option<&str>) {
        self.recording = false;
        self.problem.clear();
        match self.desktop.set_push_to_talk(keys) {
            Ok(shortcut) => self.shortcut = shortcut,
            Err(failure) => self.problem = message_of(&failure),
        }
    }
}
