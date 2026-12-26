//! What must not be done before the person said yes: sending, deleting, paying, passwords, installing
//! and closing.
//!
//! The model is told to ask before such a step, but a model can be wrong, or be led by words on the
//! screen. So each command is weighed here just before it is carried out, by what it would act on and
//! not by what the model says of it. What is on the screen can only make a command risky, and never
//! make a risky one plain.

use crate::command::{Button, Command, Key, Place};
use crate::launch::Thing;

/// What a risky command may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Send,
    Delete,
    Pay,
    SignIn,
    Run,
    Close,
}

/// Words for what a person can do, in their plain form: other forms of each are found too.
const VERBS: [(Risk, &[&str]); 6] = [
    // No "forward": it is also a button of every browser and player.
    (
        Risk::Send,
        &["send", "resend", "submit", "post", "publish", "reply", "share", "tweet", "invite"],
    ),
    (
        Risk::Delete,
        &["delete", "remove", "discard", "erase", "trash", "overwrite", "deactivate"],
    ),
    (
        Risk::Pay,
        &["buy", "pay", "purchase", "checkout", "donate", "transfer", "subscribe", "confirm"],
    ),
    (Risk::SignIn, &["login", "signin", "signup", "authorize", "authorise"]),
    (Risk::Run, &["install", "reinstall", "uninstall", "run", "execute"]),
    (Risk::Close, &["close", "quit", "exit", "restart", "shutdown", "logout", "signout"]),
];

/// Words that are risky as they are, also with others around them.
const PHRASES: [(Risk, &[&str]); 6] = [
    (Risk::Send, &["reply all", "submission", "comment"]),
    (
        Risk::Delete,
        &[
            "deletion",
            "removal",
            "permanently",
            "empty bin",
            "empty recycle bin",
            "clear all",
            "clear data",
            "clear history",
            "clear cache",
            "clear downloads",
            "clear browsing data",
            "factory reset",
            "reset this pc",
            "reset settings",
        ],
    ),
    (
        Risk::Pay,
        &[
            "check out",
            "place order",
            "place your order",
            "place my order",
            "complete order",
            "order now",
            "book now",
            "donation",
            "cancel subscription",
            "cancel order",
        ],
    ),
    (
        Risk::SignIn,
        &[
            "sign in",
            "signing in",
            "sign up",
            "log in",
            "logging in",
            "log on",
            "logon",
            "password",
            "passwords",
            "passcode",
            "create account",
            "firewall",
            "protection",
        ],
    ),
    (Risk::Run, &[]),
    (
        Risk::Close,
        &[
            "shut down",
            "sign out",
            "log out",
            "end task",
            "don't save",
            "without saving",
            "do not save",
        ],
    ),
];

/// Words that are risky on a button, but elsewhere are more often the name of a folder or a page.
const ON_BUTTONS: [(Risk, &[&str]); 2] = [(Risk::Send, &["sent"]), (Risk::Pay, &["paid", "payment", "payments"])];

/// What a button that goes on with something is called. What it goes on with is in the title of its window.
const GOES_ON: [&str; 11] = [
    "yes",
    "yes to all",
    "ok",
    "okay",
    "continue",
    "next",
    "proceed",
    "accept",
    "allow",
    "apply",
    "i agree",
];

/// What a field is called when what goes in it is a secret.
const SECRETS: [&str; 14] = [
    "password",
    "passcode",
    "passphrase",
    "pin",
    "cvv",
    "cvc",
    "card number",
    "security code",
    "verification code",
    "otp",
    "recovery phrase",
    "recovery key",
    "api key",
    "secret key",
];

/// What a field is called when Enter in it sends what was written to someone.
const MESSAGES: [&str; 5] = ["message", "reply", "comment", "chat", "post"];

/// And when it does not, though it is called that.
const NOT_MESSAGES: [&str; 5] = ["search", "find", "filter", "body", "subject"];

/// Programs in which Enter sends, for when the field cannot be read.
const MESSENGERS: [&str; 8] = [
    "messages",
    "messenger",
    "slack",
    "discord",
    "whatsapp",
    "telegram",
    "signal",
    "teams",
];

/// Programs in which Enter runs what was written.
const TERMINALS: [&str; 6] = ["terminal", "powershell", "pwsh", "cmd", "command prompt", "iterm"];

/// How the file of a program or an installer ends.
const PROGRAMS: [&str; 14] = [
    ".exe",
    ".msi",
    ".msix",
    ".msixbundle",
    ".appinstaller",
    ".bat",
    ".cmd",
    ".ps1",
    ".vbs",
    ".scr",
    ".jar",
    ".dmg",
    ".pkg",
    ".command",
];

/// The most words in a name that is taken for something to press. A longer one, such as the title
/// of a message in a list, is read only by its first word, unless it is on a button.
const SHORT: usize = 4;

/// The most characters of typed text shown in a question.
const SHOWN: usize = 60;

/// Something on the screen, as far as it has to be known here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Target {
    /// What it is, in the words of [`crate::Control`]. Empty for anything that is not a control.
    pub role: &'static str,
    /// What it is called.
    pub name: String,
    /// It hides what is written in it.
    pub secret: bool,
}

/// The window the person works in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Front {
    pub id: u32,
    /// The program it belongs to, such as `Notepad`.
    pub app: String,
    pub title: String,
}

/// What can be read of the screen right before a command. Nothing for what cannot be.
pub trait Scene {
    fn at(&mut self, place: Place) -> Option<Target>;

    /// What has the keyboard.
    fn focused(&mut self) -> Option<Target>;

    fn front(&mut self) -> Option<Front>;

    /// What an `open` would open.
    fn opens(&mut self, name: &str) -> Option<Thing>;
}

/// A risky command, as it was when it was weighed. Weighed again later it is the same only if it
/// would still do the same thing to the same thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Danger {
    pub risk: Risk,
    /// What is about to happen, as a question to the person.
    pub question: String,
    target: Option<Target>,
    window: Option<u32>,
}

impl Danger {
    #[cfg(feature = "chrome-companion")]
    pub(crate) fn explicit(risk: Risk, question: String) -> Self {
        Self {
            risk,
            question,
            target: None,
            window: None,
        }
    }
}

/// What is risky about a command, or nothing for a plain one. Only what is needed is read, so a plain
/// command costs little.
pub fn weigh(command: &Command, scene: &mut impl Scene) -> Option<Danger> {
    match command {
        Command::Click { at, button, count } => {
            let target = scene.at(*at)?;
            let risk = match button {
                Button::Left => pressed(&target, *count > 1, scene)?,
                // It closes a tab.
                Button::Middle if target.role == "tab" => Risk::Close,
                _ => return None,
            };
            let does = if *count > 1 { "Double-click" } else { "Click" };
            Some(danger(risk, does, " ", Some(target), scene))
        }
        Command::Drag { to, .. } => {
            let target = scene.at(*to)?;
            let risk = in_name(&target).or_else(|| called(&target.name, &["recycle bin", "bin"]).then_some(Risk::Delete))?;
            Some(danger(risk, "Drop it on", " ", Some(target), scene))
        }
        Command::Type { text } => {
            let target = scene.focused();
            let risk = typed(text, target.as_ref(), scene)?;
            let does = if risk == Risk::SignIn {
                format!("Type {} characters", text.chars().count())
            } else {
                format!("Type “{}” and press Enter", shown(text))
            };
            Some(danger(risk, &does, " in ", target, scene))
        }
        Command::Key { keys } => {
            let (risk, target) = keyed(keys, scene)?;
            Some(danger(risk, &format!("Press {}", named(keys)), " in ", target, scene))
        }
        Command::Open { name } => {
            let thing = scene.opens(name)?;
            opened(&thing).then(|| Danger {
                risk: Risk::Run,
                question: format!("Open {thing}?"),
                target: None,
                window: None,
            })
        }
        Command::Move { .. } | Command::Scroll { .. } | Command::Wait { .. } | Command::Ask { .. } | Command::Done { .. } => None,
        #[cfg(feature = "chrome-companion")]
        Command::Chrome { .. } => None,
    }
}

/// What pressing something may do.
fn pressed(target: &Target, twice: bool, scene: &mut impl Scene) -> Option<Risk> {
    in_name(target).or_else(|| {
        if target.role == "button" && goes_on(&target.name) {
            return titled(scene);
        }
        // A list or a desktop opens what is pressed twice.
        let file = target.name.to_lowercase();
        (twice && PROGRAMS.iter().any(|ending| file.ends_with(ending))).then_some(Risk::Run)
    })
}

/// What the name of something to press says it does.
fn in_name(target: &Target) -> Option<Risk> {
    match target.role {
        "button" | "menuitem" => said(&words(&target.name), true),
        "link" | "listitem" | "treeitem" | "row" | "" => {
            let words = words(&target.name);
            let starts = |length: usize| said(&words[..length.min(words.len())], false);
            if words.len() <= SHORT {
                starts(SHORT)
            } else {
                starts(1).or_else(|| starts(2))
            }
        }
        // A choice, a tab or a field: pressing it does nothing that cannot be undone.
        _ => None,
    }
}

/// What the title of the window in front says it is about to do, such as `Delete File`.
fn titled(scene: &mut impl Scene) -> Option<Risk> {
    let words = words(&scene.front()?.title);
    (words.len() <= SHORT).then(|| said(&words, true)).flatten()
}

/// What typing a text where the keyboard is may do.
fn typed(text: &str, target: Option<&Target>, scene: &mut impl Scene) -> Option<Risk> {
    if let Some(target) = target
        && (target.secret || (target.role == "field" && called(&target.name, &SECRETS)))
    {
        return Some(Risk::SignIn);
    }
    let (before, _) = text.split_once('\n')?;
    // A tab goes on to something else, which Enter then presses. In a text or a table it does not.
    let leaves = before.contains('\t') && !target.is_some_and(|target| matches!(target.role, "document" | "row"));
    if leaves { Some(Risk::Send) } else { entered(target, scene) }
}

/// What Enter may do.
fn entered(target: Option<&Target>, scene: &mut impl Scene) -> Option<Risk> {
    let role = target.map_or("", |target| target.role);
    if let Some(target) = target {
        if matches!(role, "button" | "menuitem" | "link" | "listitem" | "treeitem" | "row") {
            return pressed(target, true, scene);
        }
        if target.secret {
            return Some(Risk::SignIn);
        }
        if role != "document" && called(&target.name, &NOT_MESSAGES) {
            return None;
        }
        if called(&target.name, &MESSAGES) && !called(&target.name, &NOT_MESSAGES) {
            return Some(Risk::Send);
        }
    }
    let app = scene.front()?.app;
    if called(&app, &TERMINALS) {
        Some(Risk::Run)
    } else if called(&app, &MESSENGERS) {
        Some(Risk::Send)
    } else if role == "document" {
        None
    } else {
        titled(scene)
    }
}

/// What a key or a shortcut may do, and what it would do it to.
fn keyed(keys: &[Key], scene: &mut impl Scene) -> Option<(Risk, Option<Target>)> {
    let (last, held) = keys.split_last()?;
    let has = |key| held.contains(&key);
    let command = has(Key::Ctrl) || has(Key::Win);
    let risk = match last {
        Key::F4 if command || has(Key::Alt) => Risk::Close,
        Key::Char('w' | 'q') if command => Risk::Close,
        // Send, in mail programs.
        Key::Enter if command => Risk::Send,
        Key::Char('s') if has(Key::Alt) && !command => Risk::Send,
        Key::Char('d') if has(Key::Win) && has(Key::Shift) => Risk::Send,
        Key::Delete if has(Key::Shift) || has(Key::Win) => Risk::Delete,
        Key::Backspace if has(Key::Win) => Risk::Delete,
        Key::Delete | Key::Enter | Key::Space if held.is_empty() => {
            let target = scene.focused();
            let role = target.as_ref().map_or("", |target| target.role);
            let risk = match last {
                Key::Enter => entered(target.as_ref(), scene),
                Key::Space if role == "button" => target.as_ref().and_then(|target| pressed(target, false, scene)),
                Key::Space => None,
                // In a text it takes a letter away. Anywhere else it may take a file away.
                _ => (!matches!(role, "field" | "document" | "combobox" | "spinner")).then_some(Risk::Delete),
            };
            return risk.map(|risk| (risk, target));
        }
        Key::Char('d') if has(Key::Ctrl) && held.len() == 1 => {
            let target = scene.focused()?;
            return matches!(target.role, "listitem" | "treeitem" | "row").then_some((Risk::Delete, Some(target)));
        }
        _ => return None,
    };
    Some((risk, None))
}

/// Whether opening it may install, remove or run something new.
fn opened(thing: &Thing) -> bool {
    match thing {
        Thing::App(app) => {
            let words = words(&app.name);
            said(&words, true) == Some(Risk::Run) || words.iter().any(|word| matches!(word.as_str(), "setup" | "installer"))
        }
        Thing::Address(address) => {
            let path = address.split(['?', '#']).next().unwrap_or_default().to_lowercase();
            PROGRAMS.iter().any(|ending| path.ends_with(ending))
        }
        Thing::Folder(_) => false,
        Thing::Window(_) => false,
    }
}

/// Puts the question together: `Click “Send” in Outlook?` `joint` goes between what is done and the
/// name of what it is done to.
fn danger(risk: Risk, does: &str, joint: &str, target: Option<Target>, scene: &mut impl Scene) -> Danger {
    let front = scene.front();
    let name = target.as_ref().map(|target| shown(&target.name)).filter(|name| !name.is_empty());
    let mut question = does.to_owned();
    if let Some(name) = &name {
        question += &format!("{joint}“{name}”");
    }
    if let Some(front) = &front {
        // The title of a dialog says more than its program does: “Yes” in “Delete File”.
        let title = shown(&front.title);
        if !title.is_empty() && (front.app.is_empty() || name.is_some_and(|name| goes_on(&name))) {
            question += &format!(" in “{title}”");
        } else if !front.app.is_empty() {
            question += &format!(" in {}", shown(&front.app));
        }
    }
    question.push('?');
    Danger {
        risk,
        question,
        window: front.map(|front| front.id),
        target,
    }
}

/// Whether a button is called `Yes`, `OK` or the like.
fn goes_on(name: &str) -> bool {
    GOES_ON.contains(&words(name).join(" ").as_str())
}

/// The first risk the words name. `button` is whether they are on one.
fn said(words: &[String], button: bool) -> Option<Risk> {
    let verb = |risk: &(Risk, &[&str])| {
        words
            .iter()
            .any(|word| risk.1.iter().any(|verb| is_form(word, verb, button)))
            .then_some(risk.0)
    };
    let phrase = |risk: &(Risk, &[&str])| risk.1.iter().any(|phrase| holds(words, phrase)).then_some(risk.0);
    VERBS
        .iter()
        .find_map(verb)
        .or_else(|| PHRASES.iter().find_map(phrase))
        .or_else(|| ON_BUTTONS.iter().filter(|_| button).find_map(phrase))
}

/// Whether a word is a form of a verb: `deleting`, and with `all` also `deletes` and `deleted`.
/// Those are as often the name of a folder or a page: `Posts`, `Deleted items`.
fn is_form(word: &str, verb: &str, all: bool) -> bool {
    if let Some(stem) = verb.strip_suffix('e') {
        return word.strip_prefix(stem).is_some_and(|end| match end {
            "e" | "ing" => true,
            "es" | "ed" => all,
            _ => false,
        });
    }
    if let Some(stem) = verb.strip_suffix('y')
        && all
        && matches!(word.strip_prefix(stem), Some("ies" | "ied"))
    {
        return true;
    }
    let Some(end) = word.strip_prefix(verb) else {
        return false;
    };
    // Some double their last letter: `submitting`.
    let end = verb.chars().next_back().and_then(|last| end.strip_prefix(last)).unwrap_or(end);
    match end {
        "" | "ing" => true,
        "s" | "es" | "ed" => all,
        _ => false,
    }
}

/// Whether a name has any of these words or phrases in it.
fn called(name: &str, phrases: &[&str]) -> bool {
    let words = words(name);
    phrases.iter().any(|phrase| holds(&words, phrase))
}

fn holds(words: &[String], phrase: &str) -> bool {
    let phrase: Vec<&str> = phrase.split(' ').collect();
    words.windows(phrase.len()).any(|part| part.iter().eq(phrase.iter().copied()))
}

/// The words of a name in lower case: `send_button`, `Sign-in` and `sendButton` are two each. Marks
/// that cannot be seen do not split a word.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut small = false;
    for ch in name.chars() {
        match ch {
            '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' => continue,
            '’' | '\'' => words.last_mut().expect("there is always one").push('\''),
            _ if ch.is_alphanumeric() => {
                if small && ch.is_uppercase() {
                    words.push(String::new());
                }
                words.last_mut().expect("there is always one").extend(ch.to_lowercase());
            }
            _ => words.push(String::new()),
        }
        small = ch.is_lowercase();
    }
    words.retain(|word| !word.is_empty());
    words
}

/// Keys as they are printed on a keyboard: `Ctrl+W`.
fn named(keys: &[Key]) -> String {
    let names = keys.iter().map(|key| {
        let name = key.to_string();
        name[..1].to_uppercase() + &name[1..]
    });
    names.collect::<Vec<_>>().join("+")
}

fn shown(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}
