//! What `open Word` means: an installed app, a folder, or an address for the browser.
//!
//! The text may come from a model that has read whatever is on the screen, so it only ever picks:
//! an app out of the list the computer gives, a folder out of [`Folder`], or an address of a kind
//! that is safe to hand to a browser. It is never run, and never part of something that is.

use std::fmt;

use thiserror::Error;

/// An app that is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// What the app is called, or for a `file` what its program file is, without the ending.
    pub name: String,
    /// How the computer finds it. Only the [`Launcher`] that gave it knows what it says.
    pub id: String,
    /// Known only by its program file, such as `msedge`. Most people never saw that name, so it
    /// has to be given exactly.
    pub file: bool,
}

/// A folder every person has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Desktop,
    Documents,
    Downloads,
    Home,
    Music,
    Pictures,
    Videos,
}

/// Something that can be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Thing {
    App(App),
    Folder(Folder),
    /// A window that was already open on this computer, selected by its visible title.
    Window(Window),
    /// An `http`, `https` or `mailto` address.
    Address(String),
}

impl fmt::Display for Thing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(app) => write!(f, "the app \"{}\"", app.name),
            Self::Folder(folder) => write!(f, "the {folder:?} folder"),
            Self::Window(window) => write!(f, "the window \"{}\"", window.title),
            Self::Address(address) => f.write_str(address),
        }
    }
}

/// A window, as far as it takes to tell that another one has come to the front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: u32,
    /// A browser that was already in front shows a new page by its title.
    pub title: String,
}

/// Starts apps and opens folders and addresses. The real one is in `opendive-platform`.
pub trait Launcher {
    /// Every app that can be started, best known first: of two with one name the first is meant.
    fn apps(&mut self) -> Vec<App>;

    /// Opens it, without waiting for its window. Says why when it could not.
    fn open(&mut self, thing: &Thing) -> Result<(), String>;

    /// The window in front now.
    fn front(&mut self) -> Option<Window>;

    /// Open windows that may be named by the person. A launcher may omit this where the system
    /// cannot provide a safe inventory.
    fn windows(&mut self) -> Vec<Window> {
        Vec::new()
    }

    /// Brings a previously listed window forward. Implementations must reject stale window IDs.
    fn focus(&mut self, _: &Window) -> Result<(), String> {
        Err("focusing an existing window is unavailable on this computer".to_owned())
    }
}

/// Opens nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLauncher;

impl Launcher for NoLauncher {
    fn apps(&mut self) -> Vec<App> {
        Vec::new()
    }

    fn open(&mut self, _: &Thing) -> Result<(), String> {
        Err("nothing can be opened here".to_owned())
    }

    fn front(&mut self) -> Option<Window> {
        None
    }
}

/// Why nothing was opened. A model is told, and chooses what to do instead.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OpenError {
    #[error("no app called \"{0}\" is installed, and it is not an address.")]
    NotFound(String),
    #[error("\"{name}\" could be any of these apps: {}. Use the whole name of the one you mean.", .apps.join(", "))]
    Several { name: String, apps: Vec<String> },
    #[error("\"{name}\" could be any of these open windows: {}. Say more of the window title.", .windows.join(", "))]
    SeveralWindows { name: String, windows: Vec<String> },
    #[error("open takes only web and mail addresses: http, https and mailto.")]
    Scheme,
    #[error("open takes the name of an app or a folder, or a web address, and no file, path or quotes.")]
    NotAName,
    #[error("{thing} could not be opened: {why}")]
    Failed { thing: String, why: String },
}

/// Names of makers that come before the names of their apps.
const MAKERS: [&str; 6] = ["microsoft", "windows", "google", "adobe", "mozilla", "apple"];

/// The longest address that is opened. Windows takes little more.
const LONGEST: usize = 2000;

/// The most names a model is given to choose from.
const MOST_NAMES: usize = 6;

/// Text as it was meant: without the quotes around it, or the full stop that speech written down
/// ends with.
pub fn tidy(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let mut tidied = text.trim_end_matches(['.', ',', ';', ':', '!', '?', '…']).trim_end();
        for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`'), ('“', '”'), ('‘', '’')] {
            if let Some(inside) = tidied.strip_prefix(open).and_then(|rest| rest.strip_suffix(close)) {
                tidied = inside.trim();
            }
        }
        if tidied == text {
            return text;
        }
        text = tidied;
    }
}

/// What the text names. `apps` is asked only when that depends on what is installed.
pub fn find(text: &str, apps: impl FnOnce() -> Vec<App>) -> Result<Thing, OpenError> {
    find_with(text, apps, Vec::new)
}

/// Finds an existing window by its visible title before looking for an installed app. This lets
/// short requests such as `open my notes` focus an already-open note without launching a duplicate.
pub fn find_with(text: &str, apps: impl FnOnce() -> Vec<App>, windows: impl FnOnce() -> Vec<Window>) -> Result<Thing, OpenError> {
    let text = tidy(text);
    if text.len() > LONGEST || text.chars().any(|ch| ch.is_control() || matches!(ch, '\\' | '"')) || text.starts_with(['/', '.', '~', '-'])
    {
        return Err(OpenError::NotAName);
    }
    if let Some(address) = with_scheme(text)? {
        return Ok(Thing::Address(address));
    }
    if let Some(folder) = folder(text) {
        return Ok(Thing::Folder(folder));
    }
    if let Some(window) = window(text, windows())? {
        return Ok(Thing::Window(window));
    }
    if let Some(app) = app(text, apps())? {
        return Ok(Thing::App(app));
    }
    // After the apps, because some are called like an address: Paint.NET.
    without_scheme(text)?
        .map(Thing::Address)
        .ok_or_else(|| OpenError::NotFound(text.to_owned()))
}

/// A unique visible window whose title contains the requested words in order. A weak single word
/// can still be ambiguous; it is never resolved by whichever window happened to be enumerated first.
fn window(text: &str, windows: Vec<Window>) -> Result<Option<Window>, OpenError> {
    let said = words(without_article(text));
    if said.is_empty() {
        return Ok(None);
    }
    let mut fitting: Vec<(usize, Window)> = windows
        .into_iter()
        .filter_map(|window| {
            let title = words(&window.title);
            if title == said {
                Some((0, window))
            } else if title.starts_with(&said) {
                Some((1, window))
            } else if title.windows(said.len()).any(|part| part == said) {
                Some((2, window))
            } else {
                None
            }
        })
        .collect();
    let Some(best) = fitting.iter().map(|(fit, _)| *fit).min() else {
        return Ok(None);
    };
    fitting.retain(|(fit, _)| *fit == best);
    if fitting.len() == 1 {
        return Ok(fitting.pop().map(|(_, window)| window));
    }
    Err(OpenError::SeveralWindows {
        name: text.to_owned(),
        windows: fitting.into_iter().map(|(_, window)| window.title).take(MOST_NAMES).collect(),
    })
}

/// An address that says what kind it is, such as `https://example.com`. Any kind that is not for a
/// browser or a mail program is refused: `file:` and `shell:` start programs.
fn with_scheme(text: &str) -> Result<Option<String>, OpenError> {
    let first = text.split_whitespace().next().unwrap_or_default();
    let Some((scheme, rest)) = first.split_once(':') else {
        return Ok(None);
    };
    let is_scheme = scheme.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'));
    // `Notepad: the editor` is words, and `localhost:3000` is a place with a port.
    if !is_scheme || rest.is_empty() || rest.starts_with(|ch: char| ch.is_ascii_digit()) {
        return Ok(None);
    }
    let whole = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest
            .strip_prefix("//")
            .is_some_and(|place| place.starts_with(|ch: char| ch.is_alphanumeric() || ch == '[')),
        "mailto" => rest.contains('@'),
        _ => return Err(OpenError::Scheme),
    };
    if first != text {
        // A sentence that starts with an address.
        return Err(OpenError::NotFound(text.to_owned()));
    }
    if whole && text.chars().all(in_address) {
        Ok(Some(text.to_owned()))
    } else {
        Err(OpenError::NotAName)
    }
}

/// An address as people write it: `example.com/page`, `localhost:3000` or `someone@example.com`.
fn without_scheme(text: &str) -> Result<Option<String>, OpenError> {
    if !text.chars().all(in_address) {
        return Ok(None);
    }
    if !text.contains(['/', '@']) && is_file(text) {
        return Err(OpenError::NotAName);
    }
    if let Some((name, host)) = text.split_once('@') {
        let name_is_plain = !name.is_empty() && name.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | '+'));
        return Ok((name_is_plain && is_domain(host)).then(|| format!("mailto:{text}")));
    }
    let place = text.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = place.split_once(':').unwrap_or((place, "80"));
    if port.parse::<u16>().is_err() {
        return Ok(None);
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(Some(format!("http://{text}")));
    }
    if !is_domain(host) {
        return Ok(None);
    }
    Ok(Some(format!("https://{text}")))
}

/// Whether an address may have this in it. Spaces and quotes could end it early for the program
/// that is handed it, and what follows would be read as something else.
fn in_address(ch: char) -> bool {
    ch.is_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(ch)
}

fn is_domain(host: &str) -> bool {
    let is_label = |label: &str| !label.is_empty() && label.chars().all(|ch| ch.is_alphanumeric() || ch == '-');
    host.rsplit_once('.').is_some_and(|(names, ending)| {
        ending.chars().count() >= 2
            && (ending.chars().all(char::is_alphabetic) || ending.starts_with("xn--"))
            && names.split('.').all(is_label)
    })
}

/// Whether what looks like a domain is far more likely a file. Some of these are domains too: one
/// of those can still be opened with `https://` before it.
fn is_file(name: &str) -> bool {
    const ENDINGS: [&str; 33] = [
        "exe", "bat", "cmd", "msi", "msix", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "hta", "scr", "pif", "lnk", "url", "reg",
        "cpl", "msc", "jar", "dll", "sh", "command", "scpt", "py", "app", "dmg", "pkg", "zip", "txt", "pdf", "docx",
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, ending)| ENDINGS.contains(&ending.to_ascii_lowercase().as_str()))
}

fn folder(text: &str) -> Option<Folder> {
    let text = without_article(text).to_lowercase();
    let (name, said) = match text.strip_suffix(" folder") {
        Some(name) => (name, true),
        None => (text.as_str(), false),
    };
    Some(match name {
        "desktop" => Folder::Desktop,
        "documents" => Folder::Documents,
        "downloads" => Folder::Downloads,
        "pictures" => Folder::Pictures,
        "videos" => Folder::Videos,
        // Alone these are more likely an app: macOS has one called Music.
        "home" if said => Folder::Home,
        "music" if said => Folder::Music,
        "movies" if said => Folder::Videos,
        _ => return None,
    })
}

/// `the settings` is `settings`.
fn without_article(text: &str) -> &str {
    text.split_once(' ')
        .filter(|(first, _)| ["the", "my"].contains(&first.to_lowercase().as_str()))
        .map_or(text, |(_, rest)| rest.trim_start())
}

/// How well an app's name fits what was said, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// The same, but for case and spaces: `note pad`.
    Same,
    /// The same without who makes it: `edge` for Microsoft Edge.
    NoMaker,
    /// The same without the version too: `photoshop` for Adobe Photoshop 2026.
    NoVersion,
    /// Another name people use: `cmd`.
    OtherName,
    /// The name of the program file.
    File,
    /// The name goes on after what was said: `docker` for Docker Desktop.
    Start,
    /// The words are somewhere in the name. Too little to start an app for, but worth telling.
    Within,
}

/// The one installed app the text names, or none.
fn app(text: &str, apps: Vec<App>) -> Result<Option<App>, OpenError> {
    let said = words(without_article(text));
    // `the settings app` is Settings, and `whats app` is WhatsApp.
    let without_app = said.strip_suffix(&["app".to_owned()]).unwrap_or(&said);
    if without_app.is_empty() {
        return Ok(None);
    }
    let fit = |app: &App| [fit(&said, app), fit(without_app, app)].into_iter().flatten().min();
    let mut fitting: Vec<(Fit, App)> = apps.into_iter().filter_map(|app| Some((fit(&app)?, app))).collect();
    let Some(best) = fitting.iter().map(|(fit, _)| *fit).min() else {
        return Ok(None);
    };
    fitting.retain(|(fit, _)| *fit == best);
    let mut found: Vec<App> = Vec::new();
    for (_, app) in fitting {
        if !found.iter().any(|known| words(&known.name) == words(&app.name)) {
            found.push(app);
        }
    }
    if best != Fit::Within && found.len() == 1 {
        return Ok(found.pop());
    }
    Err(OpenError::Several {
        name: text.to_owned(),
        apps: found.into_iter().map(|app| app.name).take(MOST_NAMES).collect(),
    })
}

fn fit(said: &[String], app: &App) -> Option<Fit> {
    let name = words(&app.name);
    let same = |one: &[String], other: &[String]| !one.is_empty() && one.concat() == other.concat();
    if app.file {
        return same(said, &name).then_some(Fit::File);
    }
    // `open` starts what is there. It is not how something is taken away.
    if name.iter().any(|word| word.starts_with("uninstall")) {
        return None;
    }
    let short = without_first(&name, &MAKERS);
    // Windows calls its own apps Terminal or Word where people say who makes them. Only its own:
    // Google Photos is not the app called Photos.
    let bare = without_first(said, &["microsoft", "windows"]);
    if same(said, &name) {
        Some(Fit::Same)
    } else if same(said, short) || same(bare, &name) {
        Some(Fit::NoMaker)
    } else if same(said, without_version(short)) || same(said, without_version(&name)) || same(bare, without_version(&name)) {
        Some(Fit::NoVersion)
    } else if other_name(&said.concat()).is_some_and(|other| same(&words(other), &name)) {
        Some(Fit::OtherName)
    } else if short.starts_with(said) || (name.starts_with(said) && !without_first(said, &MAKERS).is_empty()) {
        Some(Fit::Start)
    } else {
        said.iter().all(|word| name.contains(word)).then_some(Fit::Within)
    }
}

/// The words of a name, in lower case. `+` and `#` are kept: Notepad++ is not Notepad.
fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '+' | '#'))
        .filter(|word| !word.is_empty())
        .map(|word| if word == "ms" { "microsoft" } else { word }.to_owned())
        .collect()
}

/// The words after those at the start that are in `makers`.
fn without_first<'a>(words: &'a [String], makers: &[&str]) -> &'a [String] {
    let first = words.iter().take_while(|word| makers.contains(&word.as_str())).count();
    &words[first..]
}

/// `Python 3.14 (64-bit)` is `python`.
fn without_version(words: &[String]) -> &[String] {
    let is_version = |word: &String| word.chars().all(|ch| ch.is_ascii_digit()) || word == "bit" || word == "x64";
    let kept = words.iter().rposition(|word| !is_version(word)).map_or(0, |last| last + 1);
    &words[..kept]
}

/// What people call some apps whose name is another.
fn other_name(said: &str) -> Option<&'static str> {
    match said {
        "code" | "vscode" => Some("Visual Studio Code"),
        "explorer" | "windowsexplorer" | "files" => Some("File Explorer"),
        "cmd" => Some("Command Prompt"),
        "calc" => Some("Calculator"),
        _ => None,
    }
}
