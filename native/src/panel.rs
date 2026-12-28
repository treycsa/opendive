//! The whole window, as a person sees it: a picture of the screen, what was done on it, and one box
//! to ask for the next thing. Here is only what it shows and what it does when pressed; the drawing
//! is in [`crate::ui`].

use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use opendive_core::roundtable::{ROUNDTABLE_DEFAULT_AGENT_TURNS, ROUNDTABLE_MAX_AGENT_TURNS};
use opendive_core::{Command, Ending, Mode, Point, Spot, Step};

use crate::cursor_speed::CursorSpeedSetting;
use crate::desktop::{
    Desktop, Message, NoiseFilter, Opening, PhrasePause, Progress, Shot, SpeechSpeed, SpeechThreshold, Spent, VoicePreferences, message_of,
};
use crate::microphone::MicrophoneSetting;
use crate::model_settings::{Done, ModelSettings};
use crate::shortcut::{KeyPress, PushToTalkSetting, ShortcutSetting};
use crate::spent::spent_text;
use crate::steps::{step_place, step_title};
use crate::voice_language::VoiceLanguageSetting;

/// What each mode does, in one line.
pub fn mode_about(mode: Mode) -> &'static str {
    match mode {
        Mode::DryRun => "Dry-run shows each step without doing it.",
        Mode::Drive => "Drive uses your real mouse and keyboard.",
    }
}

/// What a run that ended without finishing leaves in the list. A run that finished has said so itself.
fn ending_note(ending: &Ending) -> &'static str {
    match ending {
        Ending::Stopped => "Stopped",
        Ending::OutOfTurns => "Stopped: ran out of steps before finishing",
        Ending::Done { .. } | Ending::Shown => "",
    }
}

/// Whether the words are a plain yes, and nothing more.
pub fn is_yes(words: &str) -> bool {
    let words = words.trim().to_lowercase();
    let words = words.strip_suffix(['.', '!']).unwrap_or(&words);
    matches!(words, "yes" | "yeah" | "yep" | "ok" | "okay")
}

fn is_no(words: &str) -> bool {
    let words = words.trim().to_lowercase();
    let words = words.strip_suffix(['.', '!']).unwrap_or(&words);
    matches!(words, "no" | "nope")
}

fn spoken_command(words: &str) -> String {
    words
        .split(|c: char| c.is_whitespace() || ",.!?".contains(c))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn stop_listen_in_camera_command(words: &str) -> bool {
    matches!(
        spoken_command(words).as_str(),
        "stop sharing camera with listen in"
            | "stop sharing my camera with listen in"
            | "stop sharing camera with the room"
            | "stop sharing my camera with the room"
            | "stop listen in camera sharing"
            | "stop camera sharing in listen in"
            | "stop room camera feed"
    )
}

fn split_roundtable_camera_request(words: &str) -> (String, bool) {
    let lower = words.to_ascii_lowercase();
    for marker in [
        "share my camera with the room",
        "share one camera still with the room",
        "share camera with the room",
        "include my camera in the room",
        "include one camera still",
        "with my camera",
        "using my camera",
    ] {
        let Some(start) = lower.find(marker) else { continue };
        let before = words[..start].trim_end();
        let before = if before.to_ascii_lowercase().ends_with(" and") {
            &before[..before.len() - 4]
        } else {
            before
        }
        .trim_end();
        let after = words[start + marker.len()..].trim_start();
        let clean = [before, after]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .trim_end_matches(|character: char| ",.!?".contains(character))
            .trim()
            .to_owned();
        return (clean, true);
    }
    (words.to_owned(), false)
}

fn roundtable_topic(words: &str) -> Option<(&str, Option<u8>, Option<SpeechSpeed>, bool)> {
    let mut words = words.trim().trim_end_matches(|character: char| ",.!?".contains(character)).trim();
    let mut speed = None;
    for (suffix, value) in [
        (" at normal speed", SpeechSpeed::Normal),
        (" at 1x speed", SpeechSpeed::Normal),
        (" at 1x", SpeechSpeed::Normal),
        (" at one x speed", SpeechSpeed::Normal),
        (" at 1.5x speed", SpeechSpeed::Fast),
        (" at 1.5x", SpeechSpeed::Fast),
        (" at 1 5x speed", SpeechSpeed::Fast),
        (" at one point five x speed", SpeechSpeed::Fast),
        (" at 2x playback", SpeechSpeed::Double),
        (" at double playback", SpeechSpeed::Double),
        (" at 2x speed", SpeechSpeed::Double),
        (" at 2x", SpeechSpeed::Double),
        (" at two x speed", SpeechSpeed::Double),
        (" at double speed", SpeechSpeed::Double),
        (" at twice speed", SpeechSpeed::Double),
    ] {
        if words.to_ascii_lowercase().ends_with(suffix) {
            words = words[..words.len() - suffix.len()].trim_end();
            speed = Some(value);
            break;
        }
    }
    let lower = words.to_ascii_lowercase();
    [
        "have all agents debate about ",
        "have all models and agents debate about ",
        "let all models and agents debate about ",
        "let all agents debate about ",
        "have all available agents and subagents discuss ",
        "let all available agents and subagents discuss ",
        "have all available agents and subagents talk to each other about ",
        "let all available agents and subagents talk to each other about ",
        "have all available agents and subagents argue about ",
        "let all available agents and subagents argue about ",
        "let all available agents and subagents debate about ",
        "let all available agents and subagents debate ",
        "have all available agents and subagents debate about ",
        "have all available agents and subagents debate ",
        "have all agents and subagents debate about ",
        "have all agents and subagents debate ",
        "let all agents and subagents debate about ",
        "have all ais and subagents debate about ",
        "have all ais, agents, and subagents debate about ",
        "have all the ais, agents and sub agents debate about ",
        "have all the ais, agents and subagents debate about ",
        "have all the ais, agents and subagents debate ",
        "have all ais, agents and sub agents debate about ",
        "have all ais, agents and subagents debate about ",
        "let all ais, agents and subagents debate about ",
        "let all ais, agents, and subagents debate about ",
        "let all ais and subagents debate about ",
        "have all ais and agents debate about ",
        "let all ais and agents debate about ",
        "have all agents talk to each other about ",
        "let all agents talk to each other about ",
        "have all models and agents talk to each other about ",
        "let all models and agents talk to each other about ",
        "have all ais and subagents talk to each other about ",
        "have all ais, agents, and subagents talk to each other about ",
        "have all the ais, agents and sub agents talk to each other about ",
        "have all the ais, agents and subagents talk to each other about ",
        "have all ais, agents and sub agents talk to each other about ",
        "have all ais, agents and subagents talk to each other about ",
        "let all ais, agents and subagents talk to each other about ",
        "let all ais, agents, and subagents talk to each other about ",
        "let all ais and subagents talk to each other about ",
        "have all agents discuss ",
        "let all agents discuss ",
        "have all models and agents discuss ",
        "let all models and agents discuss ",
        "have all ais and subagents discuss ",
        "have all ais, agents, and subagents discuss ",
        "have all the ais, agents and sub agents discuss ",
        "have all the ais, agents and subagents discuss ",
        "have all ais, agents and sub agents discuss ",
        "have all ais, agents and subagents discuss ",
        "let all ais, agents and subagents discuss ",
        "let all ais, agents, and subagents discuss ",
        "let all ais and subagents discuss ",
        "have all agents argue about ",
        "let all agents argue about ",
        "have all models and agents argue about ",
        "let all models and agents argue about ",
        "have all ais and subagents argue about ",
        "have all ais, agents, and subagents argue about ",
        "have all the ais, agents and sub agents argue about ",
        "have all the ais, agents and subagents argue about ",
        "have all ais, agents and sub agents argue about ",
        "have all ais, agents and subagents argue about ",
        "let all ais, agents and subagents argue about ",
        "let all ais, agents, and subagents argue about ",
        "let all ais and subagents argue about ",
        "start a live conversation between all agents about ",
        "start a live conversation between all ais and subagents about ",
        "start a live conversation between all ais, agents, and subagents about ",
        "start a live conversation between all the ais, agents and sub agents about ",
        "start a live conversation between all the ais, agents and subagents about ",
        "start a live conversation between all ais, agents and sub agents about ",
        "start a live conversation between all ais, agents and subagents about ",
        "start a live agent debate about ",
        "start agent debate about ",
        "start debate about ",
        "start agent listen in about ",
        "start live roundtable about ",
        "start roundtable about ",
        "start listen in about ",
    ]
    .into_iter()
    .find_map(|prefix| {
        if !lower.starts_with(prefix) {
            return None;
        }
        let topic = words.get(prefix.len()..)?.trim();
        if topic.is_empty() {
            return None;
        }
        let include_configured_models = prefix.starts_with("have all ")
            || prefix.starts_with("let all ")
            || prefix.starts_with("start a live conversation between all ");
        let lower_topic = topic.to_ascii_lowercase();
        let Some(index) = lower_topic.rfind(" for ") else {
            return Some((topic, Some(ROUNDTABLE_DEFAULT_AGENT_TURNS), speed, include_configured_models));
        };
        let count = topic[index + 5..].trim().to_ascii_lowercase();
        let Some(count) = count
            .strip_suffix(" replies each")
            .or_else(|| count.strip_suffix(" replies"))
            .or_else(|| count.strip_suffix(" rounds"))
            .or_else(|| count.strip_suffix(" round"))
        else {
            return Some((topic, Some(ROUNDTABLE_DEFAULT_AGENT_TURNS), speed, include_configured_models));
        };
        let topic = topic[..index]
            .trim()
            .trim_end_matches(|character: char| ",.!?".contains(character))
            .trim();
        (!topic.is_empty()).then_some((topic, roundtable_count(count), speed, include_configured_models))
    })
}

fn listen_in_command(words: &str) -> bool {
    matches!(
        spoken_command(words).as_str(),
        "listen in"
            | "start listen in"
            | "start agent listen in"
            | "listen to all agents"
            | "listen in on all agents"
            | "start listen in on all agents"
            | "start live listen in"
    )
}

fn roundtable_count(value: &str) -> Option<u8> {
    let value = value.trim();
    match value {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        _ => value
            .parse::<u8>()
            .ok()
            .filter(|count| (1..=ROUNDTABLE_MAX_AGENT_TURNS).contains(count)),
    }
}

fn speech_speed_command(words: &str) -> Option<SpeechSpeed> {
    match spoken_command(words).as_str() {
        "set speech speed to normal"
        | "set speech speed to 1x"
        | "set spoken speed to normal"
        | "speak at normal speed"
        | "talk at normal speed" => Some(SpeechSpeed::Normal),
        "set speech speed to 1.5x"
        | "set speech speed to 1 5x"
        | "set speech speed to one point five x"
        | "set spoken speed to 1.5x"
        | "set spoken speed to 1 5x"
        | "speak at 1.5x"
        | "speak at 1 5x"
        | "talk at 1.5x"
        | "talk at 1 5x" => Some(SpeechSpeed::Fast),
        "set speech speed to 2x"
        | "set speech speed to two x"
        | "set spoken speed to 2x"
        | "speak at 2x"
        | "talk at 2x"
        | "double speech speed" => Some(SpeechSpeed::Double),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ListenInVoiceCommand {
    List,
    Assign { identity: String, voice_slot: u8 },
}

const LISTEN_IN_VOICE_NAMES: [&str; 5] = ["Default", "Talia", "Elara", "Alicia", "Maisie"];

fn listen_in_voice_command(words: &str) -> Option<ListenInVoiceCommand> {
    let command = spoken_command(words);
    if matches!(
        command.as_str(),
        "list listen in voices" | "show listen in voices" | "what voices are available for listen in"
    ) {
        return Some(ListenInVoiceCommand::List);
    }

    let words = words.trim();
    let prefix_len = ["set listen in voice for ", "set listen-in voice for ", "set voice for "]
        .into_iter()
        .find(|prefix| words.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix)))?
        .len();
    let rest = words.get(prefix_len..)?;
    let split = rest.to_ascii_lowercase().rfind(" to ")?;
    let identity = rest[..split].trim().trim_matches(['\"', '\'']).trim();
    if identity.is_empty() || identity.chars().any(char::is_control) {
        return None;
    }
    let voice = spoken_command(&rest[split + 4..]);
    let voice_slot = match voice.as_str() {
        "default" | "default voice" | "configured default" | "configured default voice" => 0,
        "talia" => 1,
        "elara" => 2,
        "alicia" => 3,
        "maisie" => 4,
        _ => return None,
    };
    Some(ListenInVoiceCommand::Assign {
        identity: identity.to_owned(),
        voice_slot,
    })
}

fn listen_in_voice_label(voice_slot: u8) -> &'static str {
    LISTEN_IN_VOICE_NAMES[usize::from(voice_slot).min(LISTEN_IN_VOICE_NAMES.len() - 1)]
}

fn camera_model_sharing_command(words: &str) -> Option<bool> {
    match spoken_command(words).as_str() {
        "share camera with the current model"
        | "share camera with current model"
        | "send camera to the current model"
        | "send camera to current model"
        | "include camera in model requests" => Some(true),
        "stop sharing camera with the model"
        | "stop sharing camera with model"
        | "stop sending camera to the model"
        | "stop sending camera to model"
        | "stop camera model sharing"
        | "disable camera model sharing" => Some(false),
        _ => None,
    }
}

fn speech_speed_label(speed: SpeechSpeed) -> &'static str {
    match speed {
        SpeechSpeed::Normal => "1×",
        SpeechSpeed::Fast => "1.5×",
        SpeechSpeed::Double => "2×",
    }
}

fn roster_names(values: &[String]) -> String {
    const VISIBLE: usize = 6;
    let shown = values.iter().take(VISIBLE).cloned().collect::<Vec<_>>();
    let rest = values.len().saturating_sub(shown.len());
    let summary = if shown.is_empty() { "none".to_owned() } else { shown.join(", ") };
    if rest == 0 {
        summary
    } else {
        format!("{summary}, and {rest} more")
    }
}

fn listen_in_roster_update(connected: &[String], observed: &[String], models: &[String]) -> String {
    format!(
        "Connected MCP clients (self-reported names; presence only): {}. Participants who have posted: {}. Configured OpenDive model participants: {}.",
        roster_names(connected),
        roster_names(observed),
        roster_names(models)
    )
}

fn listen_in_connection_update(connected: &[String]) -> String {
    if connected.is_empty() {
        return "No MCP clients are connected yet. Each active agent host needs OpenDive MCP, and enrolled desktops must run the same version."
            .to_owned();
    }
    format!(
        "MCP clients connected: {}. This confirms the MCP server is present, not that an AI is responding.",
        roster_names(connected)
    )
}

pub(crate) fn voice_stop(words: &str) -> bool {
    matches!(
        spoken_command(words).as_str(),
        "stop" | "stop now" | "please stop" | "stop please" | "stop stop" | "cancel" | "cancel task" | "stop the task"
    )
}

fn microphone_check(words: &str) -> bool {
    matches!(
        spoken_command(words).as_str(),
        "mic check" | "microphone check" | "can you hear me" | "testing can you hear me" | "testing testing can you hear me"
    )
}

/// Removes formatting and URLs, and keeps spoken summaries short enough to stay responsive.
fn spoken_text(text: &str) -> String {
    let mut spoken = String::new();
    for word in text
        .split_whitespace()
        .filter(|word| !word.starts_with("http://") && !word.starts_with("https://"))
    {
        if !spoken.is_empty() {
            spoken.push(' ');
        }
        spoken.extend(word.chars().filter(|character| !matches!(character, '*' | '_' | '`' | '#')));
        if spoken.chars().count() >= 500 {
            break;
        }
    }
    spoken.chars().take(500).collect()
}

/// Said when a yes to a risky step was only heard.
pub const PRESS_YES: &str = "Say yes to approve it.";

/// Said in the list once the voice file is here.
pub const VOICE_READY: &str = "Listening hands-free. Say something; press M to mute.";

const EMPTY_TRANSCRIPT: &str = "I heard audio, but didn't catch any words. I'm still listening.";

/// One line of the list: a step, a question asked before a risky step, a note about the run, what
/// the person said, or what a goal cost.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Step(Step),
    /// What is about to happen, whole: it is what the person says yes to.
    Asked(String),
    /// Such as a line that was skipped, with why under it, or that the run was stopped.
    Note {
        text: String,
        about: Option<String>,
    },
    /// The person's own words, at the start or while the goal was worked on.
    Said(String),
    /// Provisional model output, removed once the complete answer has been received.
    Draft(String),
    /// A provisional Listen In model reply tied to its stable turn id while other rows arrive.
    AgentDraft {
        turn_id: String,
        identity: String,
        text: String,
        stopped: bool,
    },
    Spent(String),
}

impl Entry {
    /// The line's words, as they read from left to right.
    pub fn text(&self) -> String {
        match self {
            Self::Step(step) => {
                let mut parts = vec![step_title(&step.command)];
                let place = step_place(step);
                if !place.is_empty() {
                    parts.push(place);
                }
                if !is_spoken(&step.command) {
                    parts.push(if step.performed { "Done" } else { "Shown" }.to_owned());
                }
                parts.join(" ")
            }
            Self::Asked(text) | Self::Said(text) | Self::Spent(text) => text.clone(),
            Self::Draft(text) => format!("Model: {text}"),
            Self::AgentDraft {
                identity, text, stopped, ..
            } => format!(
                "{identity}: {text}{}",
                if *stopped { " (reply stopped before it was posted)" } else { "" }
            ),
            Self::Note { text, about: None } => text.clone(),
            Self::Note { text, about: Some(about) } => format!("{text} {about}"),
        }
    }
}

/// Words for the person, shown whole. They are neither done to the screen nor only shown.
pub fn is_spoken(command: &Command) -> bool {
    matches!(command, Command::Done { .. } | Command::Ask { .. })
}

/// The microphone: closed, open and waiting for something to be said, or open while what was said
/// is written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    Off,
    Listening,
    Writing,
}

/// The voice file is missing: the person is asked whether to download it, or it is how far that is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Asked,
    Fetching(usize),
}

/// What is shown in place of everything under the title bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Settings,
    Model,
}

/// The quick answers to what the goal waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The goal asked something. Anything else is written in the box.
    Question,
    /// A risky step waits for a yes. Anything else is a no.
    Approval(u64),
}

impl Answer {
    pub fn hint(self) -> &'static str {
        match self {
            Self::Question => "Or type an answer.",
            Self::Approval(_) => "Or tell it what to do instead.",
        }
    }
}

/// The settings: one row each. One that takes more than a row, as the model does, has a page of its own.
pub struct SettingsView {
    pub microphone: MicrophoneSetting,
    pub voice_language: VoiceLanguageSetting,
    pub shortcut: ShortcutSetting,
    pub voice_preferences: VoicePreferences,
    pub voice_preferences_problem: String,
    /// Saved source-local camera preview approvals.
    pub camera_auto_approval_count: usize,
    pub push_to_talk: PushToTalkSetting,
    pub cursor_speed: CursorSpeedSetting,
    /// Local Chrome companion pairing state, when available on this desktop.
    pub chrome_companion: Option<crate::desktop::ChromeCompanionStatus>,
    /// Whether the person is reviewing the effect of resetting the Chrome pairing.
    pub chrome_companion_reset_pending: bool,
    /// Displays that can be selected for screen pictures.
    pub displays: Vec<crate::desktop::Display>,
    /// Tailscale desktop candidates. Discovery does not imply pairing or authorization.
    pub mesh_candidates: Option<Result<Vec<crate::desktop::MeshCandidate>, String>>,
    /// The only Tailscale read currently pending for this settings view, if any.
    pub mesh_request_id: Option<u64>,
    pub fleet_rows: Option<Vec<String>>,
    /// Local AgentBus health; reading it does not claim or submit a task.
    pub agent_bus_status: Option<Result<crate::desktop::AgentBusStatus, String>>,
    /// The AgentBus status request currently pending for this settings view, if any.
    pub agent_bus_request_id: Option<u64>,
    /// The display used by new screen pictures.
    pub selected_display: Option<u32>,
    /// Why the display list could not be read.
    pub display_problem: String,
    /// Why the log could not be opened.
    pub log_problem: String,
}

impl SettingsView {
    /// Whether the display picker is useful: there is a choice, or the selected display vanished.
    pub fn shows_display_picker(&self) -> bool {
        self.displays.len() > 1
            || self
                .selected_display
                .is_some_and(|selected| !self.displays.iter().any(|display| display.id == selected))
    }
}

/// How many of the microphone's levels are kept to be drawn: the last few seconds.
pub const LEVELS: usize = 60;
const MODEL_INVITE_CONFIRM_WINDOW: Duration = Duration::from_secs(30);
const MODEL_INVITE_MAX_WAIT: Duration = Duration::from_secs(90);
const MODEL_INVITE_DISCLOSURE: &str = "Starting with configured models will send the topic and public room messages to selected providers on enrolled nodes. Some providers may be remote. No microphone, camera, or screen data goes to those models. After reading this disclosure, type no to cancel. To start without configured models or invite configured models, wait until this message finishes; within 30 seconds, say or type MCP only, or say start with configured models or type yes.";
const CAMERA_ROUNDTABLE_DISCLOSURE: &str = "This room will share its topic and public messages with configured models on enrolled nodes if you invite them; their providers may be remote. Separately, one latest camera still may accompany each configured model reply on this computer, and active MCP clients on this computer may request a still. An MCP client may send or retain an image under its own provider settings. Camera images are not written to the OpenDive room transcript, and no microphone or screen data is shared. Replies become public room messages. Once a provider or MCP client receives data, OpenDive cannot recall it. Type no to cancel. After this disclosure finishes, say or type MCP only to start without configured models, or say start with configured models or type yes to invite them.";

struct PendingModelInvite {
    topic: String,
    max_agent_turns: u8,
    include_camera: bool,
    speech_ticket: Option<u64>,
    disclosure_finished_at: Option<Instant>,
    expires_at: Instant,
}

pub struct Panel {
    desktop: Rc<dyn Desktop>,
    mac: bool,
    mode: Mode,
    model: String,
    shot: Option<Shot>,
    looking: bool,
    entries: Vec<Entry>,
    aim: Option<Spot>,
    line: String,
    busy: bool,
    /// A goal is with the model: it is being asked, or its commands are being carried out.
    working: bool,
    asking: bool,
    /// The person has the mouse, and the goal waits until they have let go of it.
    waiting: bool,
    /// The goal has asked something, and waits until something is said back.
    asked: bool,
    /// The risky step that waits for a yes, by the number of its question.
    approval: Option<u64>,
    /// Whether the Esc key will stop the goal being worked on. Another program may hold that key.
    esc_stops: bool,
    stopping: bool,
    /// What the goal being worked on has cost so far.
    spent: Spent,
    error: String,
    voice: Voice,
    /// A normally muted companion listens locally only for this camera session's decision or stop.
    camera_command_listening: bool,
    /// Avoid repeating the same spoken warning for every empty phrase in a noisy room.
    empty_transcript_reported: bool,
    mute_available: bool,
    announced_voice_ready: bool,
    /// Whether recognized speech is staged for review instead of sent right away.
    review_transcript: bool,
    awaiting_note: bool,
    awaiting_note_append: bool,
    /// How loud the microphone was lately, oldest first, while it is open.
    levels: VecDeque<f32>,
    offer: Option<Offer>,
    /// What is shown in place of everything under the title bar: the last of these. Back leaves the
    /// one before it.
    pages: Vec<Page>,
    settings: Option<SettingsView>,
    model_settings: Option<ModelSettings>,
    /// The version that came after this one, when the website says one did.
    newer: String,
    /// The download of the voice file is waited for. One that was cancelled no longer is.
    getting: bool,
    /// What was sent, until it ends.
    sent: Option<String>,
    /// The goal that was sent, until the model is first asked about it: then it goes into the list.
    goal: String,
    /// Where the newest step pointed, to be marked once a dry-run has ended.
    last_spot: Option<Spot>,
    /// What the goal has cost, and everything spent.
    cost_goal: Spent,
    cost_total: Spent,
    /// A picture is taken for the mark of a dry-run that ended: it goes on that picture.
    aim_after_look: Option<Spot>,
    /// How many times the cursor was put in the box: the window puts it there when this grows.
    focus: u64,
    mesh_next_request_id: u64,
    mesh_active_request_id: Option<u64>,
    agent_bus_next_request_id: u64,
    agent_bus_active_request_id: Option<u64>,
    pending_invite: Option<crate::fleet::Invitation>,
    current_invite: Option<crate::fleet::Invitation>,
    pub fleet_targets: Vec<crate::fleet::Target>,
    pending_camera: Option<crate::fleet::CameraInvite>,
    camera: Option<crate::fleet::CameraSession>,
    fleet_request: u64,
    fleet_checking: bool,
    /// Live, user-started audio for updates emitted by actual OpenDive runs.
    listen_in_active: bool,
    /// A configured-model room waits here until the user confirms provider disclosure.
    pending_model_invite: Option<PendingModelInvite>,
    /// Pauses live update audio without ending an active fleet or desktop run.
    listen_in_muted: bool,
    /// Last roster announced during the current room, for change-only voice and transcript updates.
    listen_in_roster: Option<(Vec<String>, Vec<String>, Vec<String>)>,
    /// Entry rows that are currently receiving transient model reply deltas.
    live_agent_streams: HashSet<String>,
    /// A single note per live turn when its bounded speech queue reaches capacity.
    stream_speech_queue_full: HashSet<String>,
}

fn handle_agent_message(panel: &mut Panel, id: String, identity: String, text: String, stream_turn: Option<String>) {
    if let Some(turn_id) = stream_turn.as_ref() {
        panel.live_agent_streams.remove(turn_id);
        panel.stream_speech_queue_full.remove(turn_id);
    }
    if panel.listen_in_active && !panel.listen_in_muted && stream_turn.is_none() {
        let speed = panel.desktop.voice_preferences().speech_speed;
        if !panel.desktop.speak_agent_message(&id, &identity, &text, speed) {
            panel.entries.push(Entry::Note {
                text: "Listen-in speech queue is full; the agent message remains visible.".into(),
                about: None,
            });
        }
    }
    if let Some(entry) = stream_turn.as_ref().and_then(|turn_id| {
        panel
            .entries
            .iter_mut()
            .find(|entry| matches!(entry, Entry::AgentDraft { turn_id: id, .. } if id.as_str() == turn_id.as_str()))
    }) {
        *entry = Entry::Note {
            text: format!("{identity}: {text}"),
            about: None,
        };
    } else {
        panel.entries.push(Entry::Note {
            text: format!("{identity}: {text}"),
            about: None,
        });
    }
}

fn close_live_agent_streams(panel: &mut Panel) {
    let turns = std::mem::take(&mut panel.live_agent_streams);
    panel.stream_speech_queue_full.clear();
    for entry in &mut panel.entries {
        if let Entry::AgentDraft { turn_id, stopped, .. } = entry
            && turns.contains(turn_id.as_str())
        {
            *stopped = true;
        }
    }
}

impl Panel {
    /// Opens in the mode the app is in, with the model goals go to, and asks whether a newer version is out.
    pub fn new(desktop: Rc<dyn Desktop>, mac: bool) -> Self {
        let mode = desktop.mode();
        // With no model set up, a goal says why when it is sent.
        let model = desktop.model().unwrap_or_default();
        let review_transcript = desktop.voice_preferences().review_transcript;
        let mute_available = desktop.mute_available();
        // Hands-free speech is available as soon as the panel opens. M toggles mute when the panel
        // is focused and no text field is active.
        let start_muted = desktop.start_muted();
        if !start_muted {
            desktop.listen();
        }
        desktop.ask_update();
        Self {
            desktop,
            mac,
            mode,
            model,
            shot: None,
            looking: false,
            entries: Vec::new(),
            aim: None,
            line: String::new(),
            busy: false,
            working: false,
            asking: false,
            waiting: false,
            asked: false,
            approval: None,
            esc_stops: false,
            stopping: false,
            spent: Spent::default(),
            error: String::new(),
            voice: if start_muted { Voice::Off } else { Voice::Listening },
            camera_command_listening: false,
            empty_transcript_reported: false,
            mute_available,
            announced_voice_ready: false,
            review_transcript,
            awaiting_note: false,
            awaiting_note_append: false,
            levels: VecDeque::new(),
            offer: None,
            pages: Vec::new(),
            settings: None,
            model_settings: None,
            newer: String::new(),
            getting: false,
            sent: None,
            goal: String::new(),
            last_spot: None,
            cost_goal: Spent::default(),
            cost_total: Spent::default(),
            aim_after_look: None,
            focus: 0,
            mesh_next_request_id: 0,
            mesh_active_request_id: None,
            agent_bus_next_request_id: 0,
            agent_bus_active_request_id: None,
            pending_invite: None,
            current_invite: None,
            fleet_targets: Vec::new(),
            pending_camera: None,
            camera: None,
            fleet_request: 0,
            fleet_checking: false,
            listen_in_active: false,
            pending_model_invite: None,
            listen_in_muted: false,
            listen_in_roster: None,
            live_agent_streams: HashSet::new(),
            stream_speech_queue_full: HashSet::new(),
        }
    }

    // What it shows.

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn busy(&self) -> bool {
        self.busy || self.looking
    }

    /// The mode cannot change under a goal that is being worked on.
    pub fn mode_locked(&self) -> bool {
        self.busy
    }

    /// The model goals are sent to, as its button says it. With none set up, it says how to add one.
    pub fn model_label(&self) -> &str {
        if self.model.is_empty() { "Add a model" } else { &self.model }
    }

    pub fn has_model(&self) -> bool {
        !self.model.is_empty()
    }

    /// The model's button opens its settings, but not under a goal.
    pub fn model_locked(&self) -> bool {
        self.busy
    }

    /// The picture of the screen: there is one only in dry-run. In Drive the screen itself shows what happens.
    pub fn screen(&self) -> Option<(Option<&Shot>, bool, Option<Spot>)> {
        (self.mode == Mode::DryRun).then_some((self.shot.as_ref(), self.looking, self.aim))
    }

    /// What the button on an empty picture says.
    pub fn look_label(&self) -> &'static str {
        if self.looking { "Looking…" } else { "Look at the screen" }
    }

    /// The size of the picture and how long the look took: "1280 × 720 · 38 ms".
    pub fn shot_info(&self) -> Option<String> {
        self.shot
            .as_ref()
            .map(|shot| format!("{} × {} · {} ms", shot.frame.width, shot.frame.height, shot.took_ms))
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Nothing has been asked yet, and nothing is being done: the window has room for things to try.
    pub fn fresh(&self) -> bool {
        !self.busy && self.entries.is_empty() && self.status().is_empty()
    }

    /// While the goal waits, for the model or for the person to let go of the mouse, a last line says what for.
    pub fn status(&self) -> &'static str {
        if self.approval.is_some() && !self.stopping {
            "Waiting for your approval"
        } else if self.pending_invite.is_some() {
            "Review this fleet request"
        } else if !self.fleet_targets.is_empty() {
            "Waiting for enrolled desktops"
        } else if self.waiting {
            "Waiting while you use the mouse"
        } else if self.asking {
            "Looking at the screen"
        } else {
            ""
        }
    }

    /// The list as it reads: each line's words, and the status line last.
    pub fn list(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.entries.iter().map(Entry::text).collect();
        let status = self.status();
        if !status.is_empty() {
            lines.push(status.to_owned());
        }
        lines
    }

    pub fn line(&self) -> &str {
        &self.line
    }

    pub fn placeholder(&self) -> &'static str {
        if self.working {
            "Add something to the task"
        } else {
            "Type a task or command"
        }
    }

    /// Whether the goal can be stopped, and whether the Stop button can be pressed.
    pub fn stop_button(&self) -> Option<bool> {
        (self.working || !self.fleet_targets.is_empty()).then_some(!self.stopping)
    }

    /// What the button that sends says: Run, or Say while a goal is worked on.
    pub fn send_label(&self) -> &'static str {
        if self.working { "Say" } else { "Run" }
    }

    /// A single command, or a goal the model has not been asked about yet, holds the box until it ends.
    fn held_up(&self) -> bool {
        self.busy && !self.working
    }

    pub fn can_send(&self) -> bool {
        !self.stopping && !self.held_up() && !self.line.trim().is_empty()
    }

    /// The quick answers, while the goal waits on the person.
    pub fn answer(&self) -> Option<Answer> {
        if !self.working || self.stopping {
            return None;
        }
        if self.asked {
            return Some(Answer::Question);
        }
        self.approval.map(Answer::Approval)
    }

    /// How loud the microphone was lately, oldest first: at most [`LEVELS`] of them.
    pub fn levels(&self) -> &VecDeque<f32> {
        &self.levels
    }

    pub fn voice(&self) -> Voice {
        self.voice
    }

    pub fn mute_available(&self) -> bool {
        self.mute_available
    }

    pub fn offer(&self) -> Option<Offer> {
        self.offer
    }

    /// One quiet line under the box: what went wrong, or how to stop what is going on, or else what
    /// the mode does. An open microphone says so first. True when it says what went wrong.
    pub fn note(&self) -> (String, bool) {
        if !self.error.is_empty() {
            return (self.error.clone(), true);
        }
        let doing = if self.working {
            let working = if self.stopping {
                "Stopping…"
            } else if self.esc_stops {
                "Press Esc to stop."
            } else {
                "Press Stop to end."
            };
            let spent = spent_text(self.spent);
            if spent.is_empty() {
                working.to_owned()
            } else {
                format!("{working} Spent {spent} so far.")
            }
        } else {
            mode_about(self.mode).to_owned()
        };
        let mute = if self.mute_available {
            "In OpenDive, press M when you are not typing to mute."
        } else {
            "The microphone mute shortcut is unavailable."
        };
        let unmute = if self.mute_available {
            "In OpenDive, press M when you are not typing to listen."
        } else {
            "Use the microphone button to listen."
        };
        let note = match self.voice {
            Voice::Writing => format!("Writing down what you said. {mute}"),
            Voice::Listening => format!("Listening for speech. {mute} {doing}"),
            Voice::Off => format!("Microphone muted. {unmute} {doing}"),
        };
        (note, false)
    }

    pub fn page(&self) -> Option<Page> {
        self.pages.last().copied()
    }

    pub fn settings(&self) -> Option<&SettingsView> {
        self.settings.as_ref().filter(|_| self.page() == Some(Page::Settings))
    }

    pub fn settings_mut(&mut self) -> Option<&mut SettingsView> {
        let shown = self.page() == Some(Page::Settings);
        self.settings.as_mut().filter(|_| shown)
    }

    /// Refreshes the candidate-only Tailscale peer list while Settings remains responsive.
    pub fn refresh_mesh_candidates(&mut self) {
        if self.settings().is_some_and(|settings| settings.mesh_request_id.is_none()) {
            self.request_mesh_candidates();
        }
    }

    /// Refreshes read-only AgentBus health while Settings remains responsive.
    pub fn refresh_agent_bus_status(&mut self) {
        if self.settings().is_some_and(|settings| settings.agent_bus_request_id.is_none()) {
            self.request_agent_bus_status();
        }
    }

    /// Refreshes the local Chrome companion state while Settings is visible.
    pub fn refresh_chrome_companion_status(&mut self) {
        if self.settings().is_some() {
            let status = self.desktop.chrome_companion_status();
            if let Some(settings) = self.settings_mut() {
                settings.chrome_companion = status;
            }
        }
    }

    /// Shows the effect of revoking the current Chrome extension session before it happens.
    pub fn request_chrome_companion_pairing_reset(&mut self) {
        if let Some(settings) = self.settings_mut()
            && settings.chrome_companion.as_ref().is_some_and(|companion| companion.available)
        {
            settings.chrome_companion_reset_pending = true;
        }
    }

    /// Cancels the pending Chrome pairing reset.
    pub fn cancel_chrome_companion_pairing_reset(&mut self) {
        if let Some(settings) = self.settings_mut() {
            settings.chrome_companion_reset_pending = false;
        }
    }

    /// Revokes an outdated Chrome extension session and issues a fresh one-time pairing code.
    pub fn reset_chrome_companion_pairing(&mut self) {
        if !self.settings().is_some_and(|settings| settings.chrome_companion_reset_pending) {
            return;
        }
        let result = self.desktop.reset_chrome_companion_pairing();
        let mut status = self.desktop.chrome_companion_status();
        if let Err(problem) = result {
            if let Some(status) = status.as_mut() {
                status.problem = Some(problem);
            }
        }
        if let Some(settings) = self.settings_mut() {
            settings.chrome_companion = status;
            settings.chrome_companion_reset_pending = false;
        }
    }

    pub fn set_speech_threshold(&mut self, value: SpeechThreshold) {
        let Some(mut settings) = self.settings().map(|view| view.voice_preferences) else {
            return;
        };
        settings.activity.threshold = value;
        self.save_voice_preferences(settings);
    }

    pub fn set_noise_filter(&mut self, value: NoiseFilter) {
        let Some(mut settings) = self.settings().map(|view| view.voice_preferences) else {
            return;
        };
        settings.activity.noise_filter = value;
        self.save_voice_preferences(settings);
    }

    pub fn set_phrase_pause(&mut self, value: PhrasePause) {
        let Some(mut settings) = self.settings().map(|view| view.voice_preferences) else {
            return;
        };
        settings.activity.pause = value;
        self.save_voice_preferences(settings);
    }

    pub fn set_review_transcript(&mut self, value: bool) {
        let Some(mut settings) = self.settings().map(|view| view.voice_preferences) else {
            return;
        };
        settings.review_transcript = value;
        self.save_voice_preferences(settings);
    }

    pub fn set_allow_remote_audio(&mut self, value: bool) {
        let Some(mut settings) = self.settings().map(|view| view.voice_preferences) else {
            return;
        };
        settings.allow_remote_audio = value;
        self.save_voice_preferences(settings);
    }

    pub fn set_speech_speed(&mut self, value: SpeechSpeed) {
        let mut settings = self.desktop.voice_preferences();
        settings.speech_speed = value;
        self.save_voice_preferences(settings);
    }

    pub fn listen_in_active(&self) -> bool {
        self.listen_in_active
    }

    pub fn listen_in_muted(&self) -> bool {
        self.listen_in_muted
    }

    pub fn listen_in_roster_status(&self) -> Option<String> {
        self.listen_in_active.then(|| {
            self.listen_in_roster.as_ref().map_or_else(
                || "Checking connected MCP clients and configured models…".to_owned(),
                |(connected, observed, models)| listen_in_roster_update(connected, observed, models),
            )
        })
    }

    pub fn toggle_listen_in(&mut self) {
        if self.pending_model_invite.take().is_some() {
            self.desktop.speak("Configured model invitations cancelled; no room was started.");
            self.entries.push(Entry::Note {
                text: "Configured model invitations cancelled; no room was started.".into(),
                about: None,
            });
            return;
        }
        if self.listen_in_active {
            self.listen_in_active = false;
            self.listen_in_muted = false;
            self.listen_in_roster = None;
            close_live_agent_streams(self);
            self.desktop.stop_roundtable();
            self.desktop.stop_speaking();
            self.entries.push(Entry::Note {
                text: "Listen-in stopped.".into(),
                about: None,
            });
            return;
        }

        self.start_listen_in("OpenDive agent roundtable", ROUNDTABLE_DEFAULT_AGENT_TURNS, false);
    }

    fn start_listen_in(&mut self, topic: &str, max_agent_turns: u8, include_configured_models: bool) {
        self.start_listen_in_with_camera(topic, max_agent_turns, include_configured_models, false);
    }

    fn start_listen_in_with_camera(&mut self, topic: &str, max_agent_turns: u8, include_configured_models: bool, include_camera: bool) {
        if self.listen_in_active {
            return;
        }
        if include_camera
            && !self
                .camera
                .as_ref()
                .is_some_and(|camera| camera.active() && !camera.stop_requested() && camera.latest().is_some())
        {
            self.desktop
                .speak("Start a live camera preview before sharing a camera still with Listen In.");
            self.entries.push(Entry::Note {
                text: "Listen In camera sharing needs an active camera preview.".into(),
                about: None,
            });
            return;
        }
        if include_configured_models || include_camera {
            let speed = self.desktop.voice_preferences().speech_speed;
            self.pending_model_invite = Some(PendingModelInvite {
                topic: topic.trim().to_owned(),
                max_agent_turns,
                include_camera,
                speech_ticket: None,
                disclosure_finished_at: None,
                expires_at: Instant::now() + MODEL_INVITE_MAX_WAIT,
            });
            let disclosure = if include_camera {
                CAMERA_ROUNDTABLE_DISCLOSURE
            } else {
                MODEL_INVITE_DISCLOSURE
            };
            let speech_ticket = self.desktop.speak_confirmable(disclosure, speed);
            if let Some(pending) = self.pending_model_invite.as_mut() {
                pending.speech_ticket = speech_ticket;
            }
            self.entries.push(Entry::Note {
                text: format!(
                    "{} Waiting for confirmation before starting the room · {}",
                    disclosure,
                    topic.trim()
                ),
                about: None,
            });
            return;
        }
        self.start_listen_in_now(topic, max_agent_turns, false, false);
    }

    fn start_listen_in_now(&mut self, topic: &str, max_agent_turns: u8, include_configured_models: bool, include_camera: bool) {
        if self.listen_in_active {
            return;
        }
        self.listen_in_active = true;
        self.listen_in_muted = false;
        self.listen_in_roster = None;
        self.live_agent_streams.clear();
        self.stream_speech_queue_full.clear();
        if let Err(problem) = self
            .desktop
            .start_roundtable(topic, max_agent_turns, include_configured_models, include_camera)
        {
            self.listen_in_active = false;
            close_live_agent_streams(self);
            self.entries.push(Entry::Note {
                text: problem,
                about: None,
            });
            return;
        }
        let speed = self.desktop.voice_preferences().speech_speed;
        let model_notice = if include_camera && include_configured_models {
            " The latest camera still may be sent with configured model replies on this computer, and active local MCP clients can request a still. Providers may be remote. Camera images are not stored in the room transcript."
        } else if include_camera {
            " Active local MCP room clients may request the latest camera still, and their providers or settings may forward or retain it. It is not stored in the OpenDive room transcript."
        } else if include_configured_models {
            " Configured models on enrolled nodes may send the topic and public room text to their selected providers, which may be remote. No screen, microphone, or camera is sent to those models."
        } else {
            " Microphone audio and camera frames stay local."
        };
        let model_suffix = if include_configured_models {
            " · configured models invited; providers may be remote"
        } else {
            ""
        };
        let camera_suffix = if include_camera {
            " · Listen In camera sharing enabled"
        } else {
            ""
        };
        self.desktop.speak_at_speed(
            &format!("Listen-in is on. Each participant can post up to {max_agent_turns} replies. Agent messages are shared with enrolled same-version OpenDive nodes and spoken at your selected speed.{model_notice} Press M to mute, or say stop listen-in."),
            speed,
        );
        self.entries.push(Entry::Note {
            text: format!(
                "Listen-in on · {} · {max_agent_turns} replies per participant{model_suffix}{camera_suffix}",
                topic.trim(),
            ),
            about: None,
        });
    }

    /// Handles typed Listen In requests before they reach the computer-control model.
    fn handle_listen_in_command(&mut self, words: &str) -> bool {
        if let Some(command) = listen_in_voice_command(words) {
            self.apply_listen_in_voice_command(command);
            return true;
        }
        if let Some(speed) = speech_speed_command(words) {
            self.set_speech_speed(speed);
            let label = speech_speed_label(speed);
            self.desktop.speak_at_speed(&format!("Speech speed set to {label}."), speed);
            self.entries.push(Entry::Note {
                text: format!("Speech speed set to {label}."),
                about: None,
            });
            return true;
        }
        if stop_listen_in_camera_command(words) {
            self.stop_listen_in_camera_sharing();
            return true;
        }
        let (camera_free_words, include_camera) = split_roundtable_camera_request(words);
        if let Some((topic, max_agent_turns, speed, include_configured_models)) = roundtable_topic(&camera_free_words) {
            if let Some(max_agent_turns) = max_agent_turns {
                if let Some(speed) = speed {
                    self.set_speech_speed(speed);
                }
                self.start_listen_in_with_camera(topic, max_agent_turns, include_configured_models, include_camera);
            } else {
                self.desktop.speak("Choose between one and six agent replies per participant.");
            }
            return true;
        }
        if listen_in_command(words) {
            if !self.listen_in_active {
                self.toggle_listen_in();
            }
            return true;
        }
        match spoken_command(words).as_str() {
            "stop listen in" | "end listen in" | "stop agent listen in" => {
                if self.listen_in_active {
                    self.toggle_listen_in();
                }
                true
            }
            "mute listen in" | "mute agent audio" => {
                if self.listen_in_active {
                    self.listen_in_muted = true;
                    self.desktop.stop_speaking();
                    self.entries.push(Entry::Note {
                        text: "Listen-in muted. Say “unmute listen-in” to resume.".into(),
                        about: None,
                    });
                } else {
                    self.desktop.speak("Listen-in is off.");
                }
                true
            }
            "unmute listen in" | "unmute agent audio" => {
                if self.listen_in_active {
                    self.listen_in_muted = false;
                    self.speak_live_update("OpenDive", "listen-in audio resumed");
                } else {
                    self.desktop.speak("Listen-in is off.");
                }
                true
            }
            _ => false,
        }
    }

    fn apply_listen_in_voice_command(&mut self, command: ListenInVoiceCommand) {
        let message = match command {
            ListenInVoiceCommand::List => {
                let voices = LISTEN_IN_VOICE_NAMES.join(", ");
                format!(
                    "Listen In voices on this computer: {voices}. Set one with ‘set Listen In voice for [exact participant name] to [voice]’. Assignments last for this OpenDive app session."
                )
            }
            ListenInVoiceCommand::Assign { identity, voice_slot } => {
                let voice = listen_in_voice_label(voice_slot);
                match self.desktop.assign_listen_in_voice(&identity, voice_slot) {
                    Ok(()) => format!("{identity} will use the {voice} voice for Listen In on this computer."),
                    Err(problem) => problem,
                }
            }
        };
        self.desktop.speak(&message);
        self.entries.push(Entry::Note {
            text: message,
            about: None,
        });
    }

    fn speak_live_update(&self, identity: &str, text: &str) {
        if !self.listen_in_active || self.listen_in_muted {
            return;
        }
        self.desktop
            .speak_live_update(identity, text, self.desktop.voice_preferences().speech_speed);
    }

    fn save_voice_preferences(&mut self, settings: VoicePreferences) {
        let result = self.desktop.save_voice_preferences(settings);
        if let Some(view) = self.settings_mut() {
            match result {
                Ok(()) => {
                    view.voice_preferences = settings;
                    view.voice_preferences_problem.clear();
                }
                Err(problem) => view.voice_preferences_problem = problem,
            }
        }
    }

    pub fn model_settings(&self) -> Option<&ModelSettings> {
        self.model_settings.as_ref().filter(|_| self.page() == Some(Page::Model))
    }

    pub fn model_settings_mut(&mut self) -> Option<&mut ModelSettings> {
        let shown = self.page() == Some(Page::Model);
        self.model_settings.as_mut().filter(|_| shown)
    }

    /// The settings cannot be opened while a goal is worked on.
    pub fn settings_locked(&self) -> bool {
        self.busy
    }

    /// "Version 0.2.0 is out", once the website says so.
    pub fn newer(&self) -> Option<String> {
        (!self.newer.is_empty()).then(|| format!("Version {} is available", self.newer))
    }

    /// How many times the cursor was put in the box.
    pub fn focus(&self) -> u64 {
        self.focus
    }

    // What comes back.

    /// Takes what came back from the computer, in the order it came.
    pub fn receive(&mut self, message: Message) {
        match message {
            Message::CameraInvite(invite) => {
                if !self.pages.is_empty() || self.pending_camera.is_some() || self.camera.is_some() || self.pending_invite.is_some() {
                    invite.decide(false);
                    return;
                }
                let auto_approved = self.desktop.camera_auto_approved(&invite.from_id);
                self.entries.push(Entry::Asked(format!(
                    "{} asks to preview {}. Frames go only to {}.",
                    invite.from, invite.session.source, invite.recipient
                )));
                self.pending_camera = Some(invite);
                if auto_approved {
                    let controller = self
                        .pending_camera
                        .as_ref()
                        .map_or("the saved controller", |invite| invite.from.as_str());
                    self.entries.push(Entry::Note {
                        text: format!("Camera request from {controller} was approved by this computer's saved setting."),
                        about: None,
                    });
                    if self.voice == Voice::Off {
                        self.start_camera_command_listening(false);
                    }
                    self.accept_camera();
                } else if self.voice == Voice::Off {
                    self.start_camera_command_listening(true);
                } else {
                    self.desktop.speak(
                        "A camera preview request is waiting. Say allow camera to remember this controller, allow camera once for this preview, or decline camera.",
                    );
                }
            }
            Message::CameraStarted(session) => {
                if self.camera.as_ref().is_some_and(|active| active.id != session.id) {
                    if let Some(active) = &self.camera {
                        active.request_stop();
                    }
                }
                self.pending_camera = None;
                self.camera = Some(session.clone());
                self.entries.push(Entry::Note {
                    text: format!("Camera preview starting: {} → {}.", session.source, session.recipient),
                    about: None,
                });
            }
            Message::CameraChanged(id) => {
                if let Some(session) = self.camera.as_ref().filter(|session| session.id == id) {
                    session.clear_notification();
                }
            }
            Message::CameraEnded { id, state } => {
                let was_pending = self.pending_camera.as_ref().is_some_and(|invite| invite.id == id);
                let was_active = self.camera.as_ref().is_some_and(|session| session.id == id);
                if was_pending {
                    self.pending_camera = None;
                }
                if was_active {
                    if self.listen_in_active {
                        let _ = self.desktop.stop_roundtable_camera_sharing();
                    }
                    self.camera = None;
                    self.entries.push(Entry::Note {
                        text: match state {
                            crate::fleet::State::Declined => "Camera preview declined.".into(),
                            crate::fleet::State::Expired => "Camera preview request expired.".into(),
                            crate::fleet::State::Failed => "Camera preview ended because capture or transport failed.".into(),
                            _ => "Camera preview stopped.".into(),
                        },
                        about: None,
                    });
                } else if was_pending {
                    self.entries.push(Entry::Note {
                        text: match state {
                            crate::fleet::State::Declined => "Camera preview declined.".into(),
                            crate::fleet::State::Expired => "Camera preview request expired.".into(),
                            crate::fleet::State::Failed => "Camera preview could not start.".into(),
                            _ => "Camera preview request closed.".into(),
                        },
                        about: None,
                    });
                }
                if was_pending || was_active {
                    self.end_camera_command_listening();
                }
            }
            Message::FleetOverview { request_id, rows } => {
                if self.fleet_request == request_id {
                    self.fleet_checking = false;
                    if let Some(settings) = self.settings_mut() {
                        settings.fleet_rows = Some(rows);
                    }
                }
            }
            Message::FleetInvite(invite) => {
                if self.busy()
                    || !self.pages.is_empty()
                    || !self.line.is_empty()
                    || self.pending_invite.is_some()
                    || self.awaiting_note
                    || self.awaiting_note_append
                    || self.getting
                {
                    invite.decide(crate::fleet::State::Busy);
                    return;
                }
                self.entries
                    .push(Entry::Asked(format!("{} requests a local task\n“{}”", invite.from, invite.goal)));
                self.pending_invite = Some(invite);
                if self.voice != Voice::Off {
                    self.desktop.speak("A fleet goal is waiting for your review.");
                }
            }
            Message::FleetClosed(id) => {
                if self.pending_invite.as_ref().is_some_and(|i| i.id == id) {
                    self.pending_invite = None;
                    self.entries.push(Entry::Note {
                        text: "Fleet request closed.".into(),
                        about: None,
                    });
                }
                if self.current_invite.as_ref().is_some_and(|i| i.id == id) && self.busy {
                    self.stop_by_voice();
                }
            }
            Message::FleetTargets(targets) => {
                self.entries.push(Entry::Said(self.goal.clone()));
                self.fleet_targets = targets;
            }
            Message::Progress(progress) => self.progress(progress),
            Message::Opened(opening) => self.opened(opening),
            Message::Looked(looked) => self.looked(looked),
            Message::Sent(sent) => self.ended(sent),
            Message::Newer(newer) => self.newer = newer.unwrap_or_default(),
            Message::Codex(state) => {
                if let Some(page) = self.model_settings.as_mut() {
                    page.codex_answered(state);
                }
            }
            Message::Ollama(state) => {
                if let Some(page) = self.model_settings.as_mut() {
                    page.ollama_answered(state);
                }
            }
            Message::MeshCandidates { request_id, result } => {
                if self.mesh_active_request_id == Some(request_id) {
                    self.mesh_active_request_id = None;
                    if self.page() == Some(Page::Settings) {
                        if let Some(settings) = self.settings.as_mut() {
                            if settings.mesh_request_id == Some(request_id) {
                                settings.mesh_request_id = None;
                                settings.mesh_candidates = Some(result);
                            }
                        }
                    }
                }
            }
            Message::AgentBusStatus { request_id, result } => {
                if self.agent_bus_active_request_id == Some(request_id) {
                    self.agent_bus_active_request_id = None;
                    if self.page() == Some(Page::Settings) {
                        if let Some(settings) = self.settings.as_mut() {
                            if settings.agent_bus_request_id == Some(request_id) {
                                settings.agent_bus_request_id = None;
                                settings.agent_bus_status = Some(result);
                            }
                        }
                    }
                }
            }
            Message::Listened(listened) => self.listened(listened),
            Message::Voice(voice) => self.voice_came(voice),
        }
    }

    fn progress(&mut self, progress: Progress) {
        match progress {
            Progress::TextDelta(text) => {
                self.asking = true;
                if let Some(Entry::Draft(draft)) = self.entries.last_mut() {
                    draft.push_str(&text);
                } else {
                    self.entries.push(Entry::Draft(text));
                }
            }
            Progress::Replied => {
                self.asking = false;
                self.entries.retain(|entry| !matches!(entry, Entry::Draft(_)));
            }
            Progress::PushToTalkDown => {
                self.voice = Voice::Listening;
                self.levels.clear();
                self.error.clear();
                self.offer = None;
            }
            Progress::PushToTalkUp => {
                if self.voice != Voice::Off {
                    self.voice = Voice::Writing;
                }
            }
            Progress::PushToTalkStopped => {
                self.voice = Voice::Off;
                self.levels.clear();
            }
            Progress::Retrying => {
                self.asking = false;
                self.waiting = false;
                self.entries.retain(|entry| !matches!(entry, Entry::Draft(_)));
                self.entries.push(Entry::Note {
                    text: "The screen changed. Looking again.".to_owned(),
                    about: None,
                });
            }
            Progress::Redirected => {
                self.asking = false;
                self.waiting = false;
                self.entries.retain(|entry| !matches!(entry, Entry::Draft(_)));
                self.entries.push(Entry::Note {
                    text: "Direction updated. Checking the next step.".to_owned(),
                    about: None,
                });
            }
            Progress::Asking { turn, esc } => {
                if turn == 1 {
                    // The goal is with the model now. The box is free for what the person says next.
                    self.entries.push(Entry::Said(self.goal.clone()));
                    if self.voice != Voice::Off && !self.stopping {
                        self.desktop.speak("Okay, I'm on it.");
                    }
                    // A goal that was said left the box alone, and what is being written there stays.
                    if self.line.trim() == self.goal {
                        self.line.clear();
                    }
                }
                if self.listen_in_active {
                    self.speak_live_update(&format!("OpenDive ({})", self.model), &format!("working on turn {turn}"));
                }
                self.working = true;
                self.asking = true;
                self.waiting = false;
                self.asked = false;
                self.approval = None;
                self.esc_stops = esc;
            }
            Progress::Step(step) => {
                self.asking = false;
                let spot = step.spot;
                let live_update = (!is_spoken(&step.command)).then(|| step_title(&step.command));
                if let Command::Ask { .. } = step.command {
                    // In dry-run the question is only shown: nothing waits for an answer.
                    self.asked = step.performed;
                    self.entries.push(Entry::Step(step));
                    return;
                }
                self.entries.push(Entry::Step(step));
                if let Some(text) = live_update {
                    self.speak_live_update(&format!("OpenDive ({})", self.model), &text);
                }
                if let Some(spot) = spot {
                    self.last_spot = Some(spot);
                    self.aim = Some(spot);
                }
            }
            Progress::Problem { line, message } => {
                self.asking = false;
                self.entries.push(Entry::Note {
                    text: format!("Skipped: {line}"),
                    about: Some(message),
                });
            }
            Progress::Waiting => {
                self.asking = false;
                self.waiting = true;
            }
            Progress::Approval { id, question } => {
                if self.stopping {
                    return;
                }
                self.asking = false;
                self.approval = Some(id);
                if self.voice != Voice::Off {
                    self.desktop
                        .speak(&format!("I need your approval. {question} Say yes to approve or no to cancel."));
                }
                self.entries.push(Entry::Asked(question));
            }
            Progress::Spent { spent, total } => {
                self.cost_goal += spent;
                self.cost_total = total;
                self.spent = self.cost_goal;
            }
            Progress::Stopping => self.stopping = self.busy,
            Progress::Writing => {
                if self.voice != Voice::Off {
                    self.voice = Voice::Writing;
                }
            }
            Progress::Heard(words) => {
                let open = self.voice != Voice::Off;
                if open {
                    self.voice = Voice::Listening;
                }
                self.hear(open, &words);
            }
            Progress::HeardAudio { words, audio } => {
                let open = self.voice != Voice::Off;
                if open {
                    self.voice = Voice::Listening;
                }
                self.hear_audio(open, &words, Some(audio));
            }
            Progress::LocalNote(text) => self.entries.push(Entry::Note { text, about: None }),
            Progress::AgentUpdate { identity, text } => {
                self.speak_live_update(&identity, &text);
                self.entries.push(Entry::Note {
                    text: format!("{identity} · {text}"),
                    about: None,
                });
            }
            Progress::AgentMessageDelta { turn_id, identity, text } => {
                if !self.listen_in_active {
                    return;
                }
                if let Some(Entry::AgentDraft {
                    identity: entry_identity,
                    text: entry_text,
                    ..
                }) = self
                    .entries
                    .iter_mut()
                    .find(|entry| matches!(entry, Entry::AgentDraft { turn_id: id, .. } if id.as_str() == turn_id.as_str()))
                {
                    *entry_identity = identity;
                    *entry_text = text;
                } else {
                    self.entries.push(Entry::AgentDraft {
                        turn_id: turn_id.clone(),
                        identity,
                        text,
                        stopped: false,
                    });
                    self.live_agent_streams.insert(turn_id);
                }
            }
            Progress::AgentMessageSpeech {
                turn_id,
                sequence,
                identity,
                text,
            } => {
                if self.listen_in_active && !self.listen_in_muted && self.live_agent_streams.contains(&turn_id) {
                    let speed = self.desktop.voice_preferences().speech_speed;
                    let event_id = format!("{turn_id}:{sequence}");
                    if !self.desktop.speak_agent_message(&event_id, &identity, &text, speed)
                        && self.stream_speech_queue_full.insert(turn_id.clone())
                    {
                        self.entries.push(Entry::Note {
                            text: format!("Listen-in speech queue is full; the rest of {identity}'s reply remains visible."),
                            about: None,
                        });
                    }
                }
            }
            Progress::AgentMessageStreamAborted { turn_id } => {
                self.stream_speech_queue_full.remove(&turn_id);
                if self.live_agent_streams.remove(&turn_id)
                    && let Some(Entry::AgentDraft { stopped, .. }) = self
                        .entries
                        .iter_mut()
                        .find(|entry| matches!(entry, Entry::AgentDraft { turn_id: id, .. } if id.as_str() == turn_id.as_str()))
                {
                    *stopped = true;
                }
            }
            Progress::AgentMessage { id, identity, text } => handle_agent_message(self, id, identity, text, None),
            Progress::AgentMessageStreamComplete {
                id,
                turn_id,
                identity,
                text,
            } => {
                handle_agent_message(self, id, identity, text, Some(turn_id));
            }
            Progress::AgentRoster {
                active,
                connected,
                observed,
                models,
            } => {
                if !self.listen_in_active {
                    return;
                }
                if !active {
                    self.listen_in_active = false;
                    self.listen_in_muted = false;
                    self.listen_in_roster = None;
                    close_live_agent_streams(self);
                    self.desktop.stop_roundtable();
                    self.desktop.stop_speaking();
                    self.entries.push(Entry::Note {
                        text: "Listen-in ended because its room expired or stopped on another OpenDive node.".into(),
                        about: None,
                    });
                    return;
                }
                let next = (connected, observed, models);
                if self.listen_in_roster.as_ref() == Some(&next) {
                    return;
                }
                let connected_changed = self.listen_in_roster.as_ref().is_none_or(|(previous, _, _)| previous != &next.0);
                self.listen_in_roster = Some(next.clone());
                if connected_changed {
                    let update = listen_in_connection_update(&next.0);
                    self.speak_live_update("OpenDive", &update);
                }
            }
            Progress::VoiceStop => {
                if self.voice != Voice::Off {
                    self.desktop.stop_speaking();
                    self.stop_by_voice();
                }
            }
            Progress::PushToTalkHeard(words) => self.write(&words),
            Progress::Unheard(message) => {
                if self.voice != Voice::Off {
                    self.voice = Voice::Listening;
                }
                self.error = message;
            }
            Progress::MicrophoneFailed(message) => {
                self.voice = Voice::Off;
                self.camera_command_listening = false;
                self.levels.clear();
                if self.pending_model_invite.take().is_some() {
                    self.entries.push(Entry::Note {
                        text: "Configured model confirmation cancelled because microphone input failed.".into(),
                        about: None,
                    });
                }
                self.desktop.stop_speaking();
                self.error = message.clone();
                self.desktop.speak(&message);
            }
            Progress::SoundDetected => {
                if self.error.starts_with("No input from the microphone for 5 seconds.") {
                    self.error.clear();
                }
            }
            Progress::Level(levels) => {
                if self.voice != Voice::Off {
                    self.levels.extend(levels);
                    let over = self.levels.len().saturating_sub(LEVELS);
                    self.levels.drain(..over);
                }
            }
            Progress::NoSound { callbacks, nonzero_values } => {
                if self.voice != Voice::Off {
                    let sound_path = if self.mac {
                        "System Settings › Sound › Input"
                    } else {
                        "Settings › System › Sound › Input"
                    };
                    self.error = if callbacks == 0 {
                        format!(
                            "No microphone audio has arrived for 5 seconds. OpenDive is still listening; check that the selected microphone is awake and connected in {sound_path}."
                        )
                    } else if nonzero_values == 0 {
                        format!(
                            "The selected microphone is delivering silence. OpenDive is still listening; check the headset mute and {sound_path}."
                        )
                    } else {
                        format!(
                            "The selected microphone has not picked up speech for 5 seconds. OpenDive is still listening; check the input level in {sound_path}."
                        )
                    };
                    self.desktop
                        .speak("I have not received microphone audio. I am still listening. Check the headset and selected input.");
                }
            }
            Progress::Fetching(percent) => {
                if let Some(Offer::Fetching(_)) = self.offer {
                    self.offer = Some(Offer::Fetching(percent));
                }
            }
        }
    }

    fn stop_by_voice(&mut self) {
        if self.pending_model_invite.take().is_some() {
            self.entries.push(Entry::Note {
                text: "Configured model confirmation cancelled.".into(),
                about: None,
            });
        }
        self.decline_fleet();
        self.stop_camera();
        self.awaiting_note = false;
        self.awaiting_note_append = false;
        if self.busy && !self.stopping {
            self.stopping = true;
            self.desktop.stop();
        }
    }

    fn resolve_pending_model_invite(&mut self, response: &str, spoken: bool) -> Option<bool> {
        let pending = self.pending_model_invite.as_ref()?;
        let (topic, max_agent_turns, include_camera, speech_ticket, known_finished_at, hard_expires_at) = (
            pending.topic.clone(),
            pending.max_agent_turns,
            pending.include_camera,
            pending.speech_ticket,
            pending.disclosure_finished_at,
            pending.expires_at,
        );
        let now = Instant::now();
        let finished_at = known_finished_at.or_else(|| speech_ticket.and_then(|ticket| self.desktop.speech_completed_at(ticket)));
        if known_finished_at.is_none()
            && finished_at.is_some()
            && let Some(pending) = self.pending_model_invite.as_mut()
        {
            pending.disclosure_finished_at = finished_at;
        }
        if now >= hard_expires_at || finished_at.is_some_and(|at| now >= at + MODEL_INVITE_CONFIRM_WINDOW) {
            self.pending_model_invite = None;
            self.desktop.speak("Configured model confirmation expired. No room was started.");
            self.entries.push(Entry::Note {
                text: "Configured model confirmation expired; no room was started.".into(),
                about: None,
            });
            return Some(true);
        }
        let command = spoken_command(response);
        if (!spoken && is_yes(response))
            || matches!(
                command.as_str(),
                "start with configured models" | "invite configured models" | "yes start with configured models"
            )
        {
            if finished_at.is_none() {
                return if spoken { Some(true) } else { Some(false) };
            }
            self.pending_model_invite = None;
            self.start_listen_in_now(&topic, max_agent_turns, true, include_camera);
            Some(true)
        } else if matches!(
            command.as_str(),
            "mcp only" | "start mcp only" | "agents only" | "start with agents only"
        ) {
            if finished_at.is_none() {
                return if spoken { Some(true) } else { Some(false) };
            }
            self.pending_model_invite = None;
            self.start_listen_in_now(&topic, max_agent_turns, false, include_camera);
            Some(true)
        } else if is_no(response) || matches!(command.as_str(), "cancel" | "cancel listen in" | "stop") {
            self.pending_model_invite = None;
            self.desktop.speak("Configured model invitations cancelled.");
            self.entries.push(Entry::Note {
                text: "Configured model invitations cancelled; no room was started.".into(),
                about: None,
            });
            Some(true)
        } else if spoken && finished_at.is_none() {
            Some(true)
        } else {
            Some(false)
        }
    }

    /// What was said goes where the same words would go from the box, with nothing pressed: to the
    /// goal being worked on, or else as a new goal. Where neither can take them, they are written down.
    fn hear(&mut self, open: bool, words: &str) {
        self.hear_audio(open, words, None);
    }

    fn hear_audio(&mut self, open: bool, words: &str, audio: Option<crate::desktop::Sound>) {
        if !open {
            return;
        }
        if words.trim().is_empty() {
            if !self.empty_transcript_reported {
                self.empty_transcript_reported = true;
                self.error = EMPTY_TRANSCRIPT.to_owned();
                self.desktop.speak(EMPTY_TRANSCRIPT);
            }
            return;
        }
        self.empty_transcript_reported = false;
        if self.error == EMPTY_TRANSCRIPT {
            self.error.clear();
        }
        if self.stopping {
            self.desktop.stop_speaking();
            return;
        }
        if self.pending_model_invite.is_some() {
            if self.resolve_pending_model_invite(words, true) == Some(false) {
                self.desktop
                    .speak("Say start with configured models to confirm, MCP only to start without them, or no to cancel.");
            }
            return;
        }
        self.desktop.stop_speaking();
        if let Some(command) = listen_in_voice_command(words) {
            self.apply_listen_in_voice_command(command);
            return;
        }
        if let Some(speed) = speech_speed_command(words) {
            self.set_speech_speed(speed);
            let label = speech_speed_label(speed);
            self.desktop.speak_at_speed(&format!("Speech speed set to {label}."), speed);
            self.entries.push(Entry::Note {
                text: format!("Speech speed set to {label}."),
                about: None,
            });
            return;
        }
        if stop_listen_in_camera_command(words) {
            self.stop_listen_in_camera_sharing();
            return;
        }
        let (camera_free_words, include_camera) = split_roundtable_camera_request(words);
        if let Some((topic, max_agent_turns, speed, include_configured_models)) = roundtable_topic(&camera_free_words) {
            if let Some(max_agent_turns) = max_agent_turns {
                if let Some(speed) = speed {
                    self.set_speech_speed(speed);
                }
                self.start_listen_in_with_camera(topic, max_agent_turns, include_configured_models, include_camera);
            } else {
                self.desktop.speak("Choose between one and six agent replies per participant.");
            }
            return;
        }
        if spoken_command(words) == "forget camera approvals" {
            self.forget_camera_approvals();
            return;
        }
        if self.pending_camera.is_some() {
            match spoken_command(words).as_str() {
                "allow camera" | "always allow camera" | "remember camera controller" => self.always_allow_camera(),
                "allow camera once" | "allow once" | "approve camera" | "approve camera once" | "start camera preview" => {
                    self.accept_camera()
                }
                "decline camera" | "reject camera" | "stop camera" | "cancel camera" | "stop" | "cancel" => self.decline_camera(),
                _ => self
                    .desktop
                    .speak("Say allow camera to remember this exact controller, allow camera once for this preview, or decline camera for the named preview."),
            }
            return;
        }
        if let Some(enabled) = camera_model_sharing_command(words) {
            self.set_camera_model_sharing(enabled);
            return;
        }
        if self.camera_command_listening {
            if self.camera.is_some()
                && matches!(
                    spoken_command(words).as_str(),
                    "stop camera" | "stop sharing" | "turn camera off" | "stop"
                )
            {
                self.stop_camera();
            } else {
                self.desktop
                    .speak("Camera sharing is active. Say stop camera to end it, or press M to mute.");
            }
            return;
        }
        if listen_in_command(words) {
            if !self.listen_in_active {
                self.toggle_listen_in();
            }
            return;
        }
        match spoken_command(words).as_str() {
            "stop listen in" | "end listen in" | "stop agent listen in" => {
                if self.listen_in_active {
                    self.toggle_listen_in();
                }
                return;
            }
            "mute listen in" | "mute agent audio" => {
                if self.listen_in_active {
                    self.listen_in_muted = true;
                    self.desktop.stop_speaking();
                    self.entries.push(Entry::Note {
                        text: "Listen-in muted. Say “unmute listen-in” to resume.".into(),
                        about: None,
                    });
                } else {
                    self.desktop.speak("Listen-in is off.");
                }
                return;
            }
            "unmute listen in" | "unmute agent audio" => {
                if self.listen_in_active {
                    self.listen_in_muted = false;
                    self.speak_live_update("OpenDive", "listen-in audio resumed");
                } else {
                    self.desktop.speak("Listen-in is off.");
                }
                return;
            }
            _ => {}
        }
        if self.camera.is_some()
            && matches!(
                spoken_command(words).as_str(),
                "stop camera" | "stop sharing" | "turn camera off" | "stop"
            )
        {
            self.stop_camera();
            return;
        }
        if voice_stop(words) && (self.busy || (!self.review_transcript && self.pages.is_empty())) {
            self.stop_by_voice();
            return;
        }
        if self.pending_invite.is_some() && !self.review_transcript {
            match spoken_command(words).as_str() {
                "run fleet goal" | "accept fleet goal" => self.accept_fleet(),
                "decline fleet goal" | "reject fleet goal" => self.decline_fleet(),
                _ => self.error = "Say “Run fleet goal” or “Decline fleet goal” to answer this request.".into(),
            }
            return;
        }
        if !self.fleet_targets.is_empty()
            && !self.review_transcript
            && let Some(name) = spoken_command(words).strip_prefix("stop on ")
        {
            self.stop_target(name);
            return;
        }
        // Hands-free approvals use a clear yes/no utterance. Other phrases cannot approve the
        // pending step, and the mute shortcut stays separate from voice approval.
        if let Some(id) = self.approval {
            if is_yes(words) {
                self.approve(id);
            } else if is_no(words) {
                self.steer("No");
            } else {
                self.desktop
                    .speak("That step is waiting for approval. Say yes to allow it, or no to cancel it.");
            }
            return;
        }
        if self.review_transcript {
            self.write(words);
            return;
        }
        if self.working {
            if !self.steer(words) {
                self.write(words);
            }
        } else if self.busy || !self.pages.is_empty() {
            self.write(words);
        } else if self.awaiting_note {
            self.run(&format!("Take a note: {words}"));
        } else if self.awaiting_note_append {
            self.run(&format!("Add to my latest note: {words}"));
        } else if let Some(text) = crate::notes::append_latest_body(words) {
            if text.is_empty() {
                self.awaiting_note_append = true;
                let prompt = "What should I add to your latest note?";
                self.entries.push(Entry::Note {
                    text: prompt.into(),
                    about: None,
                });
                self.desktop.speak(prompt);
            } else {
                self.run(words);
            }
        } else if crate::notes::body(words) == Some("") {
            self.awaiting_note = true;
            let prompt = "What should the note say?";
            self.entries.push(Entry::Note {
                text: prompt.into(),
                about: None,
            });
            self.desktop.speak(prompt);
        } else if microphone_check(words) {
            let reply = "I heard you. Your microphone is working.";
            self.entries.push(Entry::Said(words.to_owned()));
            self.entries.push(Entry::Note {
                text: reply.to_owned(),
                about: None,
            });
            self.desktop.speak(reply);
        } else {
            self.run_audio(words, audio);
        }
    }

    /// Puts words where typing would put them: after what is already written.
    fn write(&mut self, words: &str) {
        self.line = if self.line.trim().is_empty() {
            words.to_owned()
        } else {
            format!("{} {words}", self.line.trim_end())
        };
    }

    fn looked(&mut self, looked: Result<Shot, String>) {
        match looked {
            Ok(shot) => {
                self.shot = Some(shot);
                // The old mark was a place on the old picture.
                self.aim = None;
                self.error.clear();
            }
            Err(failure) => self.error = message_of(&failure),
        }
        self.looking = false;
        // The mark of a dry-run goes on last: a new picture clears the old one.
        if let Some(spot) = self.aim_after_look.take() {
            self.aim = Some(spot);
        }
    }

    fn ended(&mut self, sent: Result<Option<Ending>, String>) {
        self.fleet_targets.clear();
        if let Some(invite) = self.current_invite.take() {
            invite.finish(&sent);
        }
        self.entries.retain(|entry| !matches!(entry, Entry::Draft(_)));
        let Some(line) = self.sent.take() else { return };
        if self.voice != Voice::Off {
            let response = match &sent {
                Ok(Some(Ending::Done { summary })) => spoken_text(summary),
                Ok(Some(Ending::Shown)) => "Dry run complete.".to_owned(),
                Ok(Some(Ending::Stopped)) => "Stopped.".to_owned(),
                Ok(Some(Ending::OutOfTurns)) => "I could not finish that task.".to_owned(),
                Ok(None) => "Done.".to_owned(),
                Err(failure) => spoken_text(failure),
            };
            if !response.is_empty() {
                self.desktop.speak(&response);
            }
        }
        match sent {
            Ok(ending) => {
                let note = ending.as_ref().map(ending_note).unwrap_or_default();
                if !note.is_empty() {
                    self.entries.push(Entry::Note {
                        text: note.to_owned(),
                        about: None,
                    });
                }
                // What was written since, for the next goal, stays.
                if self.line.trim() == line {
                    self.line.clear();
                }
                self.error.clear();
            }
            Err(failure) => {
                self.error = message_of(&failure);
                // The goal is put back to be sent again, unless something else was written since.
                if self.line.is_empty() {
                    self.line.clone_from(&line);
                }
            }
        }
        // However it ended, it was paid for.
        let cost = spent_text(self.cost_goal);
        if !cost.is_empty() {
            self.entries
                .push(Entry::Spent(format!("Cost {cost} · {} in total", spent_text(self.cost_total))));
        }
        self.busy = false;
        self.working = false;
        self.asking = false;
        self.waiting = false;
        self.asked = false;
        self.approval = None;
        self.stopping = false;
        self.focus += 1;
        // Dry-run shows where it would have acted, on a new picture.
        if self.mode == Mode::DryRun
            && let Some(spot) = self.last_spot
        {
            self.aim_after_look = Some(spot);
            self.look();
        }
    }

    fn voice_came(&mut self, voice: Result<bool, String>) {
        if !std::mem::take(&mut self.getting) {
            return;
        }
        self.offer = None;
        match voice {
            Ok(true) => self.entries.push(Entry::Note {
                text: VOICE_READY.to_owned(),
                about: None,
            }),
            Ok(false) => {}
            Err(failure) => self.error = message_of(&failure),
        }
    }

    fn opened(&mut self, opening: Opening) {
        match opening {
            Opening::Box => self.focus += 1,
            // The settings stay shut under a goal, as they do in the panel.
            Opening::Settings if !self.busy => self.show_pages(vec![Page::Settings]),
            Opening::Settings => {}
        }
    }

    // What a person does.

    pub fn review_fleet(&self) -> Option<opendive_mesh::RunId> {
        self.pending_invite.as_ref().map(|i| i.id)
    }

    pub fn accept_fleet(&mut self) {
        if self.busy() || !self.pages.is_empty() || !self.line.is_empty() {
            return;
        }
        if let Some(invite) = self.pending_invite.take() {
            if !invite.decide(crate::fleet::State::Running) {
                self.error = "The fleet request is no longer active.".into();
                return;
            }
            let goal = invite.goal.clone();
            self.error.clear();
            self.current_invite = Some(invite);
            self.run(&goal);
        }
    }

    pub fn decline_fleet(&mut self) {
        if let Some(invite) = self.pending_invite.take() {
            self.error.clear();
            invite.decide(crate::fleet::State::Declined);
            self.entries.push(Entry::Note {
                text: "Fleet request declined.".into(),
                about: None,
            });
        }
    }

    pub fn review_camera(&self) -> Option<opendive_mesh::RunId> {
        self.pending_camera.as_ref().map(|invite| invite.id)
    }

    pub fn camera(&self) -> Option<&crate::fleet::CameraSession> {
        self.camera.as_ref()
    }

    pub fn camera_model_sharing_enabled(&self) -> bool {
        self.camera.as_ref().is_some_and(crate::fleet::CameraSession::model_share_enabled)
    }

    pub fn listen_in_camera_sharing_enabled(&self) -> bool {
        self.camera
            .as_ref()
            .is_some_and(crate::fleet::CameraSession::roundtable_shared_with_any_room)
    }

    pub fn stop_listen_in_camera_sharing(&mut self) {
        match self.desktop.stop_roundtable_camera_sharing() {
            Ok(()) => {
                let text = "Listen In camera sharing stopped. The camera preview stays on.";
                self.entries.push(Entry::Note {
                    text: text.to_owned(),
                    about: None,
                });
                self.desktop.speak(text);
            }
            Err(problem) => {
                self.entries.push(Entry::Note {
                    text: problem.clone(),
                    about: None,
                });
                self.desktop.speak(&problem);
            }
        }
    }

    pub fn set_camera_model_sharing(&mut self, enabled: bool) {
        let Some(session) = &self.camera else {
            self.desktop.speak("Start a camera preview before changing camera model sharing.");
            return;
        };
        if !session.set_model_share_enabled(enabled) {
            self.desktop
                .speak("Camera model sharing needs an active preview. Say stop camera to end the preview.");
            return;
        }
        let text = if enabled {
            "Camera context is on for computer-action model requests on this node. One latest still may be sent with each request, and the selected provider may be remote. Listen In camera sharing is separate and stays off unless enabled for that room. Say stop sharing camera with the model to turn this off."
        } else {
            "Camera context is off for computer-action model requests. The local preview stays on."
        };
        self.entries.push(Entry::Note {
            text: text.to_owned(),
            about: None,
        });
        self.desktop.speak(text);
    }

    pub fn accept_camera(&mut self) {
        let _ = self.accept_pending_camera();
    }

    fn accept_pending_camera(&mut self) -> Option<crate::fleet::CameraSession> {
        if !self.pages.is_empty() {
            return None;
        }
        let invite = self.pending_camera.take()?;
        if !invite.decide(true) {
            self.error = "The camera request is no longer active.".into();
            self.end_camera_command_listening();
            return None;
        }
        let session = invite.session.clone();
        self.camera = Some(session.clone());
        self.error.clear();
        self.desktop.speak(
            "Camera sharing is starting. Approve the system camera permission. Say stop camera to end sharing; your audio stays on this Mac.",
        );
        Some(session)
    }

    pub fn always_allow_camera(&mut self) {
        let Some(invite) = self.pending_camera.as_ref() else {
            return;
        };
        let controller_id = invite.from_id.clone();
        let controller_name = invite.from.clone();
        let invite_id = invite.id;
        let Some(session) = self.accept_pending_camera() else {
            return;
        };
        if session.id != invite_id {
            return;
        }
        match self.desktop.remember_camera_controller(&controller_id) {
            Ok(()) => {
                self.entries.push(Entry::Note {
                    text: format!("Saved camera auto-approval for {controller_name}. Say “forget camera approvals” to revoke it."),
                    about: None,
                });
                self.accept_camera();
            }
            Err(problem) => {
                self.error = message_of(&problem);
                self.desktop.speak(
                    "This camera preview is running for this request, but automatic approval was not saved. Say stop camera to end it.",
                );
            }
        }
    }

    pub fn forget_camera_approvals(&mut self) {
        self.stop_camera();
        match self.desktop.clear_camera_approvals() {
            Ok(()) => {
                self.error.clear();
                if let Some(settings) = self.settings_mut() {
                    settings.camera_auto_approval_count = 0;
                }
                self.entries.push(Entry::Note {
                    text: "Saved camera auto-approvals were cleared.".into(),
                    about: None,
                });
                self.desktop.speak("Saved camera approvals cleared.");
            }
            Err(problem) => {
                self.error = message_of(&problem);
                self.desktop.speak("Saved camera approvals could not be cleared.");
            }
        }
    }

    pub fn decline_camera(&mut self) {
        if let Some(invite) = self.pending_camera.take() {
            invite.decide(false);
            self.end_camera_command_listening();
            self.entries.push(Entry::Note {
                text: "Camera preview declined.".into(),
                about: None,
            });
        }
    }

    pub fn stop_camera(&mut self) {
        if self.listen_in_active {
            let _ = self.desktop.stop_roundtable_camera_sharing();
        }
        if let Some(session) = &self.camera {
            session.request_stop();
        }
        if let Some(invite) = &self.pending_camera {
            invite.session.request_stop();
            invite.decide(false);
        }
        self.end_camera_command_listening();
    }

    fn start_camera_command_listening(&mut self, announce_request: bool) {
        if self.voice != Voice::Off {
            return;
        }
        self.camera_command_listening = true;
        self.announced_voice_ready = true;
        self.voice = Voice::Listening;
        self.levels.clear();
        self.desktop.listen();
        if announce_request {
            self.desktop.speak(
                "I am listening only for this camera request on this Mac. Say allow camera to remember this exact controller, allow camera once for this preview, or decline camera. After approval, say stop camera to end sharing. Your audio stays here.",
            );
        }
    }

    fn end_camera_command_listening(&mut self) {
        if !self.camera_command_listening {
            return;
        }
        self.camera_command_listening = false;
        if self.voice != Voice::Off {
            self.voice = Voice::Off;
            self.desktop.stop_listening();
        }
        self.levels.clear();
    }

    pub fn stop_target(&mut self, name: &str) {
        if let Some(target) = self.fleet_targets.iter().find(|t| t.name.eq_ignore_ascii_case(name)) {
            target.stop.ask();
            self.entries.push(Entry::Note {
                text: format!("Stop requested on {}.", target.name),
                about: None,
            });
        }
    }

    pub fn refresh_fleet(&mut self) {
        if self.settings().is_none() {
            return;
        }
        if let Some(settings) = self.settings_mut() {
            settings.fleet_rows = None;
        }
        if !self.fleet_checking {
            self.fleet_request = self.fleet_request.wrapping_add(1);
            self.fleet_checking = true;
            self.desktop.discover_fleet(self.fleet_request);
        }
    }

    pub fn open_wall(&mut self) {
        if self.settings().is_some() && !self.busy() {
            self.show_pages(Vec::new());
            self.run("Open CCTV wall");
        }
    }

    /// The box is written in.
    pub fn type_line(&mut self, line: &str) {
        if self.pending_model_invite.is_none() {
            self.desktop.stop_speaking();
        }
        self.error.clear();
        line.clone_into(&mut self.line);
    }

    /// Shows why a local note could not be opened from a file drop.
    pub fn note_drop_problem(&mut self, message: &str) {
        self.error = message.to_owned();
    }

    /// The box is sent, with Enter or with its button.
    pub fn submit(&mut self) {
        if !self.can_send() {
            return;
        }
        if self.pending_model_invite.is_some() {
            let words = self.line.trim().to_owned();
            match self.resolve_pending_model_invite(&words, false) {
                Some(true) => self.line.clear(),
                Some(false) => self.error = "Wait for the provider disclosure to finish before choosing Start with configured models or MCP only. Type No to cancel now.".into(),
                None => {}
            }
            return;
        }
        let words = self.line.trim().to_owned();
        if self.pending_invite.is_none() && self.pending_camera.is_none() && self.handle_listen_in_command(&words) {
            self.line.clear();
            self.error.clear();
            return;
        }
        if spoken_command(&self.line) == "forget camera approvals" {
            self.line.clear();
            self.forget_camera_approvals();
            return;
        }
        if self.pending_invite.is_some() {
            match spoken_command(&self.line).as_str() {
                "accept fleet goal" | "run fleet goal" => {
                    self.line.clear();
                    self.accept_fleet();
                }
                "decline fleet goal" | "reject fleet goal" => {
                    self.line.clear();
                    self.decline_fleet();
                }
                _ => self.error = "Choose Run here or Decline before sending another task.".into(),
            }
            return;
        }
        if self.pending_camera.is_some() {
            match spoken_command(&self.line).as_str() {
                "allow camera" | "always allow camera" | "remember camera controller" => {
                    self.line.clear();
                    self.always_allow_camera();
                }
                "allow camera once" | "allow once" | "approve camera" | "approve camera once" | "start camera preview" => {
                    self.line.clear();
                    self.accept_camera();
                }
                "forget camera approvals" => {
                    self.line.clear();
                    self.forget_camera_approvals();
                }
                "decline camera" | "reject camera" | "stop camera" => {
                    self.line.clear();
                    self.decline_camera();
                }
                _ => {
                    self.error =
                        "Say or type Allow camera to remember this controller, Allow camera once for one preview, or Decline camera.".into()
                }
            }
            return;
        }
        if let Some(enabled) = camera_model_sharing_command(&words) {
            self.line.clear();
            self.error.clear();
            self.set_camera_model_sharing(enabled);
            return;
        }
        match self.approval {
            Some(id) if is_yes(&self.line) => self.approve(id),
            _ if self.working => {
                let words = self.line.trim().to_owned();
                self.steer(&words);
            }
            _ => {
                let words = self.line.trim().to_owned();
                self.run(&words);
            }
        }
    }

    /// The Yes of the quick answers.
    pub fn press_yes(&mut self) {
        if self.pending_model_invite.is_some() {
            self.resolve_pending_model_invite("yes", false);
            return;
        }
        match self.answer() {
            Some(Answer::Approval(id)) => self.approve(id),
            Some(Answer::Question) => {
                self.steer("Yes");
            }
            None => {}
        }
    }

    /// The No of the quick answers.
    pub fn press_no(&mut self) {
        if self.pending_model_invite.is_some() {
            self.resolve_pending_model_invite("no", false);
            return;
        }
        if self.answer().is_some() {
            self.steer("No");
        }
    }

    pub fn press_stop(&mut self) {
        if self.stop_button() == Some(true) {
            self.stopping = true;
            self.desktop.stop();
            self.desktop.stop_speaking();
        }
    }

    pub fn look(&mut self) {
        if self.looking {
            return;
        }
        self.looking = true;
        self.desktop.look();
    }

    /// A place of the picture was clicked: a click there is written in the box.
    pub fn pick(&mut self, place: Point) {
        self.line = format!("click {} {}", place.x, place.y);
        self.error.clear();
        self.focus += 1;
    }

    /// Something to try was pressed: it is written in the box, for the person to send or change.
    pub fn suggest(&mut self, words: &str) {
        self.line = words.to_owned();
        self.error.clear();
        self.focus += 1;
    }

    pub fn change_mode(&mut self, next: Mode) {
        if self.busy {
            return;
        }
        match self.desktop.set_mode(next) {
            Ok(()) => {
                self.mode = next;
                // By the time it is dry-run again, the screen is another one.
                self.shot = None;
                self.aim = None;
                self.error.clear();
            }
            Err(failure) => self.error = message_of(&failure),
        }
    }

    /// One press opens the microphone, which then listens until the next press closes it.
    pub fn press_talk(&mut self) {
        if !self.pages.is_empty() || matches!(self.offer, Some(Offer::Fetching(_))) {
            return;
        }
        self.toggle_microphone();
    }

    /// M mutes live agent audio while Listen In is active. Otherwise it toggles the microphone.
    pub fn toggle_mute(&mut self) {
        if self.listen_in_active {
            self.listen_in_muted = !self.listen_in_muted;
            self.desktop.stop_speaking();
            if !self.listen_in_muted {
                self.speak_live_update("OpenDive", "listen-in audio resumed");
            } else {
                self.entries.push(Entry::Note {
                    text: "Listen-in muted. Press M to resume.".into(),
                    about: None,
                });
            }
            return;
        }
        self.toggle_microphone();
    }

    /// Opens or closes the microphone from its button, independent of Listen In playback.
    fn toggle_microphone(&mut self) {
        self.awaiting_note = false;
        self.awaiting_note_append = false;
        if self.pending_model_invite.take().is_some() {
            self.entries.push(Entry::Note {
                text: "Configured model confirmation cancelled because the microphone was toggled.".into(),
                about: None,
            });
        }
        self.desktop.stop_speaking();
        if self.voice != Voice::Off {
            self.voice = Voice::Off;
            self.camera_command_listening = false;
            self.empty_transcript_reported = false;
            if self.error == EMPTY_TRANSCRIPT {
                self.error.clear();
            }
            self.levels.clear();
            self.desktop.stop_listening();
            self.desktop.speak("Microphone muted.");
            return;
        }
        self.camera_command_listening = false;
        self.review_transcript = self.desktop.voice_preferences().review_transcript;
        self.voice = Voice::Listening;
        self.empty_transcript_reported = false;
        self.levels.clear();
        self.error.clear();
        self.offer = None;
        self.desktop.listen();
    }

    /// The microphone opened, or did not. It may have been closed again by a press in between: then
    /// what opened is closed at once, or it would listen with nobody knowing.
    fn listened(&mut self, listened: Result<bool, String>) {
        if self.voice == Voice::Off {
            if listened == Ok(true) {
                self.desktop.stop_listening();
            }
            return;
        }
        match listened {
            Ok(true) => {
                if self.camera_command_listening {
                    // The approved camera session is the only purpose of this local mic use.
                } else if !self.announced_voice_ready {
                    self.announced_voice_ready = true;
                    if self.mute_available {
                        self.desktop.speak(VOICE_READY);
                    } else {
                        self.desktop
                            .speak("Voice is ready, but the microphone mute shortcut is unavailable.");
                    }
                } else {
                    self.desktop.speak("Listening.");
                }
            }
            Ok(false) => {
                self.voice = Voice::Off;
                self.camera_command_listening = false;
                self.offer = Some(Offer::Asked);
                self.desktop
                    .speak("Voice input is not ready. Open voice settings to download the local speech model.");
            }
            Err(failure) => {
                self.voice = Voice::Off;
                self.camera_command_listening = false;
                self.error = message_of(&failure);
                self.desktop.speak(&self.error);
            }
        }
    }

    /// A key, anywhere in the window. Ctrl+Space is the microphone button; a key that is held says so
    /// again and again, and that is one press.
    pub fn key_down(&mut self, press: &KeyPress) {
        if press.code == "Space" && press.ctrl && !press.shift && !press.alt && !press.meta && !press.repeat {
            self.press_talk();
        }
    }

    /// Gets the voice file. The microphone stays closed after it: the person may have turned to something else.
    pub fn get_voice(&mut self) {
        self.offer = Some(Offer::Fetching(0));
        self.error.clear();
        self.getting = true;
        self.desktop.get_voice();
    }

    /// "Not now": nothing is downloaded.
    pub fn leave_voice(&mut self) {
        self.offer = None;
    }

    /// What is on its way still has to come before the download ends, and nobody waits for that.
    pub fn cancel_voice(&mut self) {
        self.getting = false;
        self.offer = None;
        self.desktop.cancel_voice();
    }

    /// The gear: it opens the settings, and shuts them again.
    pub fn press_settings(&mut self) {
        if self.busy {
            return;
        }
        if self.pages.is_empty() {
            self.show_pages(vec![Page::Settings]);
        } else {
            self.show_pages(Vec::new());
        }
    }

    /// The model's name, under the box: its settings open in place of the rest of the window.
    pub fn press_model(&mut self) {
        if !self.busy {
            self.show_pages(vec![Page::Model]);
        }
    }

    /// The model's row in the settings.
    pub fn open_model_from_settings(&mut self) {
        if self.page() == Some(Page::Settings) {
            let mut pages = self.pages.clone();
            pages.push(Page::Model);
            self.show_pages(pages);
        }
    }

    /// Back, from the page in front to the one it was opened from.
    pub fn back(&mut self) {
        let mut pages = self.pages.clone();
        pages.pop();
        self.show_pages(pages);
    }

    /// Saves the model settings. Back where they were opened from once it is saved.
    pub fn save_model(&mut self) {
        let done = self.model_settings_mut().and_then(ModelSettings::save);
        if let Some(done) = done {
            self.leave_model(done);
        }
    }

    pub fn forget_model(&mut self) {
        let done = self.model_settings_mut().and_then(ModelSettings::forget);
        if let Some(done) = done {
            self.leave_model(done);
        }
    }

    /// Opens the folder of the log, or says why it could not.
    pub fn open_logs(&mut self) {
        let opened = self.desktop.open_logs();
        if let Some(settings) = self.settings_mut() {
            settings.log_problem = opened.err().map(|failure| message_of(&failure)).unwrap_or_default();
        }
    }

    /// Selects the display used for future pictures. Existing coordinates and the old picture are
    /// discarded before a fresh picture is requested.
    pub fn select_display(&mut self, id: u32) {
        if self.busy() || self.page() != Some(Page::Settings) {
            return;
        }
        let result = self.desktop.select_display(id);
        let Some(settings) = self.settings.as_mut() else { return };
        let selected = match result {
            Ok(()) => {
                settings.selected_display = Some(id);
                settings.display_problem.clear();
                true
            }
            Err(failure) => {
                settings.display_problem = message_of(&failure);
                false
            }
        };
        if selected {
            self.shot = None;
            self.aim = None;
            self.look();
        }
    }

    /// "Version 0.2.0 is out": the website opens, where the installer is.
    pub fn get_update(&mut self) {
        if let Err(failure) = self.desktop.get_update() {
            self.error = message_of(&failure);
        }
    }

    pub fn minimize(&mut self) {
        self.pending_model_invite = None;
        self.desktop.minimize();
    }

    pub fn close(&mut self) {
        self.pending_model_invite = None;
        self.desktop.close();
    }

    // How.

    fn run(&mut self, sent: &str) {
        self.run_audio(sent, None);
    }

    fn run_audio(&mut self, sent: &str, audio: Option<crate::desktop::Sound>) {
        self.decline_fleet();
        self.awaiting_note = false;
        self.awaiting_note_append = false;
        if sent.is_empty() {
            return;
        }
        self.busy = true;
        sent.clone_into(&mut self.goal);
        self.sent = Some(sent.to_owned());
        self.last_spot = None;
        self.cost_goal = Spent::default();
        self.spent = Spent::default();
        if let Some(audio) = audio {
            self.desktop.send_with_audio(sent, audio);
        } else {
            self.desktop.send(sent);
        }
    }

    /// Says more to the goal being worked on: what is written in the box, or an answer to what it asked.
    /// False when the goal did not get the words: when it ended in that moment nobody heard them,
    /// and they stay to be sent as the next goal.
    fn steer(&mut self, words: &str) -> bool {
        if words.is_empty() || !self.desktop.steer(words) {
            return false;
        }
        self.entries.push(Entry::Said(words.to_owned()));
        self.asked = false;
        self.approval = None;
        if self.line.trim() == words {
            self.line.clear();
        }
        self.error.clear();
        true
    }

    /// Lets the risky step that waits go ahead, and no other.
    fn approve(&mut self, id: u64) {
        self.approval = None;
        if is_yes(&self.line) {
            self.line.clear();
        }
        self.entries.push(Entry::Said("Yes".to_owned()));
        self.desktop.approve(id);
        self.error.clear();
    }

    fn leave_model(&mut self, done: Done) {
        self.back();
        if !done.changed {
            return;
        }
        // Whatever went wrong before was said about the old setup.
        self.error.clear();
        if self.offer == Some(Offer::Asked) {
            self.offer = None;
        }
        self.model = self.desktop.model().unwrap_or_default();
    }

    /// Shows these pages. A page that comes in front starts again from what is saved, as a new one would.
    fn show_pages(&mut self, pages: Vec<Page>) {
        if !pages.is_empty() {
            if self.pending_model_invite.take().is_some() {
                self.entries.push(Entry::Note {
                    text: "Configured model confirmation cancelled because the panel page changed.".into(),
                    about: None,
                });
            }
            self.decline_fleet();
            self.decline_camera();
        }
        self.awaiting_note = false;
        self.awaiting_note_append = false;
        let before = self.page();
        self.pages = pages;
        let now = self.page();
        if now == before {
            return;
        }
        self.settings = (now == Some(Page::Settings)).then(|| {
            let (displays, mut display_problem) = self
                .desktop
                .displays()
                .map(|displays| (displays, String::new()))
                .unwrap_or_else(|failure| (Vec::new(), message_of(&failure)));
            let selected_display = self.desktop.selected_display();
            if display_problem.is_empty() && selected_display.is_some_and(|id| !displays.iter().any(|display| display.id == id)) {
                display_problem = "The selected display is no longer connected.".to_owned();
            }
            SettingsView {
                cursor_speed: CursorSpeedSetting::new(Rc::clone(&self.desktop)),
                shortcut: ShortcutSetting::new(Rc::clone(&self.desktop), self.mac),
                microphone: MicrophoneSetting::new(Rc::clone(&self.desktop)),
                voice_language: VoiceLanguageSetting::new(Rc::clone(&self.desktop)),
                voice_preferences: self.desktop.voice_preferences(),
                voice_preferences_problem: String::new(),
                camera_auto_approval_count: self.desktop.camera_auto_approval_count(),
                push_to_talk: PushToTalkSetting::new(Rc::clone(&self.desktop), self.mac),
                chrome_companion: self.desktop.chrome_companion_status(),
                chrome_companion_reset_pending: false,
                displays,
                mesh_candidates: None,
                mesh_request_id: None,
                fleet_rows: None,
                agent_bus_status: None,
                agent_bus_request_id: None,
                selected_display,
                display_problem,
                log_problem: String::new(),
            }
        });
        if now == Some(Page::Settings) {
            self.refresh_fleet();
            self.request_mesh_candidates();
            self.request_agent_bus_status();
        }
        self.model_settings = (now == Some(Page::Model)).then(|| ModelSettings::new(Rc::clone(&self.desktop)));
    }

    fn request_mesh_candidates(&mut self) {
        if self.page() != Some(Page::Settings) {
            return;
        }
        let request_id = if let Some(active) = self.mesh_active_request_id {
            active
        } else {
            self.mesh_next_request_id = self.mesh_next_request_id.wrapping_add(1);
            self.mesh_active_request_id = Some(self.mesh_next_request_id);
            self.desktop.discover_mesh_candidates(self.mesh_next_request_id);
            self.mesh_next_request_id
        };
        if let Some(settings) = self.settings.as_mut() {
            settings.mesh_candidates = None;
            settings.mesh_request_id = Some(request_id);
        }
    }

    fn request_agent_bus_status(&mut self) {
        if self.page() != Some(Page::Settings) {
            return;
        }
        let request_id = if let Some(active) = self.agent_bus_active_request_id {
            active
        } else {
            self.agent_bus_next_request_id = self.agent_bus_next_request_id.wrapping_add(1);
            self.agent_bus_active_request_id = Some(self.agent_bus_next_request_id);
            self.desktop.discover_agent_bus_status(self.agent_bus_next_request_id);
            self.agent_bus_next_request_id
        };
        if let Some(settings) = self.settings.as_mut() {
            settings.agent_bus_status = None;
            settings.agent_bus_request_id = Some(request_id);
        }
    }

    /// Back from the model settings, saving nothing.
    pub fn leave_model_settings(&mut self) {
        if self.page() == Some(Page::Model) {
            self.leave_model(Done { changed: false });
        }
    }
}

#[cfg(test)]
mod listen_in_command_tests {
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::{
        ListenInVoiceCommand, Panel, Progress, ROUNDTABLE_DEFAULT_AGENT_TURNS, SpeechSpeed, camera_model_sharing_command,
        listen_in_command, listen_in_roster_update, listen_in_voice_command, roundtable_topic, split_roundtable_camera_request,
        stop_listen_in_camera_command,
    };
    use crate::fakes::FakeDesktop;

    #[test]
    fn listen_in_roster_separates_mcp_presence_from_configured_model_replies() {
        let status = listen_in_roster_update(
            &["Muse Code (local MCP)".to_owned()],
            &["RJ Air · Claude Code".to_owned()],
            &["RJ Air · OpenAI · gpt-test (replied)".to_owned()],
        );

        assert!(status.contains("Connected MCP clients (self-reported names; presence only): Muse Code (local MCP)"));
        assert!(status.contains("Participants who have posted: RJ Air · Claude Code"));
        assert!(status.contains("Configured OpenDive model participants: RJ Air · OpenAI · gpt-test (replied)"));
    }

    #[test]
    fn direct_listen_in_phrases_start_the_shared_agent_room() {
        for phrase in [
            "listen in",
            "start agent listen in",
            "listen to all agents",
            "listen in on all agents",
            "start live listen in",
        ] {
            assert!(listen_in_command(phrase), "not recognized: {phrase}");
        }
        assert!(!listen_in_command("stop listen in"));
    }

    #[test]
    fn listen_in_voice_commands_list_and_assign_by_exact_participant_identity() {
        assert_eq!(listen_in_voice_command("list Listen In voices"), Some(ListenInVoiceCommand::List));
        assert_eq!(
            listen_in_voice_command("set Listen In voice for \"RJ Air · Muse Code\" to Maisie"),
            Some(ListenInVoiceCommand::Assign {
                identity: "RJ Air · Muse Code".to_owned(),
                voice_slot: 4,
            })
        );
        assert_eq!(
            listen_in_voice_command("set voice for Muse to configured default"),
            Some(ListenInVoiceCommand::Assign {
                identity: "Muse".to_owned(),
                voice_slot: 0,
            })
        );
        assert_eq!(listen_in_voice_command("set voice for Muse to Unknown"), None);
    }

    #[test]
    fn listen_in_voice_assignments_are_acknowledged_and_sent_to_the_desktop() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);

        assert!(panel.handle_listen_in_command("set Listen In voice for Muse to Talia"));
        assert_eq!(*desktop.listen_in_voice_assignments.borrow(), vec![("Muse".to_owned(), 1)]);
        assert!(
            desktop
                .spoken
                .borrow()
                .last()
                .is_some_and(|line| line.contains("Muse will use the Talia voice"))
        );

        assert!(panel.handle_listen_in_command("show listen in voices"));
        assert!(
            desktop
                .spoken
                .borrow()
                .last()
                .is_some_and(|line| line.contains("Default, Talia, Elara, Alicia, Maisie"))
        );
    }

    #[test]
    fn hands_free_voice_commands_are_applied_and_assignment_errors_are_spoken() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);

        panel.hear_audio(true, "set Listen In voice for Muse Code to Elara", None);
        assert_eq!(*desktop.listen_in_voice_assignments.borrow(), vec![("Muse Code".to_owned(), 2)]);
        assert!(
            desktop
                .spoken
                .borrow()
                .last()
                .is_some_and(|line| line.contains("Muse Code will use the Elara voice"))
        );

        desktop
            .listen_in_voice_problem
            .replace("The app session already has the maximum number of assigned participant voices.".to_owned());
        panel.hear_audio(true, "set Listen In voice for Muse Code to Maisie", None);
        assert!(
            desktop
                .spoken
                .borrow()
                .last()
                .is_some_and(|line| line.contains("maximum number of assigned participant voices"))
        );
    }

    #[test]
    fn camera_model_sharing_requires_a_clear_on_or_off_command() {
        for phrase in [
            "share camera with the current model",
            "send camera to current model",
            "include camera in model requests",
        ] {
            assert_eq!(camera_model_sharing_command(phrase), Some(true), "not recognized: {phrase}");
        }
        for phrase in [
            "stop sharing camera with the model",
            "stop sending camera to model",
            "stop camera model sharing",
            "disable camera model sharing",
        ] {
            assert_eq!(camera_model_sharing_command(phrase), Some(false), "not recognized: {phrase}");
        }
        assert_eq!(camera_model_sharing_command("share camera with the roundtable"), None);
    }

    #[test]
    fn listen_in_camera_share_phrase_stays_out_of_the_discussion_topic() {
        assert_eq!(
            split_roundtable_camera_request("Have all agents discuss OpenDive parity with my camera for six rounds at 2x speed"),
            (
                "Have all agents discuss OpenDive parity for six rounds at 2x speed".to_owned(),
                true
            )
        );
        assert_eq!(
            split_roundtable_camera_request("Start a live conversation between all AIs about OpenDive parity"),
            ("Start a live conversation between all AIs about OpenDive parity".to_owned(), false)
        );
    }

    #[test]
    fn listen_in_camera_sharing_has_typed_and_hands_free_stop_phrases() {
        for phrase in [
            "stop sharing camera with Listen In",
            "stop sharing my camera with the room",
            "stop Listen In camera sharing",
            "stop room camera feed",
        ] {
            assert!(stop_listen_in_camera_command(phrase), "not recognized: {phrase}");
        }
        assert!(!stop_listen_in_camera_command("start Listen In with my camera"));

        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.listen_in_active = true;
        panel.hear_audio(true, "stop sharing camera with the room", None);
        assert_eq!(desktop.roundtable_camera_stops.get(), 1);

        assert!(panel.handle_listen_in_command("stop room camera feed"));
        assert_eq!(desktop.roundtable_camera_stops.get(), 2);
    }

    #[test]
    fn listen_in_camera_sharing_requires_a_live_preview_before_disclosure() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);

        panel.start_listen_in_with_camera("OpenDive parity", 2, true, true);

        assert!(desktop.roundtables.borrow().is_empty());
        assert!(panel.pending_model_invite.is_none());
        assert!(panel.entries.iter().any(|entry| matches!(
            entry,
            super::Entry::Note { text, .. } if text.contains("needs an active camera preview")
        )));
    }

    #[test]
    fn natural_all_agent_debate_phrases_keep_the_topic_and_two_times_speed() {
        for phrase in [
            "Have all agents debate about how to reduce OpenDive voice latency at 2x speed",
            "Let all agents debate about how to reduce OpenDive voice latency at 2x speed",
            "Have all agents and subagents debate about how to reduce OpenDive voice latency at 2x speed",
            "Let all agents and subagents debate about how to reduce OpenDive voice latency at 2x speed",
            "Have all AIs and subagents debate about how to reduce OpenDive voice latency at 2x speed",
            "Let all AIs and subagents debate about how to reduce OpenDive voice latency at 2x speed",
            "Have all agents talk to each other about how to reduce OpenDive voice latency at 2x speed",
            "Let all agents talk to each other about how to reduce OpenDive voice latency at 2x speed",
            "Have all AIs and subagents talk to each other about how to reduce OpenDive voice latency at 2x speed",
            "Let all AIs and subagents talk to each other about how to reduce OpenDive voice latency at 2x speed",
            "Have all agents discuss how to reduce OpenDive voice latency at 2x speed",
            "Let all agents discuss how to reduce OpenDive voice latency at 2x speed",
            "Have all AIs and subagents discuss how to reduce OpenDive voice latency at 2x speed",
            "Have all AIs, agents and subagents discuss how to reduce OpenDive voice latency at 2x speed",
            "Let all AIs and subagents discuss how to reduce OpenDive voice latency at 2x speed",
            "Have all agents argue about how to reduce OpenDive voice latency at 2x speed",
            "Let all agents argue about how to reduce OpenDive voice latency at 2x speed",
            "Have all AIs and subagents argue about how to reduce OpenDive voice latency at 2x speed",
            "Let all AIs and subagents argue about how to reduce OpenDive voice latency at 2x speed",
            "Start a live conversation between all agents about how to reduce OpenDive voice latency at 2x speed",
            "Start a live conversation between all AIs and subagents about how to reduce OpenDive voice latency at 2x speed",
        ] {
            assert_eq!(
                roundtable_topic(phrase),
                Some(("how to reduce OpenDive voice latency", Some(2), Some(SpeechSpeed::Double), true)),
                "not recognized: {phrase}"
            );
        }
    }

    #[test]
    fn natural_agent_discussion_phrase_keeps_the_requested_reply_limit() {
        let phrase =
            "Have all available agents and subagents debate OpenDive latency and Skydive parity for six replies each at 2x playback";
        assert_eq!(
            roundtable_topic(phrase),
            Some(("OpenDive latency and Skydive parity", Some(6), Some(SpeechSpeed::Double), true))
        );
        let phrase = "Have all the AIs, agents and sub agents argue about OpenDive parity for six replies each at 2x playback";
        assert_eq!(
            roundtable_topic(phrase),
            Some(("OpenDive parity", Some(6), Some(SpeechSpeed::Double), true))
        );
        let phrase = "Have all AIs and subagents talk to each other about faster public review loops for six rounds at 2x speed";
        assert_eq!(
            roundtable_topic(phrase),
            Some(("faster public review loops", Some(6), Some(SpeechSpeed::Double), true))
        );
    }

    #[test]
    fn documented_agent_discussion_phrases_and_invalid_reply_limit_are_handled() {
        assert_eq!(
            roundtable_topic("Let all agents discuss OpenDive parity at 2x"),
            Some(("OpenDive parity", Some(2), Some(SpeechSpeed::Double), true))
        );
        assert_eq!(
            roundtable_topic("Start agent debate about OpenDive parity for six rounds at 2x speed"),
            Some(("OpenDive parity", Some(6), Some(SpeechSpeed::Double), false))
        );
        assert_eq!(
            roundtable_topic("Have all agents discuss OpenDive parity for seven rounds"),
            Some(("OpenDive parity", None, None, true))
        );
    }

    #[test]
    fn explicit_all_models_and_agents_invites_configured_node_models() {
        assert_eq!(
            roundtable_topic("Start a live conversation between all AIs, agents, and subagents about OpenDive parity at 2x speed"),
            Some((
                "OpenDive parity",
                Some(ROUNDTABLE_DEFAULT_AGENT_TURNS),
                Some(SpeechSpeed::Double),
                true
            ))
        );
        assert_eq!(
            roundtable_topic("Start agent debate about OpenDive parity at 2x speed"),
            Some((
                "OpenDive parity",
                Some(ROUNDTABLE_DEFAULT_AGENT_TURNS),
                Some(SpeechSpeed::Double),
                false
            ))
        );
    }

    #[test]
    fn configured_model_room_waits_for_spoken_or_typed_confirmation() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 3, true);

        assert!(!panel.listen_in_active());
        assert!(desktop.roundtables.borrow().is_empty());
        assert!(desktop.spoken.borrow().iter().any(|line| line.contains("may be remote")));

        desktop.disclosure_finished.set(false);
        panel.type_line("yes");
        panel.submit();
        assert!(!panel.listen_in_active());
        assert!(panel.pending_model_invite.is_some());
        assert!(desktop.roundtables.borrow().is_empty());

        desktop.disclosure_finished.set(true);
        panel.type_line("yes");
        panel.submit();
        assert!(panel.listen_in_active());
        assert_eq!(
            desktop.roundtables.borrow().as_slice(),
            &[("OpenDive parity".to_owned(), 3, true, false)]
        );
    }

    #[test]
    fn typed_all_agent_discussion_routes_to_the_roundtable_confirmation_flow() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.type_line("Have all AIs, agents, and subagents discuss OpenDive parity for six rounds at 2x speed");
        panel.submit();

        assert!(!panel.busy());
        assert!(!panel.listen_in_active());
        assert!(panel.pending_model_invite.is_some());
        assert!(desktop.sent("send ").is_empty());
        assert!(desktop.roundtables.borrow().is_empty());
        assert_eq!(desktop.voice_preferences.borrow().speech_speed, SpeechSpeed::Double);

        panel.type_line("Start with configured models");
        panel.submit();

        assert!(panel.listen_in_active());
        assert_eq!(
            desktop.roundtables.borrow().as_slice(),
            &[("OpenDive parity".to_owned(), 6, true, false)]
        );
        assert!(desktop.sent("send ").is_empty());
    }
    #[test]
    fn spoken_confirmation_needs_the_specific_phrase_and_expires() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        desktop.disclosure_finished.set(false);
        panel.hear(true, "start with configured models");
        assert!(desktop.roundtables.borrow().is_empty());
        assert_eq!(desktop.spoken.borrow().len(), 1);

        desktop.disclosure_finished.set(true);
        panel.hear(true, "yes");
        assert!(desktop.roundtables.borrow().is_empty());
        panel.hear(true, "start with configured models");
        assert_eq!(desktop.roundtables.borrow().len(), 1);
        assert!(desktop.roundtables.borrow()[0].2);

        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        if let Some(pending) = panel.pending_model_invite.as_mut() {
            pending.expires_at = Instant::now() - Duration::from_secs(1);
        }
        panel.hear(true, "start with configured models");
        assert!(desktop.roundtables.borrow().is_empty());
        assert!(panel.pending_model_invite.is_none());
    }

    #[test]
    fn spoken_consent_expires_thirty_seconds_after_playback_completion() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        desktop.disclosure_finish_time.set(Some(Instant::now() - Duration::from_secs(31)));
        panel.hear(true, "start with configured models");
        assert!(desktop.roundtables.borrow().is_empty());
        assert!(panel.pending_model_invite.is_none());
    }

    #[test]
    fn mcp_only_starts_without_models_and_no_cancels_before_room_creation() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        desktop.disclosure_finished.set(false);
        panel.hear(true, "MCP only");
        assert!(desktop.roundtables.borrow().is_empty());
        desktop.disclosure_finished.set(true);
        panel.hear(true, "MCP only");
        assert_eq!(
            desktop.roundtables.borrow().as_slice(),
            &[("OpenDive parity".to_owned(), 2, false, false)]
        );

        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        panel.hear(true, "no");
        assert!(desktop.roundtables.borrow().is_empty());
        assert!(!panel.listen_in_active());
    }

    #[test]
    fn stopping_voice_cancels_pending_model_consent() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        panel.stop_by_voice();
        desktop.disclosure_finished.set(true);
        panel.hear(true, "start with configured models");
        assert!(desktop.roundtables.borrow().is_empty());
        assert!(panel.pending_model_invite.is_none());
    }

    #[test]
    fn microphone_failure_cancels_pending_model_consent() {
        let desktop = Rc::new(FakeDesktop::default());
        let mut panel = Panel::new(desktop.clone(), false);
        panel.start_listen_in("OpenDive parity", 2, true);
        panel.progress(Progress::MicrophoneFailed("Input failed.".into()));

        assert!(panel.pending_model_invite.is_none());
        assert!(panel.entries.iter().any(|entry| matches!(
            entry,
            super::Entry::Note { text, .. } if text.contains("microphone input failed")
        )));
        desktop.disclosure_finished.set(true);
        panel.hear(true, "start with configured models");
        assert!(desktop.roundtables.borrow().is_empty());
    }

    #[test]
    fn listen_in_without_mcp_clients_explains_mesh_version_requirement() {
        let status = super::listen_in_connection_update(&[]);

        assert!(status.contains("active agent host"));
        assert!(status.contains("same version"));
    }
}
