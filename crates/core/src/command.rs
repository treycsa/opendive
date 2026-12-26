//! The commands a model writes, one per line: `click 640 360`, `type "hello"`.
//!
//! Places are pixels of the frame the model was shown, or controls of the list it was given: `click #12`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::geometry::Point;
use crate::launch::tidy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Button {
    fn named(word: &str) -> Option<Self> {
        match word {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "middle" => Some(Self::Middle),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// A key of the keyboard, by its name in a command: `enter`, `ctrl`, `f4`, or a letter or digit.
///
/// Esc is not one of them: it is the key that stops a run, so a run cannot press it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Key {
    Ctrl,
    Shift,
    Alt,
    /// The Windows key, which is Command on a Mac.
    Win,
    Enter,
    Tab,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    /// A letter or a digit, in lower case.
    Char(char),
}

/// Every key with a name, in the order a model is told about them.
const NAMED_KEYS: [Key; 29] = [
    Key::Ctrl,
    Key::Shift,
    Key::Alt,
    Key::Win,
    Key::Enter,
    Key::Tab,
    Key::Backspace,
    Key::Delete,
    Key::Space,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

impl Key {
    /// The name of every key that has one. Letters and digits are keys too, written as themselves.
    pub fn names() -> impl Iterator<Item = String> {
        NAMED_KEYS.iter().map(Key::to_string)
    }

    /// Whether this is a key held down while another is pressed.
    pub fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Shift | Self::Alt | Self::Win)
    }

    /// The key a word names, in either case: `Ctrl` and `ctrl` are the same key.
    fn named(word: &str) -> Option<Self> {
        let word = word.to_ascii_lowercase();
        if let Some(key) = NAMED_KEYS.into_iter().find(|key| key.to_string() == word) {
            return Some(key);
        }
        let mut chars = word.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) if ch.is_ascii_alphanumeric() => Some(Self::Char(ch)),
            _ => None,
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ctrl => "ctrl",
            Self::Shift => "shift",
            Self::Alt => "alt",
            Self::Win => "win",
            Self::Enter => "enter",
            Self::Tab => "tab",
            Self::Backspace => "backspace",
            Self::Delete => "delete",
            Self::Space => "space",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::Home => "home",
            Self::End => "end",
            Self::PageUp => "pageup",
            Self::PageDown => "pagedown",
            Self::F1 => "f1",
            Self::F2 => "f2",
            Self::F3 => "f3",
            Self::F4 => "f4",
            Self::F5 => "f5",
            Self::F6 => "f6",
            Self::F7 => "f7",
            Self::F8 => "f8",
            Self::F9 => "f9",
            Self::F10 => "f10",
            Self::F11 => "f11",
            Self::F12 => "f12",
            Self::Char(ch) => return write!(f, "{ch}"),
        })
    }
}

/// A key is sent to the windows as its name.
impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.to_string()
    }
}

impl TryFrom<String> for Key {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        Self::named(&name).ok_or_else(|| format!("\"{name}\" is not a key."))
    }
}

/// Where a command acts: `640 360` or `#12`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Place {
    /// A pixel of the frame.
    Pixel(Point),
    /// The middle of a control, by its number in the list the model was given.
    Control { control: u32 },
}

impl From<Point> for Place {
    fn from(at: Point) -> Self {
        Self::Pixel(at)
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pixel(at) => write!(f, "{} {}", at.x, at.y),
            Self::Control { control } => write!(f, "#{control}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Command {
    Move {
        at: Place,
    },
    Click {
        at: Place,
        button: Button,
        count: u8,
    },
    /// The left button held at `from`, moved to `to` and let go.
    Drag {
        from: Place,
        to: Place,
    },
    /// `dx` and `dy` are wheel notches: a positive `dy` scrolls down, a positive `dx` right.
    Scroll {
        at: Place,
        dx: i32,
        dy: i32,
    },
    Type {
        text: String,
    },
    /// Keys pressed together, as a shortcut is: every key before the last is held while the last
    /// is pressed.
    Key {
        keys: Vec<Key>,
    },
    Wait {
        ms: u64,
    },
    /// Starts an app, or opens a folder or an address. [`crate::launch`] says which is meant.
    Open {
        name: String,
    },
    /// A question for the person, before something that is hard to undo.
    Ask {
        question: String,
    },
    Done {
        summary: String,
    },
    /// A typed request to the optional local Chrome companion.
    #[cfg(feature = "chrome-companion")]
    Chrome {
        command: crate::browser::BrowserCommand,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("Write a command, such as: click 640 360")]
    Empty,
    #[error("\"{0}\" is not a command. Use move, click, double, drag, scroll, type, key, open, wait, ask or done.")]
    Unknown(String),
    #[error("Write it as: {0}")]
    Usage(&'static str),
}

const MOVE: &str = "move X Y";
const CLICK: &str = "click X Y [left|right|middle] [xN]";
const DOUBLE: &str = "double X Y";
const DRAG: &str = "drag X1 Y1 X2 Y2";
const SCROLL: &str = "scroll X Y DX DY";
const TYPE: &str = "type \"text\"";
const KEY: &str = "key [ctrl+][shift+][alt+][win+]KEY";
const OPEN: &str = "open NAME or ADDRESS";
const WAIT: &str = "wait MS";
const ASK: &str = "ask \"question\"";
const DONE: &str = "done \"summary\"";
#[cfg(feature = "chrome-companion")]
const CHROME: &str = "chrome JSON";

/// Every command as it is written, in the order a model is told about them.
#[cfg(not(feature = "chrome-companion"))]
pub const USAGES: [&str; 11] = [MOVE, CLICK, DOUBLE, DRAG, SCROLL, TYPE, KEY, OPEN, WAIT, ASK, DONE];
#[cfg(feature = "chrome-companion")]
pub const USAGES: [&str; 12] = [MOVE, CLICK, DOUBLE, DRAG, SCROLL, TYPE, KEY, OPEN, WAIT, ASK, DONE, CHROME];

/// What a line written by a person is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Command(Command),
    /// A command with a part missing or wrong, such as `click 640`. It is not a goal: it is
    /// answered with how to write it, and never sent to a model.
    Mistyped(ParseError),
    /// Plain words for a model to work on, such as `click the Save button`.
    Goal,
}

impl Written {
    pub fn read(line: &str) -> Self {
        match line.parse() {
            Ok(command) => Self::Command(command),
            Err(error @ ParseError::Usage(_)) if only_numbers_follow(line) || names_one_key(line) => Self::Mistyped(error),
            Err(ParseError::Empty) => Self::Mistyped(ParseError::Empty),
            Err(_) => Self::Goal,
        }
    }
}

/// Whether everything after the first word is a number or a click option, as in a command, with
/// no plain word, as in a sentence.
fn only_numbers_follow(line: &str) -> bool {
    line.split_whitespace().skip(1).all(|word| {
        // `x9` is a count too, though more clicks than one command makes.
        let count = word.strip_prefix('x').is_some_and(|times| times.parse::<u32>().is_ok());
        let number = word.strip_prefix('#').unwrap_or(word).parse::<i64>().is_ok();
        count || number || Button::named(word).is_some()
    })
}

/// Whether the line is `key` and one more word, as in a key command, and not a sentence.
fn names_one_key(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next() == Some("key") && words.next().is_some() && words.next().is_none()
}

/// The most clicks one command makes.
const MAX_CLICKS: u8 = 3;

impl Command {
    /// The place this command points at, if it points at one. A drag points at where it starts.
    pub fn at(&self) -> Option<Place> {
        match self {
            Self::Move { at } | Self::Click { at, .. } | Self::Scroll { at, .. } | Self::Drag { from: at, .. } => Some(*at),
            Self::Type { .. } | Self::Key { .. } | Self::Open { .. } | Self::Wait { .. } | Self::Ask { .. } | Self::Done { .. } => None,
            #[cfg(feature = "chrome-companion")]
            Self::Chrome { .. } => None,
        }
    }
}

impl FromStr for Command {
    type Err = ParseError;

    fn from_str(line: &str) -> Result<Self, ParseError> {
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let words: Vec<&str> = rest.split_whitespace().collect();
        match word {
            "" => Err(ParseError::Empty),
            "move" => match place(&words, MOVE)? {
                (at, []) => Ok(Self::Move { at }),
                _ => Err(ParseError::Usage(MOVE)),
            },
            "click" => click(&words),
            "double" => match place(&words, DOUBLE)? {
                (at, []) => Ok(Self::Click {
                    at,
                    button: Button::Left,
                    count: 2,
                }),
                _ => Err(ParseError::Usage(DOUBLE)),
            },
            "drag" => {
                let (from, rest) = place(&words, DRAG)?;
                match place(rest, DRAG)? {
                    (to, []) => Ok(Self::Drag { from, to }),
                    _ => Err(ParseError::Usage(DRAG)),
                }
            }
            "scroll" => match place(&words, SCROLL)? {
                (at, [dx, dy]) => Ok(Self::Scroll {
                    at,
                    dx: dx.parse().map_err(|_| ParseError::Usage(SCROLL))?,
                    dy: dy.parse().map_err(|_| ParseError::Usage(SCROLL))?,
                }),
                _ => Err(ParseError::Usage(SCROLL)),
            },
            "type" => Ok(Self::Type { text: quoted(rest, TYPE)? }),
            "key" => match words[..] {
                [combo] => keys(combo),
                _ => Err(ParseError::Usage(KEY)),
            },
            // Speech written down starts with a capital: `Open Word.`
            "open" | "Open" => match tidy(rest) {
                "" => Err(ParseError::Usage(OPEN)),
                name => Ok(Self::Open { name: name.to_owned() }),
            },
            "wait" => match words[..] {
                [ms] => Ok(Self::Wait {
                    ms: ms.parse().map_err(|_| ParseError::Usage(WAIT))?,
                }),
                _ => Err(ParseError::Usage(WAIT)),
            },
            "ask" => Ok(Self::Ask {
                question: quoted(rest, ASK)?,
            }),
            "done" => Ok(Self::Done {
                summary: quoted(rest, DONE)?,
            }),
            #[cfg(feature = "chrome-companion")]
            "chrome" => {
                if rest.len() > crate::browser::MAX_BROWSER_COMMAND_BYTES {
                    return Err(ParseError::Usage(CHROME));
                }
                let command: crate::browser::BrowserCommand = serde_json::from_str(rest).map_err(|_| ParseError::Usage(CHROME))?;
                command.validate().map_err(|_| ParseError::Usage(CHROME))?;
                Ok(Self::Chrome { command })
            }
            other => Err(ParseError::Unknown(other.to_owned())),
        }
    }
}

fn click(words: &[&str]) -> Result<Command, ParseError> {
    let (at, options) = place(words, CLICK)?;
    let mut button = None;
    let mut count = None;
    for option in options {
        if let Some(named) = Button::named(option).filter(|_| button.is_none()) {
            button = Some(named);
        } else if let Some(times) = times(option).filter(|_| count.is_none()) {
            count = Some(times);
        } else {
            return Err(ParseError::Usage(CLICK));
        }
    }
    Ok(Command::Click {
        at,
        button: button.unwrap_or_default(),
        count: count.unwrap_or(1),
    })
}

/// `ctrl+shift+t` is three keys. Every key before the last must be one that is held.
fn keys(combo: &str) -> Result<Command, ParseError> {
    let keys: Vec<Key> = combo
        .split('+')
        .map(Key::named)
        .collect::<Option<_>>()
        .ok_or(ParseError::Usage(KEY))?;
    match keys.split_last() {
        Some((_, held)) if held.iter().all(|key| key.is_modifier()) => Ok(Command::Key { keys }),
        _ => Err(ParseError::Usage(KEY)),
    }
}

/// `x2` is two clicks.
fn times(word: &str) -> Option<u8> {
    let count: u8 = word.strip_prefix('x')?.parse().ok()?;
    (1..=MAX_CLICKS).contains(&count).then_some(count)
}

/// The place that words start with, `X Y` or `#N`, and the words after it.
fn place<'a, 'b>(words: &'a [&'b str], usage: &'static str) -> Result<(Place, &'a [&'b str]), ParseError> {
    let pixel = |word: &str| word.parse::<u32>().ok().and_then(|value| i32::try_from(value).ok());
    let read = match words {
        [first, rest @ ..] if first.starts_with('#') => first[1..].parse().ok().map(|control| (Place::Control { control }, rest)),
        [x, y, rest @ ..] => pixel(x).zip(pixel(y)).map(|(x, y)| (Point::new(x, y).into(), rest)),
        _ => None,
    };
    read.ok_or(ParseError::Usage(usage))
}

/// The text between one pair of double quotes, with `\"`, `\\`, `\n` and `\t` read as written.
fn quoted(rest: &str, usage: &'static str) -> Result<String, ParseError> {
    let mut chars = rest.strip_prefix('"').ok_or(ParseError::Usage(usage))?.chars();
    let mut text = String::new();
    loop {
        match chars.next() {
            // The closing quote, which must end the line.
            Some('"') if chars.as_str().is_empty() => return Ok(text),
            Some('\\') => text.push(match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some(escaped @ ('"' | '\\')) => escaped,
                _ => return Err(ParseError::Usage(usage)),
            }),
            Some('"') | None => return Err(ParseError::Usage(usage)),
            Some(other) => text.push(other),
        }
    }
}

fn quote(text: &str) -> String {
    let mut quoted = String::from('"');
    for ch in text.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// The command as one line that parses back to itself.
impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move { at } => write!(f, "move {at}"),
            Self::Click { at, button, count } => {
                write!(f, "click {at}")?;
                if *button != Button::Left {
                    write!(f, " {}", button.name())?;
                }
                if *count != 1 {
                    write!(f, " x{count}")?;
                }
                Ok(())
            }
            Self::Drag { from, to } => write!(f, "drag {from} {to}"),
            Self::Scroll { at, dx, dy } => write!(f, "scroll {at} {dx} {dy}"),
            Self::Type { text } => write!(f, "type {}", quote(text)),
            Self::Key { keys } => {
                let names: Vec<String> = keys.iter().map(Key::to_string).collect();
                write!(f, "key {}", names.join("+"))
            }
            Self::Open { name } => write!(f, "open {name}"),
            Self::Wait { ms } => write!(f, "wait {ms}"),
            Self::Ask { question } => write!(f, "ask {}", quote(question)),
            Self::Done { summary } => write!(f, "done {}", quote(summary)),
            #[cfg(feature = "chrome-companion")]
            Self::Chrome { command } => write!(f, "chrome {command}"),
        }
    }
}
