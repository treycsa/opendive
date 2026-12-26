//! A local, literal note. Never use dictated text as a path or as an input command.
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use opendive_core::{Ending, Mode};

/// The short prompt staged when a local text note is dropped onto the composer.
/// The note's path and contents are deliberately not added to this prompt.
pub const DROPPED_NOTE_TASK: &str = "Switch to the note I just opened and type into it.";

/// Checks a user-dropped path without reading its contents.
///
/// Only one regular `.txt`, `.md`, or `.markdown` file is accepted. Keeping this check separate
/// from opening the path makes it clear that a file drop is never an implicit upload or import.
pub fn validate_drop(paths: &[PathBuf]) -> Result<&Path, &'static str> {
    let [path] = paths else {
        return Err("Drop one local text note onto the command box.");
    };

    let extension = path.extension().and_then(|extension| extension.to_str());
    if !extension.is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown")) {
        return Err("Drop a .txt or .md note onto the command box.");
    }

    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(path),
        Ok(_) => Err("That path is not a text note file."),
        Err(_) => Err("OpenDive could not access that note."),
    }
}

pub fn body(line: &str) -> Option<&str> {
    let line = line.trim();
    for prefix in ["take a note", "make a note", "write a note"] {
        if line.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix)) {
            let rest = &line[prefix.len()..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim_start());
            }
            if let Some(text) = rest.strip_prefix([':', ',', '.', '!', '?']) {
                return Some(text.trim_start());
            }
        }
    }
    None
}

/// Whether a plain, explicit voice command asks to open the newest note in OpenDive's Notes folder.
pub fn opens_latest(line: &str) -> bool {
    let line = line.trim().trim_end_matches(['.', '!', '?']).trim().to_ascii_lowercase();
    matches!(
        line.as_str(),
        "open my latest note" | "open the latest note" | "open latest note" | "open my last note" | "open the last note" | "open last note"
    )
}

/// Text after an explicit request to append to OpenDive's newest local note. `Some("")` means the
/// person started the command but left out the text; callers can explain that locally without
/// sending an incomplete note request to the model.
pub fn append_latest_body(line: &str) -> Option<&str> {
    const PREFIXES: &[&str] = &[
        "add to my latest note",
        "append to my latest note",
        "add to latest note",
        "append to latest note",
        "add to last note",
        "append to last note",
        "add to my last note",
        "append to my last note",
    ];
    let line = line.trim();
    PREFIXES.iter().find_map(|prefix| {
        let start = line.get(..prefix.len())?;
        if !start.eq_ignore_ascii_case(prefix) {
            return None;
        }
        let rest = &line[prefix.len()..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) && !rest.starts_with([':', ',', '.', '!', '?']) {
            return None;
        }
        Some(rest.trim_start_matches(|character: char| character.is_whitespace() || matches!(character, ':' | ',' | '.' | '!' | '?')))
    })
}

/// Opens the newest regular text note in OpenDive's own Notes folder. Its contents are never read.
pub fn open_latest(folder: &Path, mode: Mode, launch: impl FnOnce(&Path) -> io::Result<()>) -> Result<(Ending, String), String> {
    if mode == Mode::DryRun {
        return Ok((Ending::Shown, "Would open the latest local note.".to_owned()));
    }
    let path = latest(folder)?;
    let summary = if launch(&path).is_ok() {
        "Latest note opened."
    } else {
        "Latest note found, but I couldn’t open it."
    };
    Ok((
        Ending::Done {
            summary: summary.to_owned(),
        },
        summary.to_owned(),
    ))
}

/// Appends dictated text to the newest regular text note in OpenDive's own Notes folder. The
/// existing text stays on this computer and is never sent to a model.
pub fn append_latest(
    folder: &Path,
    text: &str,
    mode: Mode,
    launch: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(Ending, String), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Say what to add after “add to my latest note”.".to_owned());
    }
    if mode == Mode::DryRun {
        return Ok((Ending::Shown, format!("Would add this to the latest local note:\n{text}")));
    }
    let path = latest(folder)?;
    append(&path, text).map_err(|error| format!("Could not update the note. {error}"))?;
    let summary = if launch(&path).is_ok() {
        "Latest note updated and opened."
    } else {
        "Latest note updated, but I couldn’t open it."
    };
    Ok((
        Ending::Done {
            summary: summary.to_owned(),
        },
        summary.to_owned(),
    ))
}

fn latest(folder: &Path) -> Result<PathBuf, String> {
    let entries = fs::read_dir(folder).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "There is no OpenDive note yet. Say “Take a note” to create one.".to_owned()
        } else {
            format!("Could not find the latest OpenDive note. {error}")
        }
    })?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in entries {
        let entry = entry.map_err(|error| format!("Could not find the latest OpenDive note. {error}"))?;
        let path = entry.path();
        if !entry
            .file_type()
            .map_err(|error| format!("Could not inspect a local note. {error}"))?
            .is_file()
        {
            continue;
        }
        if !is_text_note(&path) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, path));
        }
    }
    newest
        .map(|(_, path)| path)
        .ok_or_else(|| "There is no OpenDive note yet. Say “Take a note” to create one.".to_owned())
}

fn is_text_note(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown"))
}

fn append(path: &Path, text: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().read(true).append(true).open(path)?;
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    file.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    file.sync_all()
}

fn save(folder: &Path, text: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for index in 0..100 {
        let path = folder.join(format!("Note-{stamp}-{index}.txt"));
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

pub fn create(folder: &Path, text: &str, mode: Mode, launch: impl FnOnce(&Path) -> io::Result<()>) -> Result<(Ending, String), String> {
    if text.is_empty() {
        return Err("Include the text after “Take a note”.".into());
    }
    if mode == Mode::DryRun {
        return Ok((Ending::Shown, format!("Would save and open a local text note\n{text}")));
    }
    let path = save(folder, text).map_err(|e| format!("Could not save the note. {e}"))?;
    let summary = if launch(&path).is_ok() {
        "Note saved."
    } else {
        "Note saved, but I couldn’t open it."
    };
    Ok((Ending::Done { summary: summary.into() }, format!("{summary} {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_folder() -> PathBuf {
        std::env::temp_dir().join(format!(
            "opendive-note-drop-{}",
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
        ))
    }

    #[test]
    fn only_explicit_note_requests_match() {
        assert_eq!(body("Take a note: Call Zoë at 3."), Some("Call Zoë at 3."));
        assert_eq!(body("Make a note."), Some(""));
        assert_eq!(body("Take a note: ...wait!"), Some("...wait!"));
        assert_eq!(body("write a notebook app"), None);
        assert_eq!(body("please explain how to take a note"), None);
    }

    #[test]
    fn existing_note_commands_need_an_explicit_latest_note_prefix() {
        assert!(opens_latest("Open my latest note."));
        assert!(opens_latest("open the last note"));
        assert!(!opens_latest("open my notes"));
        assert_eq!(append_latest_body("Add to my latest note: call Zoë at 3."), Some("call Zoë at 3."));
        assert_eq!(
            append_latest_body("append to last note, bring the charger"),
            Some("bring the charger")
        );
        assert_eq!(append_latest_body("add to my latest note"), Some(""));
        assert_eq!(append_latest_body("add to my latest note."), Some(""));
        assert_eq!(append_latest_body("add to my latest notebook: text"), None);
        assert_eq!(append_latest_body("please add this to my latest note: text"), None);
    }

    #[test]
    fn latest_note_is_opened_and_dictation_is_appended_without_reading_existing_text() {
        let folder = temp_folder();
        fs::create_dir_all(&folder).unwrap();
        let note = folder.join("Note-1.txt");
        fs::write(&note, "Existing note text.").unwrap();

        let (opened, open_message) = open_latest(&folder, Mode::Drive, |path| {
            assert_eq!(path, note.as_path());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            opened,
            Ending::Done {
                summary: "Latest note opened.".into()
            }
        );
        assert_eq!(open_message, "Latest note opened.");

        let (updated, update_message) = append_latest(&folder, "Add this line.", Mode::Drive, |path| {
            assert_eq!(path, note.as_path());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            updated,
            Ending::Done {
                summary: "Latest note updated and opened.".into()
            }
        );
        assert_eq!(update_message, "Latest note updated and opened.");
        assert_eq!(fs::read_to_string(&note).unwrap(), "Existing note text.\nAdd this line.\n");

        fs::remove_file(note).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn dry_run_does_not_open_or_change_an_existing_note() {
        let folder = temp_folder();
        fs::create_dir_all(&folder).unwrap();
        let note = folder.join("Note-1.md");
        fs::write(&note, "Keep this local.").unwrap();

        assert_eq!(open_latest(&folder, Mode::DryRun, |_| panic!()).unwrap().0, Ending::Shown);
        assert_eq!(
            append_latest(&folder, "New line.", Mode::DryRun, |_| panic!()).unwrap().0,
            Ending::Shown
        );
        assert_eq!(fs::read_to_string(&note).unwrap(), "Keep this local.");

        fs::remove_file(note).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn missing_latest_note_returns_a_voice_friendly_instruction() {
        let folder = temp_folder();
        let error = open_latest(&folder, Mode::Drive, |_| panic!()).unwrap_err();
        assert!(error.contains("Say “Take a note” to create one."));
        assert!(!folder.exists());
    }

    #[test]
    fn dry_run_writes_nothing_and_drive_never_reuses_a_file() {
        let folder = std::env::temp_dir().join(format!(
            "opendive-test-{:?}",
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let text = "../例\nkey enter";
        let (ending, _) = create(&folder, text, Mode::DryRun, |_| panic!()).unwrap();
        assert_eq!(ending, Ending::Shown);
        assert!(!folder.exists());
        for _ in 0..2 {
            create(&folder, text, Mode::Drive, |path| {
                assert_eq!(path.parent(), Some(folder.as_path()));
                assert_eq!(std::fs::read_to_string(path)?, text);
                Ok(())
            })
            .unwrap();
        }
        let files = std::fs::read_dir(&folder).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(files.len(), 2);
        for file in files {
            std::fs::remove_file(file.path()).unwrap();
        }
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn drop_accepts_one_existing_text_note_without_importing_it() {
        let folder = temp_folder();
        std::fs::create_dir_all(&folder).unwrap();
        let note = folder.join("Meeting.MD");
        std::fs::write(&note, "Keep this content local.").unwrap();

        assert_eq!(validate_drop(std::slice::from_ref(&note)), Ok(note.as_path()));
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "Keep this content local.");

        std::fs::remove_file(note).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn drop_rejects_multiple_missing_nontext_and_directory_paths() {
        let folder = temp_folder();
        std::fs::create_dir_all(&folder).unwrap();
        let note = folder.join("note.txt");
        std::fs::write(&note, "local").unwrap();
        let other = folder.join("other.md");
        std::fs::write(&other, "local").unwrap();
        let binary = folder.join("note.pdf");
        std::fs::write(&binary, "local").unwrap();
        let missing = folder.join("missing.txt");

        assert!(validate_drop(&[note.clone(), other.clone()]).is_err());
        assert!(validate_drop(std::slice::from_ref(&binary)).is_err());
        assert!(validate_drop(std::slice::from_ref(&folder)).is_err());
        assert!(validate_drop(std::slice::from_ref(&missing)).is_err());

        std::fs::remove_file(note).unwrap();
        std::fs::remove_file(other).unwrap();
        std::fs::remove_file(binary).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}
