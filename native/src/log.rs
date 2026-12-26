//! The log: one file in the app's own folder on this computer, and the one before it. It is sent
//! nowhere. What goes in is worded by `opendive_core::log`, which leaves out what is private.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use opendive_core::log::{self, clean};
use opendive_core::{Ending, Error, Event};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const FILE: &str = "opendive.log";

/// What the file becomes once it is full. The one that had this name is gone then.
const OLD: &str = "opendive.old.log";

/// How large a file gets, in bytes.
const LARGEST: u64 = 1024 * 1024;

/// The log of this app. Nothing until it is started, and then nothing is written.
static LOG: OnceLock<Log> = OnceLock::new();

struct Log {
    folder: PathBuf,
    largest: u64,
    /// The keys in use: they are left out wherever they turn up, whatever they look like. It is held
    /// while a line is written, so two lines never mix.
    keys: Mutex<Vec<String>>,
}

impl Log {
    fn write(&self, text: &str) -> io::Result<()> {
        let keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let text = keys.iter().fold(text.to_owned(), |text, key| text.replace(key, "[hidden]"));
        let file = self.folder.join(FILE);
        if fs::metadata(&file).is_ok_and(|file| file.len() >= self.largest) {
            fs::rename(&file, self.folder.join(OLD))?;
        }
        let now = OffsetDateTime::now_utc();
        let now = now.replace_nanosecond(now.nanosecond() / 1_000_000 * 1_000_000).unwrap_or(now);
        let line = format!("{} {}\n", now.format(&Rfc3339).unwrap_or_default(), clean(&text));
        OpenOptions::new().create(true).append(true).open(file)?.write_all(line.as_bytes())
    }

    fn hide(&self, key: &str) {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        if !key.is_empty() && !keys.iter().any(|known| known == key) {
            keys.push(key.to_owned());
        }
    }
}

/// Starts the log in this folder, with what is needed to read it. A crash is written there too.
pub fn start(folder: &Path, about: &str) {
    if fs::create_dir_all(folder).is_err() {
        return;
    }
    let log = Log {
        folder: folder.to_owned(),
        largest: LARGEST,
        keys: Mutex::default(),
    };
    if LOG.set(log).is_err() {
        return;
    }
    write(about);
    let usual = panic::take_hook();
    panic::set_hook(Box::new(move |crash| {
        write(&crashed(crash));
        usual(crash);
    }));
}

/// Adds a line. One that cannot be written must not end what it is about.
pub fn write(text: &str) {
    if let Some(log) = LOG.get() {
        let _ = log.write(text);
    }
}

/// From now on this key is left out of every line.
pub fn hide(key: &str) {
    if let Some(log) = LOG.get() {
        log.hide(key);
    }
}

/// Where it broke. What it said may quote what was typed or read, so it is kept up to its first quote.
fn crashed(crash: &PanicHookInfo<'_>) -> String {
    let place = crash
        .location()
        .map(|at| format!("{}:{}", at.file(), at.line()))
        .unwrap_or_default();
    let said = crash.payload();
    let said = said
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| said.downcast_ref::<String>().map(String::as_str));
    format!("crash at {place}: {}", log::reason(unquoted(said.unwrap_or("it said nothing"))))
}

fn unquoted(said: &str) -> &str {
    said.split(['`', '"', '\'']).next().unwrap_or_default()
}

/// The line for something that happened in a run, `after` the one before it. Nothing for what the next
/// one says as well.
pub fn event(event: &Event<'_>, after: Duration) -> Option<String> {
    let ms = after.as_millis();
    Some(match event {
        Event::Asking { turn } => format!("turn {turn}"),
        Event::Timing { .. } => return None,
        Event::Replied => format!("answered in {ms} ms"),
        Event::Retrying => "the mouse or desktop changed; asking again".to_owned(),
        Event::Redirected => "the person added a direction; asking again".to_owned(),
        Event::TextDelta(_) => return None,
        Event::Aim(_) => return None,
        Event::Step(step) => format!("{}: done in {ms} ms", log::step(step)),
        Event::Problem { error, .. } => format!("not done: {}", log::error(error)),
        Event::Waiting => "the person has the mouse".to_owned(),
        Event::Approval { danger, .. } => format!("asked first, it may {}", log::risk(danger.risk)),
        Event::Answered { yes } => format!("{} after {ms} ms", if *yes { "allowed" } else { "not allowed" }),
    })
}

/// The line for how a run ended.
pub fn ending(ending: &Result<Ending, Error>) -> String {
    match ending {
        Ok(Ending::Done { .. }) => "ended: the model said it was done".to_owned(),
        Ok(Ending::Shown) => "ended: dry-run shows one turn".to_owned(),
        Ok(Ending::Stopped) => "ended: the person stopped it".to_owned(),
        Ok(Ending::OutOfTurns) => format!("ended: out of turns, after {}", opendive_core::agent::MAX_TURNS),
        Err(error) => format!("failed: {}", log::error(error)),
    }
}

#[cfg(test)]
mod tests {
    use opendive_core::ModelError;

    use super::*;

    /// A log of its own in an empty folder, which is deleted at the end.
    struct Kept(Log);

    impl Kept {
        fn new(name: &str, largest: u64) -> Self {
            let folder = std::env::temp_dir().join(format!("opendive-log-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(Log {
                folder,
                largest,
                keys: Mutex::default(),
            })
        }

        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.0.folder.join(file)).unwrap_or_default()
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.folder);
        }
    }

    #[test]
    fn each_line_has_its_time_and_cannot_start_another() {
        let log = Kept::new("lines", LARGEST);
        log.0.write("one\ntwo").unwrap();
        log.0.write("three").unwrap();

        let text = log.read(FILE);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("20") && lines[0].ends_with("Z one two"), "{text}");
    }

    #[test]
    fn a_key_never_reaches_the_file_whatever_it_looks_like() {
        let log = Kept::new("keys", LARGEST);
        // Nothing about this one looks like a key, so only knowing it helps.
        log.0.hide("my-own-key");
        log.0.hide("");
        for message in ["bad key my-own-key", "bad key sk-0123456789abcdef", "Bearer abcdef"] {
            let failed = Err(ModelError::Refused {
                status: 401,
                message: message.into(),
            }
            .into());
            log.0.write(&ending(&failed)).unwrap();
        }

        let text = log.read(FILE);
        assert_eq!(text.matches("(401)").count(), 3);
        for key in ["my-own-key", "sk-0", "abcdef"] {
            assert!(!text.contains(key), "{text}");
        }
    }

    #[test]
    fn a_crash_is_written_down_without_what_it_quotes() {
        let said = "byte index 3 is not a char boundary; it is inside 'é' of `hunter2é`";
        assert_eq!(unquoted(said), "byte index 3 is not a char boundary; it is inside ");
    }

    #[test]
    fn a_full_file_makes_way_and_only_one_before_it_is_kept() {
        let log = Kept::new("full", 100);
        for number in 0..50 {
            log.0.write(&format!("line {number}")).unwrap();
        }

        assert!(log.read(FILE).ends_with("line 49\n"));
        assert!(!log.read(OLD).is_empty());
        assert!(log.read(FILE).len() + log.read(OLD).len() < 300);
        assert_eq!(fs::read_dir(&log.0.folder).unwrap().count(), 2);
    }

    #[test]
    fn every_ending_has_a_reason_of_its_own() {
        let endings = [
            Ok(Ending::Done { summary: "hunter2".into() }),
            Ok(Ending::Shown),
            Ok(Ending::Stopped),
            Ok(Ending::OutOfTurns),
            Err(ModelError::Blank.into()),
            Err(ModelError::Unreachable("https://example.com took too long to answer.".into()).into()),
        ];
        let lines: Vec<String> = endings.iter().map(ending).collect();
        let mut different = lines.clone();
        different.sort();
        different.dedup();
        assert_eq!(different.len(), lines.len());
        assert!(!lines[0].contains("hunter2"));
        assert!(lines[5].contains("took too long"));
    }
}
