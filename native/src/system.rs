//! The real computer behind the panel: this screen, mouse, keyboard and microphone, the files the
//! app keeps, and the model a goal is sent to. Each request is a few lines around a [`Session`] or
//! an [`Agent`]: the work, and its tests, are in `opendive-core`.
//!
//! What takes a while is done on a thread of its own, and what it has to say comes back as a
//! [`Signal`], which the windows take in turn. Nothing here draws or waits for a window.

use std::cell::Cell;
use std::fs;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use opendive_core::log as words;
use opendive_core::roundtable::RoundtableSession;
use opendive_core::{
    Agent, CameraFrame, Command, Consent, DesktopError, Display, Ending, Error, Event, Executor, FRAME_WIDTH, Frame, Mode, Model,
    ModelError, Phrases, Said, Screen, Session, Sound, Step, Stop, TextModel, Written,
};
use opendive_model::{
    ChatModel, CodexModel, Config, LocalWhisper, OllamaModel, Provider, RealtimeModel, Settings, SpeechModel, Spent, codex, ollama, update,
};
use opendive_platform::{Listening, Speaking, SystemControls, SystemLauncher, SystemScreen as PlatformSystemScreen};
use opendive_whisper::{Whisper, download};

use crate::chrome_companion::ChromeCompanion;
use crate::desktop::{
    Change, Desktop, Message, Microphone, PointerSpeed, Progress, PushToTalk, Saved, Shot, SpeechSpeed, Summon, VoicePreferences,
};
use crate::hotkeys::{Keys, Pressed};
use crate::input::MainInput;
use crate::listen_in::ListenInSpeechQueue;
use crate::log;
use crate::roundtable::AgentRoundtable;

/// What the app is known as to the system, and the folder its settings, its key and the voice file
/// are kept under. Versions before this one used it too, so those carry over.
pub const IDENTIFIER: &str = "com.opendive.app";

const MAX_CAMERA_APPROVALS: usize = 12;
const MAX_CAMERA_APPROVALS_BYTES: u64 = 8 * 1024;

/// How finely the panel's copy of the picture is kept, from 1 to 100.
const PREVIEW_QUALITY: u8 = 72;

/// How often what the open microphone heard is looked through for something said.
const HEARD_EVERY: Duration = Duration::from_millis(100);

/// A microphone that gave nothing but zeros for this long is not heard at all: no room is that quiet.
const NO_SOUND_FOR: Duration = Duration::from_secs(5);
/// A held push-to-talk key records for at most two minutes.
const PUSH_TO_TALK_LIMIT: Duration = Duration::from_secs(120);

/// What the model is called in the panel when it is the usual one of a ChatGPT subscription,
/// which only Codex can name.
const CHATGPT: &str = "ChatGPT";

/// What the panel is told when opendive's own work broke, as a crash does. The crash is in the log.
const BROKE: &str = "Something went wrong in Opendive. Details are in the log.";

/// The same, for a goal.
const GOAL_BROKE: &str = "Something went wrong in Opendive, so the task stopped. Details are in the log.";

/// What writes down something that was said, or says why it could not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpeechPurpose {
    Transcript,
    LocalStopOnly,
}

type Writer = Box<dyn FnMut(&Sound, SpeechPurpose) -> Result<String, String> + Send>;

fn use_remote_speech(allow_remote_audio: bool, realtime_audio_selected: bool) -> bool {
    allow_remote_audio && !realtime_audio_selected
}

type Computer = Session<SystemScreen, MainInput>;

struct SystemScreen;

impl Screen for SystemScreen {
    fn displays(&self) -> Result<Vec<Display>, DesktopError> {
        PlatformSystemScreen.displays()
    }

    fn capture(&self, display: &Display) -> Result<Frame, DesktopError> {
        PlatformSystemScreen.capture(display)
    }

    fn camera_frame(&self) -> Option<CameraFrame> {
        crate::fleet::model_context_frame()
    }
}

/// Invites this node's selected model into an already user-started Listen In room. The worker gets
/// only the topic and public transcript, plus a latest camera still when this room has that consent.
pub(crate) fn start_configured_model_participant(
    roundtable: Arc<AgentRoundtable>,
    settings_path: &Path,
    node_name: Option<String>,
    session: RoundtableSession,
    counter: Counter,
    signals: Option<Signals>,
) -> Result<bool, String> {
    let settings = Settings::read(settings_path).ok_or_else(|| "This desktop has no saved model setup.".to_owned())?;
    let (provider, model_name, model): (&str, String, Box<dyn TextModel>) = match settings.provider {
        Provider::ChatGpt => (
            "ChatGPT",
            settings.model.clone().unwrap_or_else(|| "subscription default".to_owned()),
            Box::new(CodexModel::installed(settings.model.clone())),
        ),
        Provider::Ollama => {
            let model_name = settings.model.clone().unwrap_or_default();
            ("Ollama", model_name.clone(), Box::new(OllamaModel::installed(model_name)))
        }
        provider => {
            let config = Config::from_settings(&settings).map_err(|error| error.to_string())?;
            if config.is_realtime_vision() {
                return Err("The selected OpenAI Realtime model cannot join a text-only Listen In room.".to_owned());
            }
            let name = config.model.clone();
            let label = match provider {
                Provider::OpenRouter => "OpenRouter",
                Provider::OpenAi => "OpenAI",
                Provider::Other => "Custom server",
                Provider::ChatGpt | Provider::Ollama => unreachable!(),
            };
            let model_counter = counter.clone();
            (
                label,
                name,
                Box::new(ChatModel::over_http(config).with_spent(move |spent| model_counter.count(spent))),
            )
        }
    };
    let label: String = format!("{provider} · {model_name}")
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect();
    roundtable.start_text_participant_with_signals(session, node_name, label, model, signals)
}

/// Load local speech recognition only when a custom server needs a fallback.
fn local_writer(path: PathBuf, languages: Vec<String>, language: Option<String>) -> Option<Writer> {
    let started = Instant::now();
    let mut whisper = match Whisper::open_with_language(&path, &languages, language.as_deref()) {
        Ok(whisper) => whisper,
        Err(error) => {
            log::write(&format!("local Whisper could not be opened: {}", words::reason(&error.to_string())));
            return None;
        }
    };
    log::write(&format!(
        "local Whisper loaded in {} ms on {}",
        started.elapsed().as_millis(),
        whisper.backend()
    ));
    Some(Box::new(move |sound, purpose| {
        let started = Instant::now();
        let stop_only = purpose == SpeechPurpose::LocalStopOnly;
        let words = if stop_only {
            whisper.stop_words(sound)
        } else {
            whisper.words(sound)
        };
        match words {
            Ok(words) => {
                let audio_ms = sound.duration().as_millis();
                let purpose = if stop_only { "stop-only" } else { "transcript" };
                log::write(&format!(
                    "local {purpose} speech recognition took {} ms for {audio_ms} ms audio ({} characters)",
                    started.elapsed().as_millis(),
                    words.chars().count()
                ));
                Ok(words)
            }
            Err(error) => {
                let error = error.to_string();
                let purpose = if stop_only { "stop-only" } else { "transcript" };
                log::write(&format!(
                    "local {purpose} speech recognition failed after {} ms: {}",
                    started.elapsed().as_millis(),
                    words::reason(&error)
                ));
                Err(error)
            }
        }
    }))
}

/// What the windows are told, from whichever thread has something to tell.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    /// For the panel.
    Panel(Message),
    /// Only the currently selected recording may change the voice UI or steer a task.
    Recording(u64, Message),
    /// For the overlay: where the pointer is going, and later what was done there.
    Step(Step),
    /// A goal waits for an answer: a hidden panel is shown, and its button asks for attention.
    Call,
    /// The next step waits for a yes: the panel comes in front of every window, without the keyboard.
    Raise,
    /// A goal started, or ended.
    Working(bool),
    /// A key held by the app was pressed, anywhere on the computer.
    Key(Pressed),
    /// Something chosen from the tray icon, its menu or the app's menu.
    Choose(Choice),
    /// The panel's own buttons.
    Minimize,
    /// Closing the panel ends the app, and with it whatever it was doing.
    Close,
}

/// What the tray icon, its menu or the app's menu asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The tray icon itself: shows the panel, or hides it.
    Toggle,
    Show,
    Stop,
    Settings,
    /// Opens the website, where the newer version is.
    Update,
    Quit,
}

/// Where signals go. One that is sent after the windows have gone is let go.
#[derive(Clone)]
pub struct Signals(UnboundedSender<Signal>);

impl Signals {
    pub fn new() -> (Self, UnboundedReceiver<Signal>) {
        let (sender, receiver) = unbounded();
        (Self(sender), receiver)
    }

    pub fn send(&self, signal: Signal) {
        let _ = self.0.unbounded_send(signal);
    }

    pub(crate) fn tell(&self, progress: Progress) {
        self.send(Signal::Panel(Message::Progress(progress)));
    }

    fn answer(&self, message: Message) {
        self.send(Signal::Panel(message));
    }
}

/// The folders the app keeps its files in.
#[derive(Debug, Clone)]
pub struct Folders {
    /// The settings, and the total spent.
    pub config: PathBuf,
    /// What belongs to this computer alone: the log, and the voice file, which is large.
    pub local: PathBuf,
}

impl Folders {
    /// The folders of the person signed in. Where the system names none, a folder for passing files
    /// is better than no settings at all.
    pub fn of_this_person() -> Self {
        let named = |folder: Option<PathBuf>| folder.unwrap_or_else(std::env::temp_dir).join(IDENTIFIER);
        Self {
            config: named(dirs::config_dir()),
            local: named(dirs::data_local_dir()),
        }
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    fn camera_approvals(&self) -> PathBuf {
        self.config.join("camera-approvals.json")
    }

    fn saved_camera_approvals(&self) -> Vec<String> {
        let file = self.camera_approvals();
        let Ok(metadata) = fs::metadata(&file) else {
            return Vec::new();
        };
        if metadata.len() > MAX_CAMERA_APPROVALS_BYTES {
            return Vec::new();
        }
        let saved = fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
            .unwrap_or_default();
        let mut approvals = Vec::new();
        for id in saved {
            if valid_camera_controller_id(&id) && !approvals.iter().any(|saved| saved == &id) {
                approvals.push(id);
                if approvals.len() == MAX_CAMERA_APPROVALS {
                    break;
                }
            }
        }
        approvals
    }

    pub fn camera_auto_approved(&self, controller_id: &str) -> bool {
        valid_camera_controller_id(controller_id) && self.saved_camera_approvals().iter().any(|saved| saved == controller_id)
    }

    pub fn camera_auto_approval_count(&self) -> usize {
        self.saved_camera_approvals().len()
    }

    pub fn remember_camera_controller(&self, controller_id: &str) -> Result<(), String> {
        if !valid_camera_controller_id(controller_id) {
            return Err("The camera controller identity is invalid.".to_owned());
        }
        let mut approvals = self.saved_camera_approvals();
        if approvals.iter().any(|saved| saved == controller_id) {
            return Ok(());
        }
        if approvals.len() >= MAX_CAMERA_APPROVALS {
            return Err("The saved camera-approval list is full. Forget old approvals first.".to_owned());
        }
        approvals.push(controller_id.to_owned());
        let path = self.camera_approvals();
        fs::create_dir_all(&self.config).map_err(|_| "The camera approval folder could not be created.".to_owned())?;
        let bytes =
            serde_json::to_vec_pretty(&approvals).map_err(|_| "The camera approval could not be saved on this computer.".to_owned())?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(0o600);
            let mut file = options
                .open(&path)
                .map_err(|_| "The camera approval could not be saved on this computer.".to_owned())?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .map_err(|_| "The camera approval could not be protected on this computer.".to_owned())?;
            file.set_len(0)
                .and_then(|()| file.write_all(&bytes))
                .map_err(|_| "The camera approval could not be saved on this computer.".to_owned())?;
        }
        #[cfg(not(unix))]
        options
            .truncate(true)
            .open(&path)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|_| "The camera approval could not be saved on this computer.".to_owned())?;
        Ok(())
    }

    pub fn clear_camera_approvals(&self) -> Result<(), String> {
        match fs::remove_file(self.camera_approvals()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Saved camera approvals could not be removed from this computer.".to_owned()),
        }
    }

    fn microphone(&self) -> PathBuf {
        self.config.join("microphone")
    }

    fn voice_language(&self) -> PathBuf {
        self.config.join("voice-language")
    }

    fn pointer_speed(&self) -> PathBuf {
        self.config.join("pointer-speed")
    }

    fn spent(&self) -> PathBuf {
        self.config.join("spent.json")
    }

    pub fn logs(&self) -> PathBuf {
        self.local.join("logs")
    }

    fn voice(&self) -> PathBuf {
        self.local.join(download::NAME)
    }

    fn voice_preferences(&self) -> PathBuf {
        self.config.join("voice-preferences.json")
    }

    fn read_voice_preferences(&self) -> VoicePreferences {
        std::fs::read(self.voice_preferences())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save_voice_preferences(&self, settings: VoicePreferences) -> Result<(), String> {
        let file = self.voice_preferences();
        std::fs::create_dir_all(&self.config)
            .and_then(|()| serde_json::to_vec_pretty(&settings).map_err(std::io::Error::other))
            .and_then(|bytes| std::fs::write(&file, bytes))
            .map_err(|error| format!("Voice activity settings could not be saved: {error}"))
    }
}

fn valid_camera_controller_id(controller_id: &str) -> bool {
    !controller_id.is_empty()
        && controller_id.len() <= 256
        && controller_id.trim() == controller_id
        && !controller_id.chars().any(char::is_control)
}

/// The local model to prewarm, only when the saved local setup names a model Ollama lists here.
/// Ollama may also list cloud models, and OpenDive promises the Ollama provider stays local.
fn local_model_to_warm(provider: Provider, selected: Option<&str>, installed: &[String]) -> Option<String> {
    if provider != Provider::Ollama {
        return None;
    }
    let selected = selected?;
    installed.iter().any(|model| model == selected).then(|| selected.to_owned())
}

/// Starts loading the selected local model while the panel and microphone come up. No screen,
/// transcript, or prompt is sent, and the UI thread never waits for Ollama.
fn schedule_local_model_warmup(folders: &Folders) {
    let Some(settings) = Settings::read(&folders.settings()) else {
        return;
    };
    let provider = settings.provider;
    let selected = settings.model;
    if provider != Provider::Ollama || selected.is_none() {
        return;
    }
    if thread::Builder::new()
        .name("opendive-ollama-warmup".into())
        .spawn(move || {
            let free_commit = free_commit_bytes();
            if !warmup_memory_ok(free_commit) {
                let seen = free_commit.map_or_else(
                    || "could not be read".to_owned(),
                    |bytes| format!("{:.1} GB free", bytes as f64 / 1_073_741_824.0),
                );
                log::write(&format!(
                    "local Ollama warm-up skipped: free commit {seen}; warm-up needs over 12 GB free"
                ));
                return;
            }
            let installed = match ollama::state() {
                ollama::State::Ready { models } => models.into_iter().map(|model| model.value).collect::<Vec<_>>(),
                _ => return,
            };
            let Some(model) = local_model_to_warm(provider, selected.as_deref(), &installed) else {
                log::write("local Ollama warm-up skipped: the selected model is not installed locally");
                return;
            };
            let started = Instant::now();
            match OllamaModel::installed(model).warm() {
                Ok(()) => log::write(&format!("local Ollama model warmed in {} ms", started.elapsed().as_millis())),
                Err(error) => log::write(&format!(
                    "local Ollama warm-up failed after {} ms: {}",
                    started.elapsed().as_millis(),
                    words::reason(&error.to_string())
                )),
            }
        })
        .is_err()
    {
        log::write("local Ollama warm-up could not start");
    }
}

/// The least free commit a warm-up may start with, in bytes. Loading the tower's model at its full
/// window took about 14 GB of commit and crashed the machine when it was already busy; a warm-up is
/// only ever a head start, so it gives way whenever memory is at all tight.
const WARMUP_MIN_FREE_COMMIT: u64 = 12 * 1024 * 1024 * 1024;

/// Whether a warm-up may start with this much free commit. An unreadable amount is a no: the load
/// this gate guards is the one that crashed the tower, so doubt skips the head start, never the gate.
fn warmup_memory_ok(free_commit: Option<u64>) -> bool {
    free_commit.is_some_and(|bytes| bytes > WARMUP_MIN_FREE_COMMIT)
}

/// The memory this machine could still commit: free physical memory plus free page file on Windows,
/// the pages macOS calls free, inactive or speculative, MemAvailable on Linux. None when the amount
/// cannot be read, which the warm-up gate treats as a no.
#[cfg(windows)]
fn free_commit_bytes() -> Option<u64> {
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$os = Get-CimInstance Win32_OperatingSystem; [uint64]$os.FreePhysicalMemory + [uint64]$os.FreeSpaceInPagingFiles",
        ])
        .output()
        .ok()?;
    parse_kilobytes(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "macos")]
fn free_commit_bytes() -> Option<u64> {
    let output = std::process::Command::new("/usr/bin/vm_stat").output().ok()?;
    macos_free_bytes(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "linux")]
fn free_commit_bytes() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:").and_then(parse_kilobytes))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn free_commit_bytes() -> Option<u64> {
    None
}

/// A whole number of kilobytes, the shape the memory probes report, as bytes.
#[cfg(any(windows, target_os = "linux", test))]
fn parse_kilobytes(text: &str) -> Option<u64> {
    text.trim().trim_end_matches("kB").trim().parse::<u64>().ok()?.checked_mul(1024)
}

/// Free memory in `vm_stat` output: the free, inactive and speculative pages, at the page size the
/// first line names.
#[cfg(target_os = "macos")]
fn macos_free_bytes(vm_stat: &str) -> Option<u64> {
    let first = vm_stat.lines().next()?;
    let page_size: u64 = first.split("page size of ").nth(1)?.split(' ').next()?.parse().ok()?;
    let mut pages: u64 = 0;
    for line in vm_stat.lines() {
        let Some((name, rest)) = line.split_once(':') else { continue };
        if matches!(name.trim(), "Pages free" | "Pages inactive" | "Pages speculative") {
            pages += rest.trim().trim_end_matches('.').parse::<u64>().ok()?;
        }
    }
    if pages == 0 {
        return None;
    }
    pages.checked_mul(page_size)
}

/// The recognition thread may spend an entire playback transcribing a previous
/// phrase. Remember that overlap until it drains the microphone again.
#[derive(Default)]
struct Playback {
    active: AtomicBool,
    since_drain: AtomicBool,
}

impl Playback {
    fn set(&self, active: bool) {
        if active {
            self.since_drain.store(true, Ordering::Release);
        }
        self.active.store(active, Ordering::Release);
    }

    fn overlapped(&self) -> bool {
        self.since_drain.swap(false, Ordering::AcqRel) || self.active.load(Ordering::Acquire)
    }
}

struct Recording {
    id: u64,
    open: Arc<AtomicBool>,
    ptt: bool,
    preferences: VoicePreferences,
    remote_audio_allowed: Arc<AtomicBool>,
    speaking: Arc<Playback>,
    signals: Signals,
}

#[cfg(test)]
mod playback_tests {
    use super::{Playback, use_remote_speech};

    #[test]
    fn overlapping_samples_stay_restricted_if_playback_ends_between_drains() {
        let playback = Playback::default();
        assert!(!playback.overlapped());
        playback.set(true);
        playback.set(false);
        assert!(playback.overlapped());
        assert!(!playback.overlapped());
        playback.set(true);
        assert!(playback.overlapped());
        assert!(playback.overlapped());
    }

    #[test]
    fn remote_speech_requires_opt_in_and_realtime_skips_remote_transcription() {
        assert!(!use_remote_speech(false, false));
        assert!(use_remote_speech(true, false));
        assert!(!use_remote_speech(true, true));
    }
}

#[cfg(test)]
mod warmup_tests {
    use super::{Provider, WARMUP_MIN_FREE_COMMIT, local_model_to_warm, parse_kilobytes, warmup_memory_ok};

    #[test]
    fn startup_warms_only_the_selected_model_listed_as_local_by_ollama() {
        let installed = ["qwen3.5:4b".to_owned(), "qwen3.5:9b".to_owned()];

        assert_eq!(
            local_model_to_warm(Provider::Ollama, Some("qwen3.5:9b"), &installed),
            Some("qwen3.5:9b".to_owned())
        );
        assert_eq!(local_model_to_warm(Provider::Ollama, Some("qwen-cloud"), &installed), None);
        assert_eq!(local_model_to_warm(Provider::ChatGpt, Some("qwen3.5:9b"), &installed), None);
        assert_eq!(local_model_to_warm(Provider::Ollama, None, &installed), None);
    }

    #[test]
    fn warmup_needs_over_twelve_gigabytes_of_free_commit() {
        assert!(warmup_memory_ok(Some(WARMUP_MIN_FREE_COMMIT + 1)));
        assert!(!warmup_memory_ok(Some(WARMUP_MIN_FREE_COMMIT)));
        assert!(!warmup_memory_ok(Some(4 * 1024 * 1024 * 1024)));
        assert!(!warmup_memory_ok(None));
    }

    #[test]
    fn kilobyte_readings_become_bytes() {
        assert_eq!(parse_kilobytes("  1234 kB\n"), Some(1234 * 1024));
        assert_eq!(parse_kilobytes("1234"), Some(1234 * 1024));
        assert_eq!(parse_kilobytes("none"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_free_pages_become_bytes() {
        use super::macos_free_bytes;

        let stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                    Pages free:                                100.\n\
                    Pages active:                              200.\n\
                    Pages inactive:                            300.\n\
                    Pages speculative:                          50.\n";

        assert_eq!(macos_free_bytes(stat), Some(450 * 16384));
        assert_eq!(macos_free_bytes("nothing useful"), None);
    }
}

#[cfg(test)]
mod camera_approval_tests {
    use super::Folders;

    fn folders(name: &str) -> Folders {
        let config = std::env::temp_dir().join(format!("opendive-camera-approval-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        Folders {
            local: config.join("local"),
            config,
        }
    }

    #[test]
    fn saved_camera_approval_is_exactly_scoped_and_can_be_removed() {
        let folders = folders("scope");
        folders.remember_camera_controller("controller-node-id").unwrap();

        assert!(folders.camera_auto_approved("controller-node-id"));
        assert!(!folders.camera_auto_approved("another-controller"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(folders.camera_approvals()).unwrap().permissions().mode() & 0o077,
                0
            );
        }

        folders.clear_camera_approvals().unwrap();
        assert!(!folders.camera_auto_approved("controller-node-id"));
        let _ = std::fs::remove_dir_all(folders.config);
    }

    #[test]
    fn camera_approval_list_rejects_bad_ids_and_stays_bounded() {
        let folders = folders("limit");
        assert!(folders.remember_camera_controller("bad\nnode").is_err());
        for number in 0..12 {
            folders.remember_camera_controller(&format!("controller-{number}")).unwrap();
        }
        assert!(folders.remember_camera_controller("controller-13").is_err());
        let _ = std::fs::remove_dir_all(folders.config);
    }
}

impl Recording {
    fn tell(&self, progress: Progress) {
        self.signals.send(Signal::Recording(self.id, Message::Progress(progress)));
    }
}

/// What every thread of the app shares: the one session on this computer, and what a goal is told
/// from outside it.
struct Desk {
    session: Mutex<Computer>,
    /// Stops the goal being worked on. It is apart from the session, which a run keeps locked.
    stop: Stop,
    /// What is said to the goal being worked on. Apart from the session for the same reason.
    said: Said,
    /// The yes to a risky step of it.
    consent: Consent,
    /// Whether a goal is being worked on.
    working: AtomicBool,
    /// Setting it to true ends the download of the voice file. Nothing when there was none.
    fetching: Mutex<Option<Arc<AtomicBool>>>,
    /// Held while the total spent is added to: a goal and the microphone may both have cost
    /// something in the same moment.
    counting: Arc<Mutex<()>>,
    folders: Folders,
    signals: Signals,
    chrome: ChromeCompanion,
}

/// A lock that a thread which panicked left behind is still good: it left nothing half-done.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// This computer, as the panel sees it.
pub struct SystemDesktop {
    desk: Arc<Desk>,
    keys: Keys,
    speaking: Arc<Mutex<Option<Speaking>>>,
    speaking_active: Arc<Playback>,
    speech_completion: Arc<Mutex<Option<(u64, Instant)>>>,
    listen_in_speech: ListenInSpeechQueue,
    roundtable: Arc<AgentRoundtable>,
    roundtable_feed_stop: Arc<AtomicBool>,
    recording: Cell<u64>,
    listening: Cell<Option<Arc<AtomicBool>>>,
    holding: Cell<bool>,
    pointer_speed: Arc<AtomicU8>,
    /// The languages of the computer: what is said is most likely in one of them.
    languages: Vec<String>,
    remote_audio_allowed: Arc<AtomicBool>,
}

impl SystemDesktop {
    /// The app starts in drive. Dry-run is there to be picked. The keys are taken here, so this is
    /// made on the thread that draws the windows.
    pub fn new(folders: Folders, signals: Signals) -> Self {
        let roundtable = Arc::new(AgentRoundtable::new(&folders.local));
        schedule_local_model_warmup(&folders);
        let remote_audio_allowed = Arc::new(AtomicBool::new(folders.read_voice_preferences().allow_remote_audio));
        let pointer_speed = Arc::new(AtomicU8::new(
            fs::read_to_string(folders.pointer_speed())
                .ok()
                .and_then(|code| code.trim().parse().ok())
                .map_or(PointerSpeed::default().code(), |code| PointerSpeed::from_code(code).code()),
        ));
        let stop = Stop::default();
        let chrome = ChromeCompanion::start();
        let executor = Executor::new(MainInput::new(pointer_speed.clone(), stop.clone()))
            .with_controls(SystemControls::default())
            .with_launcher(SystemLauncher)
            .with_browser_transport(chrome.clone());
        let mut session = Session::new(SystemScreen, executor);
        session.set_mode(Mode::Drive);
        let keys = Keys::start(folders.settings(), {
            let signals = signals.clone();
            move |pressed| signals.send(Signal::Key(pressed))
        });
        let speaking = Arc::new(Mutex::new(None));
        let speaking_active = Arc::new(Playback::default());
        let speech_completion = Arc::new(Mutex::new(None));
        let listen_in_speech = ListenInSpeechQueue::default();
        start_listen_in_speech_worker(listen_in_speech.clone(), speaking.clone(), speaking_active.clone());
        let roundtable_feed_stop = Arc::new(AtomicBool::default());
        start_roundtable_feed(roundtable.clone(), signals.clone(), roundtable_feed_stop.clone());
        let fleet_local = folders.local.clone();
        let fleet_settings = folders.settings();
        let desk = Arc::new(Desk {
            session: Mutex::new(session),
            stop,
            said: Said::default(),
            consent: Consent::default(),
            working: AtomicBool::default(),
            fetching: Mutex::default(),
            counting: Arc::default(),
            folders,
            signals,
            chrome,
        });
        crate::fleet::start(
            &fleet_local,
            &fleet_settings,
            desk.counter(),
            desk.signals.clone(),
            roundtable.clone(),
        );
        Self {
            desk,
            keys,
            speaking,
            speaking_active,
            speech_completion,
            listen_in_speech,
            roundtable,
            roundtable_feed_stop,
            recording: Cell::default(),
            listening: Cell::default(),
            holding: Cell::default(),
            pointer_speed,
            languages: sys_locale::get_locales().collect(),
            remote_audio_allowed,
        }
    }

    fn start_speech(&self, text: &str, speed: SpeechSpeed, track_completion: bool) -> Option<u64> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.stop_speaking();
        let started = Instant::now();
        match opendive_platform::speak_at_speed(text, speed.multiplier()) {
            Ok(speech) => {
                let id = speech.id();
                *locked(&self.speaking) = Some(speech);
                let speaking = self.speaking.clone();
                let speaking_active = self.speaking_active.clone();
                let speech_completion = self.speech_completion.clone();
                thread::spawn(move || {
                    let mut fallback_logged = false;
                    let mut playback_started = false;
                    loop {
                        thread::sleep(Duration::from_millis(40));
                        let mut current = locked(&speaking);
                        let Some(speech) = current.as_ref().filter(|speech| speech.id() == id) else {
                            return;
                        };
                        if speech.used_local_fallback() && !fallback_logged {
                            log::write(&format!(
                                "speech switched to local voice after {} ms",
                                started.elapsed().as_millis()
                            ));
                            fallback_logged = true;
                        }
                        if speech.is_finished() {
                            log::write(&format!("spoken response finished in {} ms", started.elapsed().as_millis()));
                            let completed_naturally = speech.completed();
                            current.take();
                            if track_completion && completed_naturally {
                                *locked(&speech_completion) = Some((id, Instant::now()));
                            }
                            speaking_active.set(false);
                            return;
                        }
                        let active = speech.is_active();
                        if active && !playback_started {
                            log::write(&format!(
                                "spoken response playback became active in {} ms",
                                started.elapsed().as_millis()
                            ));
                            playback_started = true;
                        }
                        speaking_active.set(active);
                    }
                });
                Some(id)
            }
            Err(error) => {
                self.speaking_active.set(false);
                log::write(&format!("spoken response failed: {}", words::reason(&error)));
                None
            }
        }
    }

    /// Whether a goal is being worked on.
    pub fn working(&self) -> bool {
        self.desk.working.load(Ordering::Relaxed)
    }

    /// What the Stop button, the Esc key and the tray's Stop all do.
    pub fn ask_to_stop(&self) {
        self.desk.stop.ask();
        self.desk.signals.tell(Progress::Stopping);
    }

    /// What was sent has ended, however it ended: Esc goes back to whatever program is in front.
    pub fn ended(&self) {
        self.keys.give_back_esc();
    }

    /// Runs `work` on a thread of its own, with the desk.
    /// Does `work` on a thread of its own and gives the panel what it answers. Work that breaks
    /// answers too, with `broke`, so the panel is never left waiting for an answer that will not come.
    /// The crash itself is in the log, written by its hook.
    fn on_a_thread(&self, work: impl FnOnce(&Desk) -> Message + Send + 'static, broke: impl FnOnce(String) -> Message + Send + 'static) {
        let desk = self.desk.clone();
        thread::spawn(move || {
            let answer = catch_unwind(AssertUnwindSafe(|| work(&desk))).unwrap_or_else(|_| broke(BROKE.to_owned()));
            desk.signals.answer(answer);
        });
    }

    /// As [`Self::on_a_thread`], for a goal, which says it broke in its own words.
    fn goal_on_a_thread(&self, work: impl FnOnce(&Desk) -> Message + Send + 'static) {
        let desk = self.desk.clone();
        thread::spawn(move || {
            let answer = catch_unwind(AssertUnwindSafe(|| work(&desk))).unwrap_or_else(|_| Message::Sent(Err(GOAL_BROKE.to_owned())));
            desk.signals.answer(answer);
        });
    }

    // Reserve the microphone before the writer starts loading. A slow previous
    // startup must never reopen the microphone after a stop or a newer press.
    fn start_listening(&self, ptt: bool) {
        self.stop_listening();
        let id = self.recording.get();
        self.holding.set(ptt);
        let open = Arc::new(AtomicBool::new(true));
        self.listening.set(Some(open.clone()));
        let desk = self.desk.clone();
        let languages = self.languages.clone();
        let microphone = self.microphone();
        let language = self.voice_language();
        let preferences = self.voice_preferences();
        let remote_audio_allowed = self.remote_audio_allowed.clone();
        let speaking = self.speaking_active.clone();
        thread::spawn(move || {
            let recording = Recording {
                id,
                open,
                ptt,
                preferences,
                remote_audio_allowed,
                speaking,
                signals: desk.signals.clone(),
            };
            let result = catch_unwind(AssertUnwindSafe(|| {
                desk.listen(&languages, language.as_deref(), microphone.as_ref(), recording)
            }))
            .unwrap_or_else(|_| Err(BROKE.to_owned()));
            desk.signals.send(Signal::Recording(id, Message::Listened(result)));
        });
    }

    pub fn current_recording(&self, id: u64) -> bool {
        self.recording.get() == id
    }

    pub fn holding_talk(&self) -> bool {
        self.holding.get()
    }
}

impl Drop for SystemDesktop {
    fn drop(&mut self) {
        self.listen_in_speech.close();
        self.roundtable_feed_stop.store(true, Ordering::Release);
        if let Some(speech) = locked(&self.speaking).take() {
            speech.stop();
        }
        if let Some(session_id) = self.roundtable.active_session_id() {
            crate::fleet::set_roundtable_share_enabled(&session_id, false);
            crate::camera_bridge::stop(&session_id);
        }
        self.roundtable.stop();
    }
}

impl Desktop for SystemDesktop {
    fn mode(&self) -> Mode {
        locked(&self.desk.session).mode()
    }

    fn set_mode(&self, mode: Mode) -> Result<(), String> {
        locked(&self.desk.session).set_mode(mode);
        Ok(())
    }

    fn microphones(&self) -> Result<Vec<Microphone>, String> {
        let mut devices = opendive_platform::input_devices().map_err(|error| error.to_string())?;
        devices.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
        Ok(devices)
    }

    fn microphone(&self) -> Option<Microphone> {
        let saved = fs::read_to_string(self.desk.folders.microphone()).ok()?;
        let (id, name) = saved.split_once('\n')?;
        let id = id.trim().to_owned();
        let name = name.trim_end().to_owned();
        (!name.is_empty()).then_some(Microphone { id, name })
    }

    fn set_microphone(&self, microphone: Option<Microphone>) -> Result<Option<Microphone>, String> {
        if let Some(microphone) = microphone {
            if !self.microphones()?.contains(&microphone) {
                return Err("That input device is no longer available. Choose another microphone.".to_owned());
            }
            let path = self.desk.folders.microphone();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("The setting folder could not be created: {error}"))?;
            }
            fs::write(path, format!("{}\n{}", microphone.id, microphone.name))
                .map_err(|error| format!("The microphone could not be saved: {error}"))?;
            Ok(Some(microphone))
        } else {
            match fs::remove_file(self.desk.folders.microphone()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("Automatic microphone selection could not be saved: {error}"))
                }
                _ => Ok(None),
            }
        }
    }

    fn voice_language(&self) -> Option<String> {
        let path = self.desk.folders.voice_language();
        let language = fs::read_to_string(&path).ok()?;
        match Whisper::canonical_language(language.trim()) {
            Some(language) => Some(language.to_owned()),
            None => {
                let _ = fs::remove_file(path);
                None
            }
        }
    }

    fn set_voice_language(&self, language: Option<&str>) -> Result<Option<String>, String> {
        if let Some(language) = language {
            let requested = language.trim();
            let Some(language) = Whisper::canonical_language(requested) else {
                return Err(format!("Whisper does not support the language code {requested}."));
            };
            let path = self.desk.folders.voice_language();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("The setting folder could not be created: {error}"))?;
            }
            fs::write(path, language).map_err(|error| format!("The language could not be saved: {error}"))?;
            Ok(Some(language.to_owned()))
        } else {
            match fs::remove_file(self.desk.folders.voice_language()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("Automatic language selection could not be saved: {error}"))
                }
                _ => Ok(None),
            }
        }
    }

    fn pointer_speed(&self) -> PointerSpeed {
        PointerSpeed::from_code(self.pointer_speed.load(Ordering::Relaxed))
    }

    fn set_pointer_speed(&self, speed: PointerSpeed) -> Result<PointerSpeed, String> {
        let path = self.desk.folders.pointer_speed();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("The setting folder could not be created: {error}"))?;
        }
        fs::write(path, speed.code().to_string()).map_err(|error| format!("The pointer speed could not be saved: {error}"))?;
        self.pointer_speed.store(speed.code(), Ordering::Relaxed);
        Ok(speed)
    }

    fn model(&self) -> Result<String, String> {
        match self.desk.saved() {
            Some(settings) if settings.provider == Provider::ChatGpt => Ok(settings.model.unwrap_or_else(|| CHATGPT.to_owned())),
            Some(settings) if settings.provider == Provider::Ollama => Ok(settings.model.unwrap_or_default()),
            saved => config(saved.as_ref()).map(|config| config.model),
        }
    }

    fn settings(&self) -> Option<Saved> {
        let settings = self.desk.saved()?;
        Some(Saved {
            provider: settings.provider,
            model: settings.model.clone().unwrap_or_default(),
            key_end: settings.key_end().to_owned(),
            address: settings.address.clone().unwrap_or_default(),
            vision_mode: settings.vision_mode,
        })
    }

    fn chrome_companion_status(&self) -> Option<crate::desktop::ChromeCompanionStatus> {
        Some(self.desk.chrome.status())
    }

    fn reset_chrome_companion_pairing(&self) -> Result<(), String> {
        self.desk.chrome.reset_pairing()
    }

    fn voice_preferences(&self) -> VoicePreferences {
        self.desk.folders.read_voice_preferences()
    }

    fn save_voice_preferences(&self, settings: VoicePreferences) -> Result<(), String> {
        self.desk.folders.save_voice_preferences(settings)?;
        self.remote_audio_allowed.store(settings.allow_remote_audio, Ordering::Release);
        Ok(())
    }

    fn camera_auto_approved(&self, controller_id: &str) -> bool {
        self.desk.folders.camera_auto_approved(controller_id)
    }

    fn camera_auto_approval_count(&self) -> usize {
        self.desk.folders.camera_auto_approval_count()
    }

    fn remember_camera_controller(&self, controller_id: &str) -> Result<(), String> {
        self.desk.folders.remember_camera_controller(controller_id)
    }

    fn clear_camera_approvals(&self) -> Result<(), String> {
        self.desk.folders.clear_camera_approvals()
    }

    fn save_settings(&self, change: Change) -> Result<(), String> {
        let file = self.desk.folders.settings();
        let mut settings = Settings::changed(
            Settings::read(&file).as_ref(),
            change.provider,
            &change.key,
            &change.model,
            &change.address,
        )?;
        settings.vision_mode = change.vision_mode;
        settings
            .save(&file)
            .map_err(|error| format!("The settings could not be saved: {error}"))
    }

    fn forget_settings(&self) -> Result<(), String> {
        Settings::forget(&self.desk.folders.settings()).map_err(|error| format!("The settings could not be deleted: {error}"))
    }

    /// Codex is started to be asked, which takes a moment.
    fn ask_codex(&self) {
        self.on_a_thread(|_| Message::Codex(codex::state()), |_| Message::Codex(codex::State::Missing));
    }

    fn ask_ollama(&self) {
        self.on_a_thread(|_| Message::Ollama(ollama::state()), |_| Message::Ollama(ollama::State::Missing));
    }

    fn shortcut(&self) -> Result<Summon, String> {
        Ok(self.keys.now())
    }

    fn mute_available(&self) -> bool {
        self.keys.mute_available()
    }

    fn set_shortcut(&self, keys: Option<&str>) -> Result<Summon, String> {
        self.keys.change(keys)
    }

    fn push_to_talk(&self) -> Result<Option<PushToTalk>, String> {
        Ok(self.keys.push_to_talk())
    }

    fn set_push_to_talk(&self, keys: Option<&str>) -> Result<Option<PushToTalk>, String> {
        if self.holding_talk() {
            return Err("Release the recording shortcut before changing it.".to_owned());
        }
        self.keys.set_push_to_talk(keys)
    }

    fn spent(&self) -> Spent {
        Spent::read(&self.desk.folders.spent())
    }

    /// It is only said: nothing is downloaded. A copy from the Microsoft Store does not ask: the Store
    /// updates it, and the website's installer is not for it.
    fn ask_update(&self) {
        if opendive_platform::from_store() {
            return;
        }
        self.on_a_thread(
            |_| Message::Newer(update::newer_than(env!("CARGO_PKG_VERSION"))),
            |_| Message::Newer(None),
        );
    }

    fn get_update(&self) -> Result<(), String> {
        open::that_detached(update::DOWNLOADS).map_err(|error| format!("The browser could not be opened: {error}"))
    }

    fn discover_mesh_candidates(&self, request_id: u64) {
        self.on_a_thread(
            move |_| Message::MeshCandidates {
                request_id,
                result: crate::mesh_discovery::discover_with_addresses(),
            },
            move |_| Message::MeshCandidates {
                request_id,
                result: Err("Tailscale discovery could not finish.".to_owned()),
            },
        );
    }

    fn discover_fleet(&self, request_id: u64) {
        self.on_a_thread(
            move |_| Message::FleetOverview {
                request_id,
                rows: crate::fleet::overview(),
            },
            move |_| Message::FleetOverview {
                request_id,
                rows: vec!["Fleet status unavailable.".to_owned()],
            },
        );
    }

    fn discover_agent_bus_status(&self, request_id: u64) {
        self.on_a_thread(
            move |_| Message::AgentBusStatus {
                request_id,
                result: crate::agentbus::status(),
            },
            move |_| Message::AgentBusStatus {
                request_id,
                result: Err("The local AgentBus status check could not finish.".to_owned()),
            },
        );
    }

    fn displays(&self) -> Result<Vec<opendive_core::Display>, String> {
        self.desk.session().displays().map_err(|error| error.to_string())
    }

    fn selected_display(&self) -> Option<u32> {
        let session = self.desk.session();
        let displays = session.displays().ok()?;
        session.display_id().or_else(|| {
            displays
                .iter()
                .find(|display| display.primary)
                .or(displays.first())
                .map(|display| display.id)
        })
    }

    fn select_display(&self, id: u32) -> Result<(), String> {
        self.desk.session().select_display(id).map_err(|error| error.to_string())
    }

    fn look(&self) {
        self.on_a_thread(|desk| Message::Looked(desk.look()), |broke| Message::Looked(Err(broke)));
    }

    fn send(&self, line: &str) {
        // A manual command uses the same cancellable input as the agent, but skips Agent::run.
        self.desk.stop.clear();
        // Esc stops the run from anywhere, for as long as the run lasts. The keys are the system's to
        // lend, and only to this thread.
        let esc = self.keys.hold_esc();
        let line = line.to_owned();
        self.goal_on_a_thread(move |desk| Message::Sent(desk.send(&line, esc)));
    }

    fn send_with_audio(&self, line: &str, audio: Sound) {
        if !self.remote_audio_allowed.load(Ordering::Acquire) {
            return self.send(line);
        }
        self.desk.stop.clear();
        let esc = self.keys.hold_esc();
        let line = line.to_owned();
        self.goal_on_a_thread(move |desk| Message::Sent(desk.send_with_audio(&line, esc, Some(&audio))));
    }

    /// False when no goal is worked on, as when it ended in that moment: the words went nowhere.
    fn steer(&self, line: &str) -> bool {
        self.desk.said.say(line.trim())
    }

    fn approve(&self, id: u64) {
        self.desk.consent.give(id);
    }

    fn stop(&self) {
        self.ask_to_stop();
    }

    fn start_muted(&self) -> bool {
        self.desk.folders.local.join("fleet/start-muted").is_file()
    }

    /// Each thing said is written down as soon as the person pauses, and told to the panel: nothing
    /// is pressed. Only what was said goes to the model's provider, never the quiet between, and none
    /// of it is kept. Where the connection has no speech it goes nowhere: it is written down on this
    /// computer.
    fn listen(&self) {
        self.start_listening(false);
    }

    fn push_to_talk_down(&self) {
        if !self.holding.get() {
            self.start_listening(true);
        }
    }

    fn push_to_talk_up(&self) {
        // Release ends capture but the final transcript still belongs in the composer.
        if self.holding.replace(false)
            && let Some(open) = self.listening.take()
        {
            open.store(false, Ordering::Release);
        }
    }

    fn get_voice(&self) {
        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(old) = locked(&self.desk.fetching).replace(cancelled.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        self.on_a_thread(
            move |desk| Message::Voice(desk.get_voice(&cancelled)),
            |broke| Message::Voice(Err(broke)),
        );
    }

    /// Nothing of what came is kept.
    fn cancel_voice(&self) {
        if let Some(cancelled) = locked(&self.desk.fetching).take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// What was being said in that moment is left.
    fn stop_listening(&self) {
        self.holding.set(false);
        self.recording.set(self.recording.get().wrapping_add(1));
        if let Some(open) = self.listening.take() {
            open.store(false, Ordering::Release);
        }
    }

    fn speak(&self, text: &str) {
        self.speak_at_speed(text, crate::desktop::SpeechSpeed::Normal);
    }

    fn speak_at_speed(&self, text: &str, speed: crate::desktop::SpeechSpeed) {
        let _ = self.start_speech(text, speed, false);
    }

    fn speak_confirmable(&self, text: &str, speed: SpeechSpeed) -> Option<u64> {
        self.start_speech(text, speed, true)
    }

    fn speech_completed_at(&self, ticket: u64) -> Option<Instant> {
        locked(&self.speech_completion)
            .as_ref()
            .filter(|(completed_ticket, _)| *completed_ticket == ticket)
            .map(|(_, finished_at)| *finished_at)
    }

    fn speak_live_update(&self, identity: &str, text: &str, speed: SpeechSpeed) {
        self.listen_in_speech.update(identity, text, speed);
    }

    fn speak_agent_message(&self, id: &str, identity: &str, text: &str, speed: SpeechSpeed) -> bool {
        self.listen_in_speech.message(id, identity, text, speed)
    }

    fn assign_listen_in_voice(&self, identity: &str, voice_slot: u8) -> Result<(), String> {
        self.listen_in_speech.set_voice_slot(identity, voice_slot).map_err(str::to_owned)
    }

    fn start_roundtable(
        &self,
        topic: &str,
        max_agent_turns: u8,
        include_configured_models: bool,
        include_camera: bool,
    ) -> Result<(), String> {
        let session = self.roundtable.start(topic, max_agent_turns)?;
        if include_camera && !crate::fleet::set_roundtable_share_enabled(&session.id, true) {
            self.roundtable.stop();
            return Err("A live camera preview is required before sharing camera stills with Listen In.".to_owned());
        }
        if include_camera && let Err(error) = crate::camera_bridge::start(self.roundtable.clone(), &session.id) {
            crate::fleet::set_roundtable_share_enabled(&session.id, false);
            self.roundtable.stop();
            return Err(error);
        }
        if include_configured_models {
            if let Err(error) = start_configured_model_participant(
                self.roundtable.clone(),
                &self.desk.folders.settings(),
                None,
                session.clone(),
                self.desk.counter(),
                Some(self.desk.signals.clone()),
            ) {
                log::write(&format!("local configured model did not join Listen In: {error}"));
            }
        }
        crate::fleet::start_listen_in(session, self.roundtable.clone(), include_configured_models);
        Ok(())
    }

    fn stop_roundtable(&self) {
        if let Some(session_id) = self.roundtable.active_session_id() {
            crate::fleet::stop_listen_in(&session_id, &self.roundtable);
            crate::fleet::set_roundtable_share_enabled(&session_id, false);
            crate::camera_bridge::stop(&session_id);
        }
        self.roundtable.stop();
    }

    fn stop_roundtable_camera_sharing(&self) -> Result<(), String> {
        let session_id = self
            .roundtable
            .active_session_id()
            .ok_or_else(|| "Listen In is not active.".to_owned())?;
        crate::fleet::set_roundtable_share_enabled(&session_id, false);
        crate::camera_bridge::stop(&session_id);
        Ok(())
    }

    fn stop_speaking(&self) {
        self.listen_in_speech.cancel();
        if let Some(speech) = locked(&self.speaking).take() {
            speech.stop();
        }
        self.speaking_active.set(false);
    }

    fn open_logs(&self) -> Result<(), String> {
        open::that_detached(self.desk.folders.logs()).map_err(|error| format!("The folder could not be opened: {error}"))
    }

    fn minimize(&self) {
        self.desk.signals.send(Signal::Minimize);
    }

    fn close(&self) {
        self.stop_speaking();
        self.desk.signals.send(Signal::Close);
    }
}

fn start_listen_in_speech_worker(queue: ListenInSpeechQueue, speaking: Arc<Mutex<Option<Speaking>>>, speaking_active: Arc<Playback>) {
    let started = thread::Builder::new().name("opendive-listen-in-speech".to_owned()).spawn(move || {
        loop {
            let Some(request) = queue.next() else {
                break;
            };
            if !queue.should_play(&request) {
                continue;
            }

            // Let a reply the user just requested finish before starting queued progress speech.
            loop {
                if !queue.should_play(&request) {
                    break;
                }
                let mut current = locked(&speaking);
                if current.as_ref().is_some_and(Speaking::is_finished) {
                    current.take();
                    speaking_active.set(false);
                }
                if current.is_none() {
                    break;
                }
                drop(current);
                thread::sleep(Duration::from_millis(25));
            }
            if !queue.should_play(&request) {
                continue;
            }

            let text = format!("{}: {}", request.identity, request.text);
            let started = Instant::now();
            let speech = match opendive_platform::speak_with_voice_slot(&text, request.speed.multiplier(), request.voice_slot) {
                Ok(speech) => speech,
                Err(error) => {
                    log::write(&format!("listen-in speech failed: {}", words::reason(&error)));
                    continue;
                }
            };
            let id = speech.id();
            if !queue.should_play(&request) {
                speech.stop();
                continue;
            }
            {
                let mut current = locked(&speaking);
                if current.is_some() {
                    speech.stop();
                    let _ = queue.requeue_if_current(&request);
                    continue;
                }
                *current = Some(speech);
            }

            let mut fallback_logged = false;
            let mut playback_started = false;
            loop {
                thread::sleep(Duration::from_millis(40));
                let mut current = locked(&speaking);
                if !queue.is_current(request.generation) {
                    if let Some(speech) = current.take().filter(|speech| speech.id() == id) {
                        speech.stop();
                    }
                    speaking_active.set(false);
                    break;
                }
                let Some(speech) = current.as_ref().filter(|speech| speech.id() == id) else {
                    break;
                };
                let active = speech.is_active();
                if !active && !queue.should_play(&request) {
                    if let Some(speech) = current.take().filter(|speech| speech.id() == id) {
                        speech.stop();
                    }
                    speaking_active.set(false);
                    break;
                }
                if speech.used_local_fallback() && !fallback_logged {
                    log::write(&format!(
                        "listen-in speech switched to local voice after {} ms",
                        started.elapsed().as_millis()
                    ));
                    fallback_logged = true;
                }
                if speech.is_finished() {
                    current.take();
                    speaking_active.set(false);
                    log::write(&format!("listen-in utterance finished in {} ms", started.elapsed().as_millis()));
                    break;
                }
                if active && !playback_started {
                    log::write(&format!("listen-in playback became active in {} ms", started.elapsed().as_millis()));
                    playback_started = true;
                }
                speaking_active.set(active);
            }
        }
    });
    if started.is_err() {
        log::write("listen-in speech queue could not start");
    }
}

fn start_roundtable_feed(roundtable: Arc<AgentRoundtable>, signals: Signals, stop: Arc<AtomicBool>) {
    if thread::Builder::new()
        .name("opendive-agent-room-feed".to_owned())
        .spawn(move || {
            let mut last_roster = None;
            let mut roster_checked_at = Instant::now() - Duration::from_secs(1);
            let mut remote_speech = std::collections::HashMap::<String, (String, String, u32)>::new();
            while !stop.load(Ordering::Acquire) {
                for snapshot in roundtable.poll_stream_updates() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let owner = roundtable.is_local_owner(&snapshot.session_id);
                    if owner && snapshot.source_node.is_none() {
                        continue;
                    }
                    let identity = format!(
                        "{}OpenDive model / {}",
                        snapshot
                            .source_node
                            .as_deref()
                            .map_or_else(String::new, |node| format!("{node} · ")),
                        snapshot.model_label
                    );
                    if snapshot.state != opendive_core::roundtable::RoundtableStreamState::Aborted {
                        signals.tell(Progress::AgentMessageDelta {
                            turn_id: snapshot.turn_id.clone(),
                            identity: identity.clone(),
                            text: snapshot.text.clone(),
                        });
                    }
                    if owner && snapshot.state != opendive_core::roundtable::RoundtableStreamState::Aborted {
                        let state = remote_speech.entry(snapshot.turn_id.clone()).or_default();
                        let appended = snapshot
                            .text
                            .strip_prefix(&state.0)
                            .map(str::to_owned)
                            .unwrap_or_else(|| if state.0.is_empty() { snapshot.text.clone() } else { String::new() });
                        state.0 = snapshot.text.clone();
                        state.1.push_str(&appended);
                        while let Some(chunk) = crate::roundtable::take_speech_chunk(
                            &mut state.1,
                            snapshot.state == opendive_core::roundtable::RoundtableStreamState::Complete,
                        ) {
                            signals.tell(Progress::AgentMessageSpeech {
                                turn_id: snapshot.turn_id.clone(),
                                sequence: state.2,
                                identity: identity.clone(),
                                text: chunk,
                            });
                            state.2 = state.2.saturating_add(1);
                        }
                    }
                    if snapshot.state == opendive_core::roundtable::RoundtableStreamState::Aborted {
                        signals.tell(Progress::AgentMessageStreamAborted {
                            turn_id: snapshot.turn_id.clone(),
                        });
                        remote_speech.remove(&snapshot.turn_id);
                    } else if snapshot.state == opendive_core::roundtable::RoundtableStreamState::Complete {
                        remote_speech.remove(&snapshot.turn_id);
                    }
                }
                for message in roundtable.poll() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let identity = message.identity();
                    let stream_turn = roundtable
                        .take_streamed_message(&message.id)
                        .or_else(|| roundtable.take_speech_started_message(&message.id));
                    if let Some(turn_id) = stream_turn {
                        signals.tell(Progress::AgentMessageStreamComplete {
                            id: message.id,
                            turn_id,
                            identity,
                            text: message.text,
                        });
                    } else {
                        signals.tell(Progress::AgentMessage {
                            id: message.id,
                            identity,
                            text: message.text,
                        });
                    }
                }
                if roster_checked_at.elapsed() >= Duration::from_secs(1) {
                    roster_checked_at = Instant::now();
                    if let Ok(roster) = roundtable.roster_labels() {
                        if roster != last_roster {
                            let (active, connected, observed, models) = match &roster {
                                Some((connected, observed, models)) => (true, connected.clone(), observed.clone(), models.clone()),
                                None => (false, Vec::new(), Vec::new(), Vec::new()),
                            };
                            signals.tell(Progress::AgentRoster {
                                active,
                                connected,
                                observed,
                                models,
                            });
                            last_roster = roster;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(120));
            }
        })
        .is_err()
    {
        log::write("OpenDive agent room feed could not start");
    }
}

impl Desk {
    fn session(&self) -> MutexGuard<'_, Computer> {
        locked(&self.session)
    }

    fn saved(&self) -> Option<Settings> {
        Settings::read(&self.folders.settings())
    }

    fn look(&self) -> Result<Shot, String> {
        let started = Instant::now();
        let frame = self
            .session()
            .look(FRAME_WIDTH)
            .map_err(|error| failed("looking at the screen", &error))?;
        let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let jpeg = frame.jpeg(PREVIEW_QUALITY).map_err(|error| error.to_string())?;
        Ok(Shot {
            frame: frame.size(),
            display: frame.display(),
            preview: jpeg.into(),
            took_ms,
        })
    }

    /// A line that is a command is carried out as it is; anything else is a goal, which the model
    /// works on until it ends. The answer is how a goal ended, or nothing for a single command.
    fn send(&self, line: &str, esc: bool) -> Result<Option<Ending>, String> {
        self.send_with_audio(line, esc, None)
    }

    fn send_with_audio(&self, line: &str, esc: bool, audio: Option<&Sound>) -> Result<Option<Ending>, String> {
        let audio = audio.filter(|_| self.folders.read_voice_preferences().allow_remote_audio);
        let line = line.trim();
        let mut session = self.session();
        if self.stop.asked() {
            return Ok(Some(Ending::Stopped));
        }
        if let Some(result) = crate::fleet::command(line, session.mode(), &self.stop, &self.signals) {
            return result.map(Some);
        }
        let folder = self.folders.local.join("Notes");
        if crate::notes::opens_latest(line) {
            let (ending, message) = crate::notes::open_latest(&folder, session.mode(), |path| open::that_detached(path))?;
            self.signals.tell(Progress::LocalNote(message));
            return Ok(Some(ending));
        }
        if let Some(text) = crate::notes::append_latest_body(line) {
            let (ending, message) = crate::notes::append_latest(&folder, text, session.mode(), |path| open::that_detached(path))?;
            self.signals.tell(Progress::LocalNote(message));
            return Ok(Some(ending));
        }
        if let Some(text) = crate::notes::body(line) {
            let (ending, message) = crate::notes::create(&folder, text, session.mode(), |path| open::that_detached(path))?;
            self.signals.tell(Progress::LocalNote(message));
            return Ok(Some(ending));
        }
        // Why an `open` opened nothing.
        let mut unopened = None;
        match Written::read(line) {
            Written::Command(_) => {
                // The overlay shows where the pointer is going before anything moves.
                let mut aim = session.plan(line);
                // A place is one of a picture of the screen, and none was taken yet.
                if aim == Err(Error::NoFrame) {
                    aim = session.look(FRAME_WIDTH).and_then(|_| session.plan(line));
                }
                let aim = aim.map_err(|error| failed("a command by hand", &error))?;
                self.show(&aim);
                if self.stop.asked() {
                    return Ok(Some(Ending::Stopped));
                }
                match session.act(line) {
                    Ok(step) => {
                        log::write(&format!("by hand: {}", words::step(&step)));
                        self.took(&step);
                        return Ok(None);
                    }
                    // `open the report and print it` is a goal: nothing is installed by that name.
                    Err(Error::Open(error)) => unopened = Some(error.to_string()),
                    Err(error) => return Err(failed("a command by hand", &error)),
                }
            }
            // A slip of the hand is answered here: no picture of the screen is sent anywhere for it.
            Written::Mistyped(error) => return Err(error.to_string()),
            Written::Goal => {}
        }

        let saved = self.saved();
        let provider = saved.as_ref().map(|settings| settings.provider);
        let mut name = saved.as_ref().and_then(|settings| settings.model.clone());
        let model: Box<dyn Model> = match saved {
            // Nothing is counted as spent: a subscription has no price for one answer, and a model on
            // this computer has none at all.
            Some(settings) if settings.provider == Provider::ChatGpt => {
                Box::new(CodexModel::installed(settings.model).with_stop(self.stop.clone()))
            }
            Some(settings) if settings.provider == Provider::Ollama => {
                Box::new(OllamaModel::installed(settings.model.unwrap_or_default()).with_vision_mode(settings.vision_mode))
            }
            saved => {
                let config = config(saved.as_ref()).map_err(|missing| {
                    log::write(&format!("no goal was started: {}", words::reason(&missing)));
                    unopened.unwrap_or(missing)
                })?;
                name = Some(config.model.clone());
                let counter = self.counter();
                if config.is_realtime_vision() {
                    Box::new(RealtimeModel::over_websocket(config).with_spent(move |spent| counter.count(spent)))
                } else {
                    Box::new(ChatModel::over_http(config).with_spent(move |spent| counter.count(spent)))
                }
            }
        };
        log::write(&format!(
            "goal \"{}\", {:?}, through {}, model {}",
            words::goal(line),
            session.mode(),
            provider.map_or("the .env file".to_owned(), |provider| format!("{provider:?}")),
            name.as_deref().unwrap_or("the default"),
        ));
        let _working = Working::start(self);
        let mut agent = Agent::new(model)
            .with_stop(self.stop.clone())
            .with_said(self.said.clone())
            .with_consent(self.consent.clone());
        let mut last = Instant::now();
        let mut model_turn = 0;
        let mut model_turn_started = None;
        let mut model_first_delta = false;
        let on = |event: Event<'_>| {
            let now = Instant::now();
            let after = std::mem::replace(&mut last, now).elapsed();
            match &event {
                Event::Asking { turn } => {
                    model_turn = *turn;
                    model_turn_started = Some(now);
                    model_first_delta = false;
                }
                Event::Timing {
                    turn,
                    wait_ms,
                    capture_ms,
                    controls_ms,
                    model_ms,
                    mouse_moved,
                } => {
                    log::write(&format!(
                        "turn {turn} timing: wait {wait_ms} ms, capture {capture_ms} ms, controls {controls_ms} ms, model {model_ms} ms, mouse moved {mouse_moved}"
                    ));
                }
                Event::TextDelta(text) if !model_first_delta && !text.trim().is_empty() => {
                    if let Some(started) = model_turn_started {
                        log::write(&format!(
                            "turn {model_turn} first model text in {} ms",
                            started.elapsed().as_millis()
                        ));
                    }
                    model_first_delta = true;
                }
                Event::Replied => {
                    if let Some(started) = model_turn_started.take() {
                        log::write(&format!("turn {model_turn} completed in {} ms", started.elapsed().as_millis()));
                    }
                }
                _ => {}
            }
            if let Some(line) = log::event(&event, after) {
                log::write(&line);
            }
            match event {
                Event::Asking { turn } => self.signals.tell(Progress::Asking { turn, esc }),
                Event::Timing { .. } => {}
                Event::TextDelta(text) => self.signals.tell(Progress::TextDelta(text.to_owned())),
                Event::Aim(step) => self.show(step),
                Event::Step(step) => {
                    self.took(step);
                    if step.performed && matches!(step.command, Command::Ask { .. }) {
                        self.signals.send(Signal::Call);
                    }
                }
                Event::Problem { line, error } => self.signals.tell(Progress::Problem {
                    line: line.to_owned(),
                    message: error.to_string(),
                }),
                Event::Waiting => self.signals.tell(Progress::Waiting),
                Event::Approval { question, danger } => {
                    self.signals.tell(Progress::Approval {
                        id: question,
                        question: danger.question.clone(),
                    });
                    // Nothing goes on without an answer, so the question is put where it is seen.
                    self.signals.send(Signal::Raise);
                    self.signals.send(Signal::Call);
                }
                Event::Replied => self.signals.tell(Progress::Replied),
                Event::Retrying => self.signals.tell(Progress::Retrying),
                Event::Redirected => self.signals.tell(Progress::Redirected),
                Event::Answered { .. } => {}
            }
        };
        // Without this the panel would never hear how a run ended that broke.
        let ending = catch_unwind(AssertUnwindSafe(|| agent.run_dispatched_with_audio(&mut session, line, audio, on)))
            .map_err(|_| GOAL_BROKE.to_owned())?;
        log::write(&log::ending(&ending));
        ending.map(Some).map_err(|error| error.to_string())
    }

    /// Opens the microphone, which stays open until it is closed. It is refused when what it hears
    /// could not be written down, so nobody speaks for nothing. False when all that is missing is the
    /// voice file.
    fn listen(
        &self,
        languages: &[String],
        language: Option<&str>,
        microphone: Option<&Microphone>,
        recording: Recording,
    ) -> Result<bool, String> {
        let voice_preferences = recording.preferences;
        let realtime_audio = voice_preferences.allow_remote_audio && self.realtime_audio_selected();
        let remote_audio_allowed = recording.remote_audio_allowed.clone();
        let Some(mut write) = self.writer(languages, language, remote_audio_allowed.clone())? else {
            return Ok(false);
        };
        if !recording.open.load(Ordering::Acquire) {
            recording.tell(Progress::PushToTalkStopped);
            return Ok(true);
        }
        let listening = Listening::start_with_device(microphone).map_err(|error| {
            let error = error.to_string();
            log::write(&format!("the microphone failed: {}", words::reason(&error)));
            error
        })?;
        let health = listening.health();
        log::write(&format!(
            "microphone capture started: device {:?}, {} Hz, {} channels, {}",
            health.device, health.rate, health.channels, health.format
        ));
        let open = recording.open.clone();
        let ptt = recording.ptt;
        let speaking = recording.speaking.clone();
        let remote_audio_allowed = recording.remote_audio_allowed.clone();
        let signals = recording;
        // The microphone is read by a thread of its own, and closed when that thread ends.
        thread::spawn(move || {
            if ptt {
                let started = Instant::now();
                let mut samples = Vec::new();
                while open.load(Ordering::Relaxed) && started.elapsed() < PUSH_TO_TALK_LIMIT {
                    thread::sleep(HEARD_EVERY);
                    let sound = listening.take();
                    if let Some(error) = listening.error() {
                        signals.tell(Progress::MicrophoneFailed(error));
                        break;
                    }
                    signals.tell(Progress::Level(levels(&sound)));
                    samples.extend_from_slice(sound.samples());
                }
                if started.elapsed() >= PUSH_TO_TALK_LIMIT {
                    open.store(false, Ordering::Relaxed);
                }
                let tail = listening.finish();
                samples.extend_from_slice(tail.samples());
                let recording = Sound::new(tail.rate(), samples);
                if !recording.too_short() {
                    signals.tell(Progress::Writing);
                    match write(&recording, SpeechPurpose::Transcript) {
                        Ok(words) => signals.tell(Progress::PushToTalkHeard(words)),
                        Err(message) => signals.tell(Progress::Unheard(message)),
                    }
                }
                signals.tell(Progress::PushToTalkStopped);
                return;
            }
            let mut phrases = Phrases::with_settings(voice_preferences.activity);
            let interrupt_settings = opendive_core::PhraseSettings {
                pause: opendive_core::PhrasePause::Short,
                ..voice_preferences.activity
            };
            let mut interruptions = Phrases::with_settings(interrupt_settings);
            let started = Instant::now();
            let mut sounded = false;
            let mut warned_no_sound = false;
            while open.load(Ordering::Acquire) {
                thread::sleep(HEARD_EVERY);
                if !open.load(Ordering::Acquire) {
                    break;
                }
                let sound = listening.take();
                if let Some(error) = listening.error() {
                    log::write(&format!("the microphone stream failed: {}", words::reason(&error)));
                    signals.tell(Progress::MicrophoneFailed(error));
                    break;
                }
                // Keep the entire overlapping phrase in a separate detector, including its
                // tail after playback ends. No transcript, approval or remote STT on this path.
                if speaking.overlapped() || interruptions.speaking() {
                    phrases = Phrases::with_settings(voice_preferences.activity);
                    for phrase in interruptions.hear(&sound) {
                        if open.load(Ordering::Acquire)
                            && let Ok(words) = write(&phrase, SpeechPurpose::LocalStopOnly)
                            && crate::panel::voice_stop(&words)
                        {
                            signals.tell(Progress::VoiceStop);
                        }
                    }
                    continue;
                }
                if sound.samples().iter().any(|&sample| sample != 0) {
                    if !sounded {
                        sounded = true;
                        signals.tell(Progress::SoundDetected);
                    }
                } else if !sounded && !warned_no_sound && started.elapsed() >= NO_SOUND_FOR {
                    warned_no_sound = true;
                    let health = listening.health();
                    log::write(&format!(
                        "the microphone gave no sound yet; device {:?}, {} Hz, {} channels, {}; {} callbacks, {} sample values, {} nonzero",
                        health.device,
                        health.rate,
                        health.channels,
                        health.format,
                        health.callbacks,
                        health.sample_values,
                        health.nonzero_values
                    ));
                    signals.tell(Progress::NoSound {
                        callbacks: health.callbacks,
                        nonzero_values: health.nonzero_values,
                    });
                }
                signals.tell(Progress::Level(levels(&sound)));
                for phrase in phrases.hear(&sound) {
                    if !open.load(Ordering::Acquire) {
                        break;
                    }
                    let audio_ms = phrase.samples().len() as u64 * 1_000 / u64::from(phrase.rate().max(1));
                    log::write(&format!("voice phrase ready: {audio_ms} ms audio"));
                    signals.tell(Progress::Writing);
                    match write(&phrase, SpeechPurpose::Transcript) {
                        Ok(words) if realtime_audio && remote_audio_allowed.load(Ordering::Acquire) => {
                            signals.tell(Progress::HeardAudio { words, audio: phrase })
                        }
                        Ok(words) => signals.tell(Progress::Heard(words)),
                        Err(message) => signals.tell(Progress::Unheard(message)),
                    }
                }
            }
        });
        Ok(true)
    }

    /// What writes down what is said: the provider's speech model or, where there is none, the one on
    /// this computer. A key lying elsewhere is not used for it without being asked. Nothing when the
    /// one on this computer is needed and has not been downloaded.
    fn writer(
        &self,
        languages: &[String],
        language: Option<&str>,
        remote_audio_allowed: Arc<AtomicBool>,
    ) -> Result<Option<Writer>, String> {
        // A Whisper server on this computer, when one is named: the sound never leaves this
        // computer to reach it, so it is asked before any remote speech is considered, and
        // like the Whisper on this computer it needs no key. Unnamed, it is off, and nothing
        // here changes.
        if let Some(local) = LocalWhisper::from_env(|name| std::env::var(name).ok(), language) {
            return match local {
                Ok(local) => Ok(Some(Box::new(move |sound, _purpose| {
                    local.words(sound).map_err(|error| failed("writing down speech", &error.into()))
                }))),
                Err(error) => Err(failed("writing down speech", &error.into())),
            };
        }
        let saved = self.saved();
        if let Some(Provider::ChatGpt | Provider::Ollama) = saved.as_ref().map(|settings| settings.provider) {
            return Ok(self.own_writer(languages, language));
        }
        let realtime_audio_selected = config(saved.as_ref()).is_ok_and(|settings| settings.is_realtime_vision());
        if !use_remote_speech(remote_audio_allowed.load(Ordering::Acquire), realtime_audio_selected) {
            return Ok(self.own_writer(languages, language));
        }
        let unheard = |error: ModelError| failed("writing down speech", &error.into());
        let checked = Instant::now();
        let model = SpeechModel::over_http(config(saved.as_ref())?)
            .map(|model| model.with_language(language))
            .and_then(|model| model.check().map(|()| model));
        log::write(&format!("speech provider check took {} ms", checked.elapsed().as_millis()));
        match model {
            Ok(model) => {
                let counter = self.counter();
                let model = model.with_spent(move |spent| counter.count(spent));
                let mut fallback = std::sync::OnceLock::new();
                let fallback_path = self.folders.voice();
                let fallback_languages = languages.to_vec();
                let fallback_language = language.map(str::to_owned);
                let remote_audio_allowed = remote_audio_allowed.clone();
                Ok(Some(Box::new(move |sound, purpose| {
                    let mut local = || {
                        fallback.get_or_init(|| local_writer(fallback_path.clone(), fallback_languages.clone(), fallback_language.clone()));
                        fallback.get_mut().and_then(Option::as_mut).map(|writer| writer(sound, purpose))
                    };
                    if purpose == SpeechPurpose::LocalStopOnly {
                        return local().unwrap_or_else(|| Ok(String::new()));
                    }
                    if !remote_audio_allowed.load(Ordering::Acquire) {
                        return local().unwrap_or_else(|| Err("Remote speech is disabled and local Whisper is unavailable.".to_owned()));
                    }
                    let started = Instant::now();
                    match model.words(sound) {
                        Ok(words) => {
                            log::write(&format!(
                                "remote speech transcription took {} ms ({} characters)",
                                started.elapsed().as_millis(),
                                words.chars().count()
                            ));
                            Ok(words)
                        }
                        Err(error) => {
                            log::write(&format!(
                                "remote speech transcription failed after {} ms; trying local Whisper",
                                started.elapsed().as_millis()
                            ));
                            local().unwrap_or_else(|| Err(unheard(error)))
                        }
                    }
                })))
            }
            // A server of the person's own that has no speech, or none that was named.
            Err(ModelError::NoVoice(_) | ModelError::NotSetUp(_)) => {
                log::write("speech provider has no transcription model; using local Whisper");
                Ok(self.own_writer(languages, language))
            }
            Err(error) => {
                log::write("speech provider unavailable; using local Whisper");
                match self.own_writer(languages, language) {
                    Some(writer) => Ok(Some(writer)),
                    None => Err(unheard(error)),
                }
            }
        }
    }

    fn realtime_audio_selected(&self) -> bool {
        config(self.saved().as_ref()).is_ok_and(|settings| settings.is_realtime_vision())
    }

    /// The speech model on this computer. Nothing when it has not been downloaded: a file that
    /// cannot be read is as good as none, and downloading it again mends it.
    fn own_writer(&self, languages: &[String], language: Option<&str>) -> Option<Writer> {
        local_writer(self.folders.voice(), languages.to_vec(), language.map(str::to_owned))
    }

    /// Downloads the voice file. False when it was cancelled.
    fn get_voice(&self, cancelled: &AtomicBool) -> Result<bool, String> {
        download::download(&download::Web::default(), &self.folders.voice(), cancelled, |came| {
            // What is still on its way after a cancel is not for the panel.
            if !cancelled.load(Ordering::Relaxed) {
                self.signals.tell(Progress::Fetching(came * 100 / download::LENGTH));
            }
        })
        .map_err(|error| {
            let error = error.to_string();
            log::write(&format!("the voice download failed: {}", words::reason(&error)));
            error
        })
    }

    /// What counts what answers cost, from the thread the answer came on.
    fn counter(&self) -> Counter {
        Counter {
            file: self.folders.spent(),
            signals: self.signals.clone(),
            counting: self.counting.clone(),
        }
    }

    /// A step that was carried out, or in dry-run only shown.
    fn took(&self, step: &Step) {
        if step.performed {
            self.show(step);
        }
        self.signals.tell(Progress::Step(step.clone()));
    }

    /// A step is carried out whether or not the overlay could draw it.
    fn show(&self, step: &Step) {
        self.signals.send(Signal::Step(step.clone()));
    }
}

/// Adds what an answer cost to the total, and tells the panel both.
#[derive(Clone)]
pub(crate) struct Counter {
    file: PathBuf,
    signals: Signals,
    counting: Arc<Mutex<()>>,
}

impl Counter {
    pub(crate) fn count(&self, spent: Spent) {
        let _counting = locked(&self.counting);
        let mut total = Spent::read(&self.file);
        total += spent;
        // A total that cannot be kept must not end the goal it was spent on.
        let _ = total.save(&self.file);
        self.signals.tell(Progress::Spent { spent, total });
    }
}

/// A goal being worked on, for as long as this lives, however the goal ends.
struct Working<'a>(&'a Desk);

impl<'a> Working<'a> {
    fn start(desk: &'a Desk) -> Self {
        desk.working.store(true, Ordering::Relaxed);
        desk.signals.send(Signal::Working(true));
        Self(desk)
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.working.store(false, Ordering::Relaxed);
        self.0.signals.send(Signal::Working(false));
    }
}

/// The setup for a server that takes the chat API: what was saved in the app or, with nothing saved,
/// the environment, which a `.env` file fills.
fn config(saved: Option<&Settings>) -> Result<Config, String> {
    let config = match saved {
        Some(settings) => Config::from_settings(settings),
        None => Config::from_process(),
    }
    .map_err(|error| error.to_string())?;
    log::hide(config.key().unwrap_or_default());
    Ok(config)
}

/// Writes down why something other than a goal failed, and words it for the person.
fn failed(what: &str, error: &Error) -> String {
    log::write(&format!("{what} failed: {}", words::error(error)));
    error.to_string()
}

/// Starts the log in its folder, with what it takes to read it.
pub fn start_log(folders: &Folders) {
    log::start(
        &folders.logs(),
        &format!("opendive {} on {}", env!("CARGO_PKG_VERSION"), opendive_platform::system()),
    );
}

/// How loud each twentieth of a second of `sound` was, from 0 to 1, as the ear hears it: from about
/// a whisper across the room to a voice close by.
fn levels(sound: &Sound) -> Vec<f32> {
    let piece = (sound.rate() as usize / 20).max(1);
    sound
        .samples()
        .chunks(piece)
        .map(|piece| {
            let power = piece.iter().map(|&sample| (f32::from(sample) / 32768.).powi(2)).sum::<f32>() / piece.len() as f32;
            let decibels = 10. * power.max(1e-10).log10();
            ((decibels + 55.) / 45.).clamp(0., 1.)
        })
        .collect()
}
