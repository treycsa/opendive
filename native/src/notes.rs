//! A local, literal note. Never use dictated text as a path or as an input command.
use std::io::{self, Write};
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
