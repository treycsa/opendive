//! A step in a few plain words, as the panel lists it.

use opendive_core::{Button, Command, Key, Step};

/// The longest typed text, or name of what is opened, shown whole.
const TEXT_SHOWN: usize = 40;

/// A command in a few plain words: "Double-click", "Scroll down 3".
pub fn step_title(command: &Command) -> String {
    match command {
        Command::Move { .. } => "Move the pointer".to_owned(),
        Command::Click { button, count, .. } => {
            let name = match count {
                2 => "Double-click",
                3 => "Triple-click",
                _ => "Click",
            };
            match button {
                Button::Left => name.to_owned(),
                Button::Right => format!("Right {}", name.to_lowercase()),
                Button::Middle => format!("Middle {}", name.to_lowercase()),
            }
        }
        Command::Drag { .. } => "Drag".to_owned(),
        Command::Scroll { dx, dy, .. } => {
            let parts: Vec<String> = [turn(*dy, "down", "up"), turn(*dx, "right", "left")]
                .into_iter()
                .flatten()
                .collect();
            if parts.is_empty() {
                "Scroll".to_owned()
            } else {
                format!("Scroll {}", parts.join(" and "))
            }
        }
        Command::Type { text } => format!("Type “{}”", shortened(text)),
        Command::Open { name } => format!("Open {}", shortened(name)),
        Command::Key { keys } => format!("Press {}", keys.iter().map(|key| key_name(*key)).collect::<Vec<_>>().join("+")),
        Command::Wait { ms } if *ms >= 1000 => format!("Wait {} s", *ms as f64 / 1000.0),
        Command::Wait { ms } => format!("Wait {ms} ms"),
        Command::Ask { question } if question.is_empty() => "Go on?".to_owned(),
        Command::Ask { question } => question.clone(),
        Command::Done { summary } if summary.is_empty() => "Done".to_owned(),
        Command::Done { summary } => summary.clone(),
        Command::Chrome { command } => format!("Chrome {}", shortened(&command.to_string())),
    }
}

/// Where a step acts on the screen, or nothing for a step with no place.
pub fn step_place(step: &Step) -> String {
    step.at.map(|at| format!("{}, {}", at.x, at.y)).unwrap_or_default()
}

fn shortened(text: &str) -> String {
    if text.chars().count() > TEXT_SHOWN {
        format!("{}…", text.chars().take(TEXT_SHOWN).collect::<String>())
    } else {
        text.to_owned()
    }
}

/// A key as it is printed on a keyboard: "Ctrl", "Page Up", "T".
fn key_name(key: Key) -> String {
    match key {
        Key::PageUp => "Page Up".to_owned(),
        Key::PageDown => "Page Down".to_owned(),
        key => {
            let name = key.to_string();
            let mut chars = name.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

fn turn(notches: i32, forward: &str, back: &str) -> Option<String> {
    match notches {
        0 => None,
        notches if notches > 0 => Some(format!("{forward} {notches}")),
        notches => Some(format!("{back} {}", notches.unsigned_abs())),
    }
}
