//! What the panel asks of the computer, and the shapes it is answered in.
//!
//! A quick request is answered at once. One that takes a while, such as looking at the screen or
//! working on a goal, is only started: its answer comes back later as a [`Message`], and so does
//! everything that happens on the way. The panel is told each message in turn, so the panel itself
//! never waits, and a test can tell it exactly what happened in exactly that order.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

pub use crate::agentbus::AgentBusStatus;
pub use crate::chrome_companion::ChromeCompanionStatus;
pub use crate::mesh_discovery::DiscoveredPeer as MeshCandidate;
pub use opendive_core::Sound;
pub use opendive_core::{Display, Ending, Mode, NoiseFilter, PhrasePause, PhraseSettings, Point, Size, SpeechThreshold, Spot, Step};
pub use opendive_model::codex::{Offered, State as CodexState};
pub use opendive_model::ollama::State as OllamaState;
pub use opendive_model::{Provider, Spent, VisionMode};
pub use opendive_platform::InputDevice as Microphone;

/// Said when something failed and gave no reason.
pub const NO_REASON: &str = "Something went wrong. The log in Settings may have details.";

/// The sentence to show for a failure: its own, or a plain one when it brought none.
pub fn message_of(error: &str) -> String {
    let error = error.trim();
    if error.is_empty() { NO_REASON.to_owned() } else { error.to_owned() }
}

/// A picture of the screen: commands point at pixels of `frame`.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub frame: Size,
    pub display: Display,
    /// The picture, as a JPEG.
    pub preview: Arc<[u8]>,
    pub took_ms: u64,
}

/// Voice input behavior saved on this computer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePreferences {
    pub activity: PhraseSettings,
    /// When true, recognized words go into the composer for review and editing before submission.
    pub review_transcript: bool,
    /// Explicit permission to send microphone audio or transcripts to a remote speech service.
    /// False keeps transcription on this computer and never sends the raw phrase to Realtime.
    pub allow_remote_audio: bool,
    /// Playback speed for spoken replies and live agent updates.
    pub speech_speed: SpeechSpeed,
}

/// The rate used for spoken feedback. The fastest setting is useful for listening to frequent
/// updates without making the audio queue grow faster than it can play.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpeechSpeed {
    #[default]
    Normal,
    Fast,
    Double,
}

impl SpeechSpeed {
    pub fn multiplier(self) -> f32 {
        match self {
            Self::Normal => 1.0,
            Self::Fast => 1.5,
            Self::Double => 2.0,
        }
    }
}

/// The setup saved in the app. The key itself never comes back: only how it ends, or nothing for
/// a short one or none. `model` is empty for the usual one, and `address` for all but a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub provider: Provider,
    pub model: String,
    pub key_end: String,
    pub address: String,
    pub vision_mode: VisionMode,
}

/// A setup to save. An empty key keeps the one saved for that provider and address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub provider: Provider,
    pub key: String,
    pub model: String,
    pub address: String,
    pub vision_mode: VisionMode,
}

/// The shortcut that shows the panel from any program, such as "Ctrl+Shift+Space".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summon {
    pub keys: String,
    /// Another program holds it, so it does nothing.
    pub taken: bool,
    /// It is the one the app comes with.
    pub usual: bool,
}

/// A separate global key that records while held and transcribes on release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushToTalk {
    pub keys: String,
    /// Another program holds it, so it cannot start recording.
    pub taken: bool,
}

/// How long the agent takes to move the pointer between two points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerSpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl PointerSpeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Slow => "Slow",
            Self::Normal => "Normal",
            Self::Fast => "Fast",
        }
    }

    pub fn milliseconds(self) -> u64 {
        match self {
            Self::Slow => 500,
            Self::Normal => 180,
            Self::Fast => 60,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Slow => 0,
            Self::Normal => 1,
            Self::Fast => 2,
        }
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Slow,
            2 => Self::Fast,
            _ => Self::Normal,
        }
    }
}

/// What the panel is shown with, from the shortcut or the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// The cursor goes in the box.
    Box,
    Settings,
}

/// What happens while something that was sent is worked on.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// The screen is being looked at and the model asked. Turns count from 1. `esc`: the Esc key
    /// will stop the run, as another program may hold it.
    Asking {
        turn: usize,
        esc: bool,
    },
    /// Provisional text from the model, shown while its answer is still being generated.
    TextDelta(String),
    /// The provisional reply is over; its draft can be removed before the answer is handled.
    Replied,
    /// A global push-to-talk key was pressed.
    PushToTalkDown,
    /// A global push-to-talk key was released; transcription is running.
    PushToTalkUp,
    /// Push-to-talk transcription has finished or its startup was cancelled.
    PushToTalkStopped,
    /// The mouse or desktop changed, so the provisional answer was discarded and a fresh screen will be asked about.
    Retrying,
    /// The person added a direction, so the provisional answer was discarded and the task will be re-asked.
    Redirected,
    /// A command, carried out or in dry-run only shown.
    Step(Step),
    /// A line the model wrote that could not be carried out.
    Problem {
        line: String,
        message: String,
    },
    /// The person has taken the mouse. Nothing is done until they have let go of it.
    Waiting,
    /// The next step is risky. It is left until it is approved by this number, or something else
    /// is said, which is a no.
    Approval {
        id: u64,
        question: String,
    },
    /// An answer was paid for: what it cost, and everything spent so far.
    Spent {
        spent: Spent,
        total: Spent,
    },
    /// Someone asked the run to stop, with the button or the Esc key. It ends before its next command.
    Stopping,
    /// The open microphone heard something said, which is being written down.
    Writing,
    /// What was said, written down. Empty when no words were in it.
    Heard(String),
    /// A locally transcribed phrase and its audio, only emitted after explicit remote-audio consent
    /// when the selected model is OpenAI Realtime.
    HeardAudio {
        words: String,
        audio: Sound,
    },
    /// A local-only cancellation recognized while speech output was playing.
    VoiceStop,
    LocalNote(String),
    /// A short update from an actual OpenDive agent session. Identity is the enrolled desktop name
    /// for a remote fleet member or the selected model label for the local run.
    AgentUpdate {
        identity: String,
        text: String,
    },
    /// A real public message posted by an MCP client to the user-started OpenDive agent room.
    AgentMessage {
        id: String,
        identity: String,
        text: String,
    },
    /// A durable message whose local model reply was already shown and spoken as transient deltas.
    AgentMessageStreamComplete {
        id: String,
        turn_id: String,
        identity: String,
        text: String,
    },
    /// A cumulative public model reply while it is being generated; it is not stored in the room.
    AgentMessageDelta {
        turn_id: String,
        identity: String,
        text: String,
    },
    /// One complete sentence from a live model reply, queued under the same Listen In mute control.
    AgentMessageSpeech {
        turn_id: String,
        sequence: u32,
        identity: String,
        text: String,
    },
    /// The transient model reply ended without a durable room message.
    AgentMessageStreamAborted {
        turn_id: String,
    },
    /// MCP processes connected to the active Listen In room and identities that have posted.
    AgentRoster {
        active: bool,
        connected: Vec<String>,
        observed: Vec<String>,
        models: Vec<String>,
    },
    /// What push-to-talk wrote down, left in the command box for review.
    PushToTalkHeard(String),
    /// What was said could not be written down, with why.
    Unheard(String),
    /// How loud the open microphone was, from 0 to 1, for each twentieth of a second since it was
    /// last told.
    Level(Vec<f32>),
    /// The open microphone has received no sound for five seconds. It stays open for hands-free use.
    NoSound {
        callbacks: u64,
        nonzero_values: u64,
    },
    /// The microphone has received sound after a no-input warning.
    SoundDetected,
    /// The microphone stream failed after it was opened.
    MicrophoneFailed(String),
    /// How much of the voice file has come, from 0 to 100.
    Fetching(usize),
}

/// What comes back to the panel later: the answer to something that takes a while, or something
/// that happened on the way.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    FleetInvite(crate::fleet::Invitation),
    FleetClosed(opendive_mesh::RunId),
    FleetTargets(Vec<crate::fleet::Target>),
    CameraInvite(crate::fleet::CameraInvite),
    CameraStarted(crate::fleet::CameraSession),
    CameraChanged(opendive_mesh::RunId),
    CameraEnded {
        id: opendive_mesh::RunId,
        state: crate::fleet::State,
    },
    FleetOverview {
        request_id: u64,
        rows: Vec<String>,
    },
    Progress(Progress),
    /// The shortcut or the tray showed the panel.
    Opened(Opening),
    /// The answer to [`Desktop::look`].
    Looked(Result<Shot, String>),
    /// The answer to [`Desktop::send`]: how a goal ended, or nothing for a single command.
    Sent(Result<Option<Ending>, String>),
    /// The answer to [`Desktop::ask_update`]: the version after this one, when there is one.
    Newer(Option<String>),
    /// The answer to [`Desktop::ask_codex`].
    Codex(CodexState),
    /// The answer to [`Desktop::ask_ollama`].
    Ollama(OllamaState),
    /// Tailscale peer candidates with filtered but untrusted route hints.
    /// None are paired or authorized.
    MeshCandidates {
        request_id: u64,
        result: Result<Vec<MeshCandidate>, String>,
    },
    /// Read-only health from the local AgentBus gateway.
    AgentBusStatus {
        request_id: u64,
        result: Result<AgentBusStatus, String>,
    },
    /// The answer to [`Desktop::get_voice`]: whether the voice file came, false when it was cancelled.
    Voice(Result<bool, String>),
    /// The answer to [`Desktop::listen`]: whether the microphone is open, false when the voice file
    /// must be downloaded first.
    Listened(Result<bool, String>),
}

/// The panel's side of the app. The real one works on this computer; tests use
/// [`crate::fakes::FakeDesktop`].
pub trait Desktop {
    fn mode(&self) -> Mode;
    fn set_mode(&self, mode: Mode) -> Result<(), String>;
    fn microphones(&self) -> Result<Vec<Microphone>, String>;
    fn microphone(&self) -> Option<Microphone>;
    fn set_microphone(&self, microphone: Option<Microphone>) -> Result<Option<Microphone>, String>;
    fn voice_language(&self) -> Option<String>;
    fn set_voice_language(&self, language: Option<&str>) -> Result<Option<String>, String>;
    fn pointer_speed(&self) -> PointerSpeed;
    fn set_pointer_speed(&self, speed: PointerSpeed) -> Result<PointerSpeed, String>;
    /// The name of the model that goals are sent to, or why none is set up.
    fn model(&self) -> Result<String, String>;
    /// The setup saved in the app, or nothing when none was.
    fn settings(&self) -> Option<Saved>;
    /// Local Chrome companion pairing and connection state, when supported by this desktop.
    fn chrome_companion_status(&self) -> Option<ChromeCompanionStatus> {
        None
    }
    /// Revokes the current Chrome session and creates a fresh one-time pairing code.
    fn reset_chrome_companion_pairing(&self) -> Result<(), String> {
        Err("Chrome companion pairing reset is unavailable on this desktop.".to_owned())
    }
    /// Voice input preferences, with defaults when none were saved.
    fn voice_preferences(&self) -> VoicePreferences {
        VoicePreferences::default()
    }
    /// Saves voice input preferences.
    fn save_voice_preferences(&self, _settings: VoicePreferences) -> Result<(), String> {
        Ok(())
    }
    /// Whether this enrolled mesh controller has a locally saved camera-preview approval.
    fn camera_auto_approved(&self, _controller_id: &str) -> bool {
        false
    }
    /// Number of saved camera-preview controller approvals on this computer.
    fn camera_auto_approval_count(&self) -> usize {
        0
    }
    /// Remembers one enrolled controller for future camera previews on this computer.
    fn remember_camera_controller(&self, _controller_id: &str) -> Result<(), String> {
        Err("Saved camera approvals are unavailable on this desktop.".to_owned())
    }
    /// Removes every saved camera-preview approval on this computer.
    fn clear_camera_approvals(&self) -> Result<(), String> {
        Err("Saved camera approvals are unavailable on this desktop.".to_owned())
    }
    /// Saves a setup, or says why it was not saved.
    fn save_settings(&self, change: Change) -> Result<(), String>;
    /// Deletes the saved setup, key and all.
    fn forget_settings(&self) -> Result<(), String>;
    /// Asks the Codex on this computer who is signed in. Answered with [`Message::Codex`].
    fn ask_codex(&self);
    /// Asks the Ollama on this computer which of its models read pictures. Answered with
    /// [`Message::Ollama`].
    fn ask_ollama(&self);
    fn shortcut(&self) -> Result<Summon, String>;
    /// Whether the panel can mute with M when it is focused. Text fields keep M for typing.
    fn mute_available(&self) -> bool {
        true
    }
    /// Changes the shortcut at once, to keys such as "ctrl+shift+Space" or, with nothing, the usual
    /// ones. When they cannot be used, says why, and the old ones still work.
    fn set_shortcut(&self, keys: Option<&str>) -> Result<Summon, String>;
    /// The optional push-to-talk key. Nothing when the feature is disabled.
    fn push_to_talk(&self) -> Result<Option<PushToTalk>, String>;
    /// Registers or disables the push-to-talk key.
    fn set_push_to_talk(&self, keys: Option<&str>) -> Result<Option<PushToTalk>, String>;
    /// Everything spent through the app on this computer.
    fn spent(&self) -> Spent;
    /// Asks whether a newer version is out. Answered with [`Message::Newer`].
    fn ask_update(&self);
    /// Opens the website in the browser, where the newest installer is.
    fn get_update(&self) -> Result<(), String>;
    /// Displays currently connected to the computer.
    fn displays(&self) -> Result<Vec<Display>, String>;
    /// Reads candidate metadata and filtered route hints from local Tailscale status.
    /// This never pairs or authorizes a peer.
    fn discover_mesh_candidates(&self, request_id: u64);
    /// Reads only the local AgentBus gateway's health fields. It does not claim or submit tasks.
    fn discover_agent_bus_status(&self, request_id: u64);
    fn discover_fleet(&self, _request_id: u64) {}
    /// The explicitly selected display, or the primary display by default.
    fn selected_display(&self) -> Option<u32>;
    /// Selects a display and invalidates any picture of the previous display.
    fn select_display(&self, id: u32) -> Result<(), String>;
    /// Takes a picture of the screen. Answered with [`Message::Looked`].
    fn look(&self);
    /// Sends what was written: a command, or a goal in plain words for the model. What happens on
    /// the way comes as [`Message::Progress`], and the end as [`Message::Sent`].
    fn send(&self, line: &str);
    /// Sends a finalized microphone phrase with its text. The default preserves text-only desktop
    /// implementations and test doubles.
    fn send_with_audio(&self, line: &str, _audio: Sound) {
        self.send(line);
    }
    /// Says more to the goal being worked on. False when no goal is: the words went nowhere.
    fn steer(&self, line: &str) -> bool;
    /// Says yes to the one risky step that was asked about with this number.
    fn approve(&self, id: u64);
    /// Ends the goal being worked on, before its next command.
    fn stop(&self);
    /// Opens the microphone, which listens until [`Desktop::stop_listening`]. Answered with
    /// [`Message::Listened`]: false, and it stays closed, when the voice file must be downloaded
    /// first. Reading the speech model off the disk takes a moment, so the window does not wait.
    fn listen(&self);
    /// Companion desktops may start muted to avoid responding to the same room.
    fn start_muted(&self) -> bool {
        false
    }
    /// Begins a recording tied to the configured global push-to-talk key.
    fn push_to_talk_down(&self);
    /// Ends a push-to-talk recording and starts transcription.
    fn push_to_talk_up(&self);
    /// Downloads the voice file. How far it is comes as progress, and the end as [`Message::Voice`].
    fn get_voice(&self);
    fn cancel_voice(&self);
    fn stop_listening(&self);
    /// Speaks a completed response with ElevenLabs when configured, or the computer's speech engine.
    fn speak(&self, _text: &str) {}
    /// Speaks at a selected rate. Implementations that do not support rate control keep normal
    /// speech behavior.
    fn speak_at_speed(&self, text: &str, _speed: SpeechSpeed) {
        self.speak(text);
    }
    /// Starts spoken disclosure and returns its completion ticket when playback can be tracked.
    /// `speech_completed` remains false if playback was interrupted or failed.
    fn speak_confirmable(&self, text: &str, speed: SpeechSpeed) -> Option<u64> {
        self.speak_at_speed(text, speed);
        None
    }
    /// When a tracked disclosure finished playing on this computer. Cancelled and failed speech has none.
    fn speech_completed_at(&self, _ticket: u64) -> Option<Instant> {
        None
    }
    /// Queues a short Listen In progress update without interrupting an utterance already playing.
    fn speak_live_update(&self, identity: &str, text: &str, speed: SpeechSpeed) {
        self.speak_at_speed(&format!("{identity}: {text}"), speed);
    }
    /// Queues one visible agent message without coalescing it with another message from that agent.
    fn speak_agent_message(&self, id: &str, identity: &str, text: &str, speed: SpeechSpeed) -> bool {
        let _ = id;
        self.speak_live_update(identity, text, speed);
        true
    }
    /// Assigns a local speech voice to a Listen In participant for this app session.
    fn assign_listen_in_voice(&self, _identity: &str, _voice_slot: u8) -> Result<(), String> {
        Err("Per-participant Listen In voices are not available on this desktop.".to_owned())
    }
    /// Opens the temporary room that connected OpenDive MCP clients can post into.
    fn start_roundtable(
        &self,
        _topic: &str,
        _max_agent_turns: u8,
        _include_configured_models: bool,
        _include_camera: bool,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Closes the temporary room and removes its messages from this computer.
    fn stop_roundtable(&self) {}
    /// Revokes the camera still permission for the current Listen In room.
    fn stop_roundtable_camera_sharing(&self) -> Result<(), String> {
        Err("Listen In camera sharing is not active on this desktop.".to_owned())
    }
    /// Stops any current spoken response.
    fn stop_speaking(&self) {}
    /// Opens the folder the log is in.
    fn open_logs(&self) -> Result<(), String>;
    fn minimize(&self);
    fn close(&self);
}
