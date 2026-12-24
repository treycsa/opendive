//! The shortcut that shows the panel, kept in the same file as the [`Settings`](crate::Settings).
//!
//! The two are saved apart: a shortcut can be chosen before any model is, and forgetting the
//! model and its key leaves the shortcut as it was. What the text means is for the app to say.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Map, Value};

use crate::settings::write;

/// What the shortcut is called in the file.
pub(crate) const SHORTCUT: &str = "shortcut";
/// The optional shortcut that records until it is released.
pub(crate) const PUSH_TO_TALK: &str = "push_to_talk";

/// The shortcut saved at `path`, or nothing for the usual one.
pub fn read(path: &Path) -> Option<String> {
    Some(saved(path).ok()?.get(SHORTCUT)?.as_str()?.to_owned())
}

/// Saves the shortcut at `path` and leaves the rest of the file alone. Nothing means the usual one.
pub fn save(path: &Path, shortcut: Option<&str>) -> io::Result<()> {
    let mut file = saved(path)?;
    match shortcut {
        Some(shortcut) => file.insert(SHORTCUT.to_owned(), shortcut.into()),
        None => file.remove(SHORTCUT),
    };
    write(path, &file)
}

/// The push-to-talk shortcut saved at `path`, when enabled.
pub fn read_push_to_talk(path: &Path) -> Option<String> {
    Some(saved(path).ok()?.get(PUSH_TO_TALK)?.as_str()?.to_owned())
}

/// Saves or disables push-to-talk without changing the summon shortcut or model settings.
pub fn save_push_to_talk(path: &Path, shortcut: Option<&str>) -> io::Result<()> {
    let mut file = saved(path)?;
    match shortcut {
        Some(shortcut) => file.insert(PUSH_TO_TALK.to_owned(), shortcut.into()),
        None => file.remove(PUSH_TO_TALK),
    };
    write(path, &file)
}

/// Everything in the file. One that is not settings counts as empty, but one that could not be
/// read is an error: writing over it would lose the key in it.
fn saved(path: &Path) -> io::Result<Map<String, Value>> {
    match fs::read(path) {
        Ok(file) => Ok(serde_json::from_slice(&file).unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}
