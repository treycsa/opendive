//! Read-only status for the local CCTV wall hub.
//!
//! This client reads only the fixed loopback status endpoint. It does not request frames or
//! control data, and it never exposes the hub's raw error text, IP addresses, or control values.

use std::time::Duration;

use serde::Deserialize;

const STATUS_URL: &str = "http://127.0.0.1:8899/status.json";
const WALL_URL: &str = "http://127.0.0.1:8899/";
const REQUEST_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_STATUS_BYTES: u64 = 64 * 1024;
const MAX_STATUS_ROWS: usize = 32;
const MAX_LABEL_CHARS: usize = 48;
const FRESH_AGE_SECS: f64 = 10.0;

#[derive(Deserialize)]
struct HubEntry {
    label: Option<String>,
    age_s: Option<f64>,
    frames: Option<u64>,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum FrameState {
    Fresh,
    Unknown,
    Stale,
    Failed,
}

impl FrameState {
    fn label(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Unknown => "unknown",
            Self::Stale => "stale",
            Self::Failed => "failed",
        }
    }
}

impl HubEntry {
    fn state(&self) -> FrameState {
        if self.error.as_ref().is_some_and(|error| !error.trim().is_empty()) {
            return FrameState::Failed;
        }
        let (Some(age), Some(frames)) = (self.age_s, self.frames) else {
            return FrameState::Unknown;
        };
        if !age.is_finite() || age < 0.0 || frames == 0 {
            return FrameState::Unknown;
        }
        if age <= FRESH_AGE_SECS {
            FrameState::Fresh
        } else {
            FrameState::Stale
        }
    }

    fn display_row(&self) -> String {
        let label = clean_label(self.label.as_deref().unwrap_or_default());
        let age = match self.age_s {
            Some(age) if age.is_finite() && age >= 0.0 && age < 60.0 => format!("{age:.1}s"),
            Some(age) if age.is_finite() && age >= 60.0 && age < 360_000.0 => format!("{:.0}m", age / 60.0),
            Some(age) if age.is_finite() && age >= 360_000.0 => ">99h".to_owned(),
            _ => "unknown".to_owned(),
        };
        format!("{label}: {} · age {age}", self.state().label())
    }
}

fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .proxy(None)
        .build()
        .into()
}

fn read_entries() -> Result<Vec<HubEntry>, String> {
    let mut response = client()
        .get(STATUS_URL)
        .call()
        .map_err(|_| "The local CCTV hub did not answer with a usable status.".to_owned())?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_STATUS_BYTES)
        .read_to_string()
        .map_err(|_| "The local CCTV status could not be read within its size limit.".to_owned())?;
    let entries: Vec<HubEntry> =
        serde_json::from_str(&body).map_err(|_| "The local CCTV hub returned an unsupported status format.".to_owned())?;
    if entries.len() > MAX_STATUS_ROWS {
        return Err("The local CCTV hub returned more cameras than OpenDive can list.".to_owned());
    }
    Ok(entries)
}

fn clean_label(label: &str) -> String {
    let mut cleaned = String::new();
    let mut pending_space = false;
    for character in label.chars() {
        if character.is_control() || character.is_whitespace() || matches!(character,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            pending_space = !cleaned.is_empty();
            continue;
        }
        if pending_space && cleaned.chars().count() < MAX_LABEL_CHARS {
            cleaned.push(' ');
        }
        pending_space = false;
        if cleaned.chars().count() >= MAX_LABEL_CHARS {
            break;
        }
        cleaned.push(character);
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "Unnamed camera".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// Reads concise, redacted camera status rows from the fixed local CCTV hub.
pub fn status() -> Result<Vec<String>, String> {
    Ok(read_entries()?.iter().map(HubEntry::display_row).collect())
}

/// Opens the local CCTV wall in the browser after the hub returns a valid status document.
pub fn open_wall() -> Result<(), String> {
    read_entries()?;
    open::that_detached(WALL_URL).map_err(|_| "The local CCTV wall could not be opened.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_requires_recent_frames_and_no_error() {
        let mut feed = HubEntry {
            label: Some("Office\nScreen".into()),
            frames: Some(1),
            age_s: Some(10.0),
            error: None,
        };
        assert_eq!(feed.display_row(), "Office Screen: fresh · age 10.0s");
        feed.age_s = Some(11.0);
        assert!(matches!(feed.state(), FrameState::Stale));
        feed.frames = Some(0);
        assert!(matches!(feed.state(), FrameState::Unknown));
        feed.error = Some("private camera details".into());
        assert_eq!(feed.display_row(), "Office Screen: failed · age 11.0s");
    }
}
