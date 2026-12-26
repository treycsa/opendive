//! The keys heard anywhere on the computer: the shortcut that shows the panel, which can be changed
//! in the settings, Esc, which stops the goal being worked on, and Backslash, which toggles mute.
//!
//! Another program may hold the same keys. Then the shortcut does nothing, the settings say so, and
//! the tray icon still shows the panel. Esc is held only while a goal is worked on: the rest of the
//! time it belongs to whatever program is in front.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use opendive_model::shortcut;

use crate::desktop::{PushToTalk, Summon};

pub const MAC: bool = cfg!(target_os = "macos");

/// What a press of one of these keys asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    /// The shortcut: show the panel, or hide it.
    Summon,
    /// Esc: stop the goal.
    Stop,
    /// The global Backslash key: toggle microphone mute.
    Mute,
    /// The configured push-to-talk key went down.
    TalkDown,
    /// The configured push-to-talk key was released.
    TalkUp,
}

/// Beside Ctrl+Space, which is the microphone while the panel is in front. Ctrl+Space itself
/// switches keyboards on many computers, and Alt+Space opens the menu of a window on Windows.
pub fn usual() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space)
}

pub fn stop_key() -> HotKey {
    HotKey::new(None, Code::Escape)
}

pub fn mute_key() -> HotKey {
    HotKey::new(None, Code::Backslash)
}

#[derive(Clone, Copy)]
struct Chosen {
    shortcut: HotKey,
    taken: bool,
}

impl Chosen {
    fn shown(self) -> Summon {
        Summon {
            keys: label(self.shortcut, MAC),
            taken: self.taken,
            usual: self.shortcut == usual(),
        }
    }
}

/// The keys this app holds. They are the system's to give, so this lives on the thread that draws
/// the windows, and what is pressed is told from whichever thread hears it.
pub struct Keys {
    /// Nothing where the system lends no keys: then the shortcut is taken, and Esc never stops a goal.
    manager: Option<GlobalHotKeyManager>,
    chosen: Cell<Chosen>,
    push_to_talk: Cell<Option<Chosen>>,
    push_to_talk_id: Arc<AtomicU32>,
    /// The file the shortcut is saved in, which is the file of the settings.
    file: PathBuf,
    /// Whether Esc is held now.
    esc: Cell<bool>,
}

impl Keys {
    /// Takes the saved shortcut, or the usual one. Each press of a key held here is told to `pressed`.
    pub fn start(file: PathBuf, pressed: impl Fn(Pressed) + Send + Sync + 'static) -> Self {
        let stop = stop_key().id();
        let mute = mute_key().id();
        let manager = GlobalHotKeyManager::new().ok();
        let saved = shortcut::read(&file);
        let shortcut = saved.and_then(|keys| read(&keys, MAC).ok()).unwrap_or_else(usual);
        let taken = manager.as_ref().is_none_or(|manager| manager.register(shortcut).is_err());
        if let Some(manager) = manager.as_ref() {
            let _ = manager.register(mute_key());
        }
        let push_to_talk_id = Arc::new(AtomicU32::new(0));
        let push_to_talk = shortcut::read_push_to_talk(&file).and_then(|keys| {
            let Ok(key) = read(&keys, MAC) else {
                let _ = shortcut::save_push_to_talk(&file, None);
                return None;
            };
            if key == shortcut || key == stop_key() {
                let _ = shortcut::save_push_to_talk(&file, None);
                return None;
            }
            let taken = manager.as_ref().is_none_or(|manager| manager.register(key).is_err());
            if !taken {
                push_to_talk_id.store(key.id(), Ordering::Relaxed);
            }
            Some(Chosen { shortcut: key, taken })
        });
        let event_push_to_talk_id = push_to_talk_id.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.id() == stop {
                if event.state() == HotKeyState::Pressed {
                    pressed(Pressed::Stop);
                }
            } else if event_push_to_talk_id.load(Ordering::Relaxed) == event.id() && event.id() != 0 {
                pressed(match event.state() {
                    HotKeyState::Pressed => Pressed::TalkDown,
                    HotKeyState::Released => Pressed::TalkUp,
                });
            } else if event.id() == mute && event.state() == HotKeyState::Pressed {
                pressed(Pressed::Mute);
            } else if event.state() == HotKeyState::Pressed {
                pressed(Pressed::Summon);
            }
        }));
        Self {
            manager,
            chosen: Cell::new(Chosen { shortcut, taken }),
            push_to_talk: Cell::new(push_to_talk),
            push_to_talk_id,
            file,
            esc: Cell::new(false),
        }
    }

    pub fn now(&self) -> Summon {
        self.chosen.get().shown()
    }

    pub fn mute_available(&self) -> bool {
        // M is handled by the panel before focused text fields. This remains available even if
        // another app owns the optional global Backslash fallback.
        true
    }

    pub fn push_to_talk(&self) -> Option<PushToTalk> {
        self.push_to_talk.get().map(|chosen| PushToTalk {
            keys: label(chosen.shortcut, MAC),
            taken: chosen.taken,
        })
    }

    /// Registers and saves a separate push-to-talk key, or disables it. A failed registration or
    /// save leaves the old key in place.
    pub fn set_push_to_talk(&self, keys: Option<&str>) -> Result<Option<PushToTalk>, String> {
        let Some(keys) = keys else {
            shortcut::save_push_to_talk(&self.file, None).map_err(|error| format!("The setting could not be saved: {error}"))?;
            if let Some(old) = self.push_to_talk.take()
                && !old.taken
                && let Some(manager) = &self.manager
            {
                let _ = manager.unregister(old.shortcut);
            }
            self.push_to_talk_id.store(0, Ordering::Relaxed);
            return Ok(None);
        };
        let shortcut = read(keys, MAC).map_err(str::to_owned)?;
        if shortcut == self.chosen.get().shortcut || shortcut == stop_key() {
            return Err("Choose a key that is different from the summon and stop shortcuts.".to_owned());
        }
        if self.push_to_talk.get().is_some_and(|old| old.shortcut == shortcut && !old.taken) {
            return Ok(self.push_to_talk());
        }
        let manager = self
            .manager
            .as_ref()
            .ok_or_else(|| "Global shortcuts are unavailable.".to_owned())?;
        manager
            .register(shortcut)
            .map_err(|_| "Another app is using those keys.".to_owned())?;
        let old = self.push_to_talk.get();
        let old_id = old.filter(|old| !old.taken).map_or(0, |old| old.shortcut.id());
        self.push_to_talk_id.store(shortcut.id(), Ordering::Relaxed);
        if let Err(error) = shortcut::save_push_to_talk(&self.file, Some(keys)) {
            self.push_to_talk_id.store(old_id, Ordering::Relaxed);
            let _ = manager.unregister(shortcut);
            return Err(format!("The setting could not be saved: {error}"));
        }
        if let Some(old) = self.push_to_talk.replace(Some(Chosen { shortcut, taken: false }))
            && !old.taken
        {
            let _ = manager.unregister(old.shortcut);
        }
        Ok(self.push_to_talk())
    }

    /// Changes the shortcut and saves it. The old one is let go only once the new one is held and
    /// saved, so a refusal leaves everything as it was.
    pub fn change(&self, keys: Option<&str>) -> Result<Summon, String> {
        let shortcut = keys.map_or_else(|| Ok(usual()), |keys| read(keys, MAC))?;
        if self.push_to_talk.get().is_some_and(|ptt| ptt.shortcut == shortcut) {
            return Err("Choose a shortcut different from Push to talk.".to_owned());
        }
        let old = self.chosen.get();
        if shortcut == old.shortcut && !old.taken {
            return Ok(old.shown());
        }
        let taken = || format!("{} is taken by another program.", label(shortcut, MAC));
        let manager = self.manager.as_ref().ok_or_else(taken)?;
        manager.register(shortcut).map_err(|_| taken())?;
        let kept = (shortcut != usual()).then(|| shortcut.to_string());
        if let Err(error) = shortcut::save(&self.file, kept.as_deref()) {
            let _ = manager.unregister(shortcut);
            return Err(format!("The shortcut could not be saved: {error}"));
        }
        if !old.taken {
            let _ = manager.unregister(old.shortcut);
        }
        let new = Chosen { shortcut, taken: false };
        self.chosen.set(new);
        Ok(new.shown())
    }

    /// Takes Esc for a goal. Another program may already hold it: then the goal goes on without it,
    /// and the answer is false.
    pub fn hold_esc(&self) -> bool {
        if !self.esc.get() {
            let held = self.manager.as_ref().is_some_and(|manager| manager.register(stop_key()).is_ok());
            self.esc.set(held);
        }
        self.esc.get()
    }

    /// Gives Esc back once the goal has ended, however it ended.
    pub fn give_back_esc(&self) {
        if self.esc.replace(false)
            && let Some(manager) = &self.manager
        {
            // If it cannot be given back now, it is when the app closes.
            let _ = manager.unregister(stop_key());
        }
    }
}

/// Reads keys such as `ctrl+shift+Space`, or says why they cannot be the shortcut.
pub fn read(keys: &str, mac: bool) -> Result<HotKey, &'static str> {
    let shortcut: HotKey = keys.parse().map_err(|_| "That key can't be used.")?;
    if shortcut.key == Code::Escape {
        return Err("Esc is used to stop a task.");
    }
    // Shift and a letter is only a capital letter.
    if !shortcut.mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER) {
        return Err(if mac {
            "Please include Cmd, Ctrl or Option."
        } else {
            "Please include Ctrl or Alt."
        });
    }
    if shortcut == HotKey::new(Some(Modifiers::CONTROL), Code::Space) {
        return Err("Ctrl+Space is used for the microphone.");
    }
    if is_reserved(shortcut, mac) {
        return Err(if mac {
            "That shortcut is used by macOS."
        } else {
            "That shortcut is used by Windows."
        });
    }
    Ok(shortcut)
}

/// Whether the system, or copying and pasting in every program, depends on these keys.
fn is_reserved(shortcut: HotKey, mac: bool) -> bool {
    const CTRL: Modifiers = Modifiers::CONTROL;
    const ALT: Modifiers = Modifiers::ALT;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const CMD: Modifiers = Modifiers::SUPER;
    let HotKey { mods, key, .. } = shortcut;
    let editing = matches!(key, Code::KeyA | Code::KeyC | Code::KeyS | Code::KeyV | Code::KeyX | Code::KeyZ);
    if mac {
        let cmd = editing || matches!(key, Code::Space | Code::Tab | Code::KeyH | Code::KeyM | Code::KeyQ | Code::KeyW);
        return (mods == CMD && cmd)
            || (mods == CMD | SHIFT && matches!(key, Code::Tab | Code::KeyQ | Code::Digit3 | Code::Digit4 | Code::Digit5))
            || (mods == CMD | CTRL && key == Code::KeyQ)
            || (mods == CMD | ALT && key == Code::Space)
            || (mods == CTRL | ALT && key == Code::Space);
    }
    // Windows keeps every shortcut with its own key for itself.
    mods.contains(CMD)
        || (mods == CTRL && editing)
        || (mods.contains(ALT) && key == Code::Tab)
        || (mods == ALT && key == Code::F4)
        || (mods == CTRL | ALT && key == Code::Delete)
}

/// The shortcut in the words on the keys.
pub fn label(shortcut: HotKey, mac: bool) -> String {
    let names = [
        (Modifiers::CONTROL, "Ctrl"),
        (Modifiers::ALT, if mac { "Option" } else { "Alt" }),
        (Modifiers::SHIFT, "Shift"),
        (Modifiers::SUPER, if mac { "Cmd" } else { "Win" }),
    ];
    let key = shortcut.key.to_string();
    let key = ["Key", "Digit", "Arrow"]
        .into_iter()
        .find_map(|kind| key.strip_prefix(kind))
        .unwrap_or(&key);
    let mut words: Vec<&str> = names
        .into_iter()
        .filter(|(held, _)| shortcut.mods.contains(*held))
        .map(|(_, name)| name)
        .collect();
    words.push(key);
    words.join("+")
}
