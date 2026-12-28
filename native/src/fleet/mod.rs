//! Managed desktop invitations. An enrolled peer can request local review of a
//! single goal. No screen, microphone, model answer or input command is returned.
mod camera;
mod transport;

pub(crate) use camera::{
    CameraInvite, CameraSession, model_context_frame, roundtable_context_frame, roundtable_share_enabled, set_roundtable_share_enabled,
};

use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use opendive_core::roundtable::{
    RoundtableMessage, RoundtableSession, RoundtableStreamPage, RoundtableStreamSnapshot, RoundtableStreamState, RoundtableStreamUpdate,
};
use opendive_core::{Ending, Mode, Stop, Written};
use opendive_mesh::RunId;
use opendive_roundtable_store::McpClientSummary;
use serde::{Deserialize, Serialize};
use transport::{Fleet, Node, PORT, read, send};

use crate::desktop::{Message, Progress};
use crate::roundtable::{AgentRoundtable, ModelParticipantStatus, ModelParticipantSummary};
use crate::system::{Counter, Signal, Signals};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REVIEW: Duration = Duration::from_secs(90);
const LIMIT: Duration = Duration::from_secs(900);
// Four 600-character updates fit below the 16 KiB transport cap when the message page is held;
// mixed message frames carry only one stream update.
const MAX_SYNC_STREAM_UPDATES: usize = 4;
static ACTIVE: OnceLock<Arc<Fleet>> = OnceLock::new();
static STARTUP: Mutex<&str> = Mutex::new("Checking desktop enrollment. Try again in a moment.");
static REMOTE_ROOMS: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

#[derive(Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    StatusV2,
    StatusV3,
    OpenWall {
        version: String,
    },
    CameraPreview {
        version: String,
        session: RunId,
    },
    CameraStop {
        version: String,
        session: RunId,
    },
    Invite {
        version: String,
        goal: String,
    },
    RoundtableStart {
        version: String,
        session: RoundtableSession,
        grant: String,
        #[serde(default, skip_serializing_if = "is_false")]
        streaming: bool,
    },
    RoundtableModelInvite {
        version: String,
        session_id: String,
        grant: String,
        model_grant: String,
    },
    RoundtableModelGrantCheck {
        version: String,
        session_id: String,
        model_grant: String,
    },
    RoundtableGrantCheck {
        version: String,
        session_id: String,
        grant: String,
    },
    RoundtableStop {
        version: String,
        session_id: String,
        grant: String,
    },
    RoundtableBridge {
        version: String,
        session_id: String,
        grant: String,
        #[serde(default, skip_serializing_if = "is_false")]
        streaming: bool,
    },
    RoundtableRoster {
        version: String,
        session_id: String,
        grant: String,
    },
    RoundtableModelRoster {
        version: String,
        session_id: String,
        grant: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtableSyncFrame {
    after_id: Option<String>,
    messages: Vec<RoundtableMessage>,
    after_stream_cursor: u64,
    sent_stream_cursor: u64,
    streams: Vec<RoundtableStreamUpdate>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtableSyncReply {
    active: bool,
    cursor: Option<String>,
    messages: Vec<RoundtableMessage>,
    stream_cursor: u64,
    received_stream_cursor: u64,
    streams: Vec<RoundtableStreamUpdate>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRoundtableSyncFrame {
    after_id: Option<String>,
    messages: Vec<RoundtableMessage>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRoundtableSyncReply {
    active: bool,
    cursor: Option<String>,
    messages: Vec<RoundtableMessage>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtableRosterReply {
    active: bool,
    clients: Vec<McpClientSummary>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtableModelRosterReply {
    active: bool,
    models: Vec<RoundtableModelSummary>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtableModelSummary {
    model_label: String,
    status: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyReport {
    version: String,
    feeds: Vec<String>,
    bus: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    version: String,
    #[serde(default)]
    platform: Platform,
    #[serde(default)]
    capabilities: Vec<Capability>,
    feeds: Vec<String>,
    bus: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Platform {
    Windows,
    Macos,
    Linux,
    #[default]
    Unknown,
}

impl Platform {
    fn current() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "macos" => Self::Macos,
            "linux" => Self::Linux,
            _ => Self::Unknown,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Macos => "macOS",
            Self::Linux => "Linux",
            Self::Unknown => "OS unknown",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Capability {
    FleetGoalReview,
    CctvWall,
    AgentBusHealth,
    CameraCapture,
    ListenInRoom,
    ListenInRoster,
    ListenInStream,
}

impl Capability {
    fn label(self) -> &'static str {
        match self {
            Self::FleetGoalReview => "goal review",
            Self::CctvWall => "CCTV wall",
            Self::AgentBusHealth => "AgentBus health",
            Self::CameraCapture => "camera preview (local approval required)",
            Self::ListenInRoom => "live Listen In room",
            Self::ListenInRoster => "live Listen In participant roster",
            Self::ListenInStream => "live Listen In model streams",
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Review,
    Running,
    Busy,
    Declined,
    Expired,
    Done,
    Stopped,
    StopRequested,
    Failed,
    Incompatible,
    NoLocalHub,
    CameraUnavailable,
    Shown,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Review => "waiting for local approval",
            Self::Running => "running",
            Self::Busy => "busy",
            Self::Declined => "declined",
            Self::Expired => "request expired",
            Self::Done => "finished",
            Self::Stopped => "stopped",
            Self::StopRequested => "stop requested",
            Self::Failed => "could not finish",
            Self::Incompatible => "update OpenDive to the same version",
            Self::NoLocalHub => "no local CCTV hub",
            Self::CameraUnavailable => "camera preview unavailable on this node",
            Self::Shown => "dry run only",
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Running | Self::Review)
    }
}

#[derive(Clone)]
pub struct Invitation {
    pub id: RunId,
    pub from: String,
    pub goal: String,
    received: Instant,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation").field("id", &self.id).finish_non_exhaustive()
    }
}
impl PartialEq for Invitation {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Invitation {
    fn state(&self) -> State {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn decide(&self, next: State) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *state != State::Review {
            return false;
        }
        if self.received.elapsed() >= REVIEW {
            *state = State::Expired;
            return false;
        }
        *state = next;
        true
    }

    fn fail_approved_action(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *state == State::Done {
            *state = State::Failed;
        }
    }

    pub fn finish(&self, result: &Result<Option<Ending>, String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *state == State::Running {
            *state = match result {
                Ok(Some(Ending::Done { .. }) | None) => State::Done,
                Ok(Some(Ending::Shown)) => State::Shown,
                Ok(Some(Ending::Stopped)) => State::Stopped,
                _ => State::Failed,
            };
        }
    }

    fn disconnect(&self, signals: &Signals) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active() || *state == State::Expired {
            if state.active() {
                *state = State::Stopped;
            }
            signals.send(Signal::Panel(Message::FleetClosed(self.id)));
        }
    }
}

pub(crate) fn start(local: &Path, settings_path: &Path, participant_counter: Counter, signals: Signals, roundtable: Arc<AgentRoundtable>) {
    let folder = local.to_path_buf();
    let settings_path = settings_path.to_path_buf();
    thread::spawn(move || {
        let connect = || -> Result<_, &'static str> {
            let fleet = Fleet::load(&folder).map_err(|_| "Check this desktop’s enrollment and Tailscale connection.")?;
            let listener = TcpListener::bind(SocketAddr::new(fleet.local.address, PORT))
                .map_err(|_| "The fleet listener could not start on this desktop.")?;
            Ok((listener, Arc::new(fleet)))
        };
        // At login Tailscale can become available after the desktop. Only retry the
        // listener, never a user request.
        while folder.join("fleet").is_dir() {
            if ACTIVE.get().is_some() {
                return;
            }
            match connect() {
                Ok((listener, fleet)) => {
                    if ACTIVE.set(fleet.clone()).is_ok() {
                        crate::log::write(&format!("OpenDive fleet ready · {} enrolled peers · {VERSION}", fleet.peers.len()));
                        listen(listener, fleet, settings_path, participant_counter, signals, roundtable);
                    }
                    return;
                }
                Err(problem) => {
                    let mut last = STARTUP.lock().unwrap_or_else(|e| e.into_inner());
                    if *last != problem {
                        crate::log::write(problem);
                        *last = problem;
                    }
                }
            }
            thread::sleep(Duration::from_secs(20));
        }
        *STARTUP.lock().unwrap_or_else(|e| e.into_inner()) = "This desktop is not enrolled.";
    });
}

fn fleet() -> Result<&'static Fleet, String> {
    ACTIVE
        .get()
        .map(Arc::as_ref)
        .ok_or_else(|| STARTUP.lock().unwrap_or_else(|e| e.into_inner()).to_string())
}

fn listen(
    listener: TcpListener,
    fleet: Arc<Fleet>,
    settings_path: PathBuf,
    participant_counter: Counter,
    signals: Signals,
    roundtable: Arc<AgentRoundtable>,
) {
    let slots = Arc::new(Mutex::new(std::collections::HashMap::new()));
    for incoming in listener.incoming() {
        let Ok(socket) = incoming else {
            thread::sleep(Duration::from_secs(1));
            continue;
        };
        let Ok(addr) = socket.peer_addr() else { continue };
        let ip = addr.ip();
        if !fleet.peers.iter().any(|p| p.address == ip) {
            continue;
        }
        let mut active = slots.lock().unwrap_or_else(|e| e.into_inner());
        if !reserve_connection(&mut active, ip) {
            continue;
        }
        drop(active);
        let (fleet, settings_path, participant_counter, signals, slots, roundtable) = (
            fleet.clone(),
            settings_path.clone(),
            participant_counter.clone(),
            signals.clone(),
            slots.clone(),
            roundtable.clone(),
        );
        thread::spawn(move || {
            let _ = handle(&fleet, socket, &settings_path, &participant_counter, &signals, &roundtable);
            release_connection(&mut slots.lock().unwrap_or_else(|e| e.into_inner()), ip);
        });
    }
}

fn reserve_connection(slots: &mut std::collections::HashMap<IpAddr, usize>, ip: IpAddr) -> bool {
    const MAX_PER_PEER: usize = 2;
    const MAX_TOTAL: usize = 24;
    let active = slots.values().sum::<usize>();
    if active >= MAX_TOTAL || slots.get(&ip).copied().unwrap_or_default() >= MAX_PER_PEER {
        return false;
    }
    *slots.entry(ip).or_default() += 1;
    true
}

fn release_connection(slots: &mut std::collections::HashMap<IpAddr, usize>, ip: IpAddr) {
    if let Some(active) = slots.get_mut(&ip) {
        *active -= 1;
        if *active == 0 {
            slots.remove(&ip);
        }
    }
}

fn handle(
    fleet: &Fleet,
    socket: TcpStream,
    settings_path: &Path,
    participant_counter: &Counter,
    signals: &Signals,
    roundtable: &Arc<AgentRoundtable>,
) -> anyhow::Result<()> {
    let (node, mut stream) = fleet.accept(socket)?;
    match read(&mut stream)? {
        Request::Status => {
            let feeds = crate::cctv::status().unwrap_or_default();
            let bus_status = crate::agentbus::status().ok();
            send(
                &mut stream,
                &LegacyReport {
                    version: VERSION.to_owned(),
                    feeds,
                    bus: bus_status.map(|s| s.open),
                },
            )?;
        }
        Request::StatusV2 => {
            send(&mut stream, &fleet_report(false))?;
        }
        Request::StatusV3 => {
            send(&mut stream, &fleet_report(true))?;
        }
        Request::OpenWall { version } => {
            if version != VERSION {
                send(&mut stream, &State::Incompatible)?;
                return Ok(());
            }
            match crate::cctv::status() {
                Ok(feeds) if !feeds.is_empty() => {
                    review_with_action(&node.name, "open CCTV wall".into(), &mut stream, signals, crate::cctv::open_wall)?
                }
                _ => send(&mut stream, &State::NoLocalHub)?,
            }
        }
        Request::CameraPreview { version, session } => {
            if version != VERSION {
                send(&mut stream, &camera::Event::Incompatible { session })?;
                return Ok(());
            }
            stream.get_mut().set_read_timeout(Some(camera::CAMERA_READ_TIMEOUT))?;
            camera::serve(node, &fleet.local, session, &mut stream, signals)?;
        }
        Request::CameraStop { version, session } => {
            if version != VERSION {
                send(&mut stream, &State::Incompatible)?;
            } else if camera::request_stop(session, &node.name) {
                send(&mut stream, &State::Stopped)?;
            } else {
                send(&mut stream, &State::Failed)?;
            }
        }
        Request::Invite { version, goal } => {
            if version != VERSION {
                send(&mut stream, &State::Incompatible)?;
                return Ok(());
            }
            if !valid_goal(&goal) {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            }
            review(&node.name, goal, &mut stream, signals)?;
        }
        Request::RoundtableStart {
            version,
            session,
            grant,
            streaming,
        } => {
            if version != VERSION {
                send(&mut stream, &State::Incompatible)?;
                return Ok(());
            }
            let owner_id = node.id.as_str().to_owned();
            let owner = fleet.peers.iter().find(|peer| peer.id == node.id).cloned();
            let Some(owner) = owner else {
                send(&mut stream, &State::Failed)?;
                return Ok(());
            };
            if !confirm_grant_at_owner(fleet, &owner, &session.id, &grant) {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            }
            if roundtable.join_remote(&session, &owner_id, &grant).is_err() {
                send(&mut stream, &State::Busy)?;
                return Ok(());
            }
            send(&mut stream, &State::Running)?;
            start_remote_room(fleet.clone(), owner, session, grant, roundtable.clone(), streaming);
        }
        Request::RoundtableModelInvite {
            version,
            session_id,
            grant,
            model_grant,
        } => {
            if version != VERSION || !roundtable.is_remote_owner(&session_id, node.id.as_str(), &grant) {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            }
            let Some(owner) = fleet.peers.iter().find(|peer| peer.id == node.id).cloned() else {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            };
            if !confirm_model_grant_at_owner(fleet, &owner, &session_id, &model_grant) {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            }
            let result = roundtable
                .active_session(&session_id)
                .ok_or_else(|| "The OpenDive Listen In room is no longer active.".to_owned())
                .and_then(|session| {
                    crate::system::start_configured_model_participant(
                        roundtable.clone(),
                        settings_path,
                        Some(fleet.local.name.clone()),
                        session,
                        participant_counter.clone(),
                        None,
                    )
                    .map(|_| ())
                });
            send(&mut stream, &if result.is_ok() { State::Running } else { State::Failed })?;
            if let Err(error) = result {
                crate::log::write(&format!("configured model invite from {} was declined: {error}", node.name));
            }
        }
        Request::RoundtableModelGrantCheck {
            version,
            session_id,
            model_grant,
        } => {
            let allowed = version == VERSION && roundtable.claim_model_grant(&session_id, node.id.as_str(), &model_grant);
            send(&mut stream, &if allowed { State::Running } else { State::Declined })?;
        }
        Request::RoundtableGrantCheck {
            version,
            session_id,
            grant,
        } => {
            let valid =
                version == VERSION && roundtable.is_active(&session_id) && roundtable.has_node_grant(&session_id, node.id.as_str(), &grant);
            send(&mut stream, &if valid { State::Running } else { State::Declined })?;
        }
        Request::RoundtableStop {
            version,
            session_id,
            grant,
        } => {
            if version == VERSION {
                roundtable.leave_remote(&session_id, node.id.as_str(), &grant);
                send(&mut stream, &State::Stopped)?;
            } else {
                send(&mut stream, &State::Incompatible)?;
            }
        }
        Request::RoundtableRoster {
            version,
            session_id,
            grant,
        } => {
            if version != VERSION || !roundtable.is_remote_owner(&session_id, node.id.as_str(), &grant) {
                send(
                    &mut stream,
                    &RoundtableRosterReply {
                        active: false,
                        clients: Vec::new(),
                    },
                )?;
                return Ok(());
            }
            match roundtable.local_mcp_clients(&session_id) {
                Ok(clients) => send(&mut stream, &RoundtableRosterReply { active: true, clients })?,
                Err(_) => send(
                    &mut stream,
                    &RoundtableRosterReply {
                        active: false,
                        clients: Vec::new(),
                    },
                )?,
            }
        }
        Request::RoundtableModelRoster {
            version,
            session_id,
            grant,
        } => {
            if version != VERSION || !roundtable.is_remote_owner(&session_id, node.id.as_str(), &grant) {
                send(
                    &mut stream,
                    &RoundtableModelRosterReply {
                        active: false,
                        models: Vec::new(),
                    },
                )?;
                return Ok(());
            }
            match roundtable.local_model_participants(&session_id) {
                Ok(participants) => {
                    let models = participants
                        .into_iter()
                        .take(64)
                        .map(|participant| RoundtableModelSummary {
                            model_label: participant.label,
                            status: participant.status.label().to_owned(),
                        })
                        .collect();
                    send(&mut stream, &RoundtableModelRosterReply { active: true, models })?;
                }
                Err(_) => send(
                    &mut stream,
                    &RoundtableModelRosterReply {
                        active: false,
                        models: Vec::new(),
                    },
                )?,
            }
        }
        Request::RoundtableBridge {
            version,
            session_id,
            grant,
            streaming,
        } => {
            if version != VERSION {
                send(&mut stream, &State::Incompatible)?;
                return Ok(());
            }
            if !roundtable.has_node_grant(&session_id, node.id.as_str(), &grant) {
                send(&mut stream, &State::Declined)?;
                return Ok(());
            }
            send(&mut stream, &State::Running)?;
            if !streaming {
                loop {
                    let frame: LegacyRoundtableSyncFrame = match read(&mut stream) {
                        Ok(frame) => frame,
                        Err(_) => break,
                    };
                    match roundtable.sync_from_node(
                        &session_id,
                        node.id.as_str(),
                        &node.name,
                        &grant,
                        frame.after_id.as_deref(),
                        &frame.messages,
                        &[],
                        0,
                    ) {
                        Ok((page, _)) => {
                            if send(
                                &mut stream,
                                &LegacyRoundtableSyncReply {
                                    active: true,
                                    cursor: page.cursor,
                                    messages: page.messages,
                                },
                            )
                            .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => {
                            let _ = send(
                                &mut stream,
                                &LegacyRoundtableSyncReply {
                                    active: false,
                                    cursor: None,
                                    messages: Vec::new(),
                                },
                            );
                            break;
                        }
                    }
                }
                roundtable.abort_streams_from_node(&session_id, &node.name);
                return Ok(());
            }
            let mut sent_streams = std::collections::HashMap::new();
            loop {
                let frame: RoundtableSyncFrame = match read(&mut stream) {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                if frame.streams.len() > MAX_SYNC_STREAM_UPDATES {
                    break;
                }
                let sync = roundtable.sync_from_node(
                    &session_id,
                    node.id.as_str(),
                    &node.name,
                    &grant,
                    frame.after_id.as_deref(),
                    &frame.messages,
                    &frame.streams,
                    frame.after_stream_cursor,
                );
                let (page, stream_page) = match sync {
                    Ok(pages) => pages,
                    Err(_) => {
                        let _ = send(
                            &mut stream,
                            &RoundtableSyncReply {
                                active: false,
                                cursor: None,
                                messages: Vec::new(),
                                stream_cursor: frame.after_stream_cursor,
                                received_stream_cursor: frame.sent_stream_cursor,
                                streams: Vec::new(),
                            },
                        );
                        break;
                    }
                };
                let message_ids = page.messages.iter().map(|message| message.id.as_str()).collect::<Vec<_>>();
                let (streams, stream_cursor, defer_messages) = next_stream_updates(
                    &stream_page,
                    frame.after_stream_cursor,
                    Some(&node.name),
                    &message_ids,
                    &mut sent_streams,
                );
                let (messages, cursor) = if defer_messages {
                    (Vec::new(), frame.after_id.clone())
                } else {
                    (page.messages, page.cursor)
                };
                let reply = RoundtableSyncReply {
                    active: true,
                    cursor,
                    messages,
                    stream_cursor,
                    received_stream_cursor: frame.sent_stream_cursor,
                    streams,
                };
                if send(&mut stream, &reply).is_err() {
                    break;
                }
            }
            // A TCP read failure can be a brief reconnect; keep streams alive through the
            // client's retry window and let the store's idle TTL abort genuinely stale turns.
        }
    }
    Ok(())
}

fn fleet_report(include_listen_in_roster: bool) -> Report {
    let feeds = crate::cctv::status().unwrap_or_default();
    let bus_status = crate::agentbus::status().ok();
    let mut capabilities = vec![Capability::FleetGoalReview];
    if !feeds.is_empty() {
        capabilities.push(Capability::CctvWall);
    }
    if bus_status.is_some() {
        capabilities.push(Capability::AgentBusHealth);
    }
    if cfg!(target_os = "macos") {
        capabilities.push(Capability::CameraCapture);
    }
    capabilities.push(Capability::ListenInRoom);
    if include_listen_in_roster {
        capabilities.push(Capability::ListenInRoster);
        capabilities.push(Capability::ListenInStream);
    }
    Report {
        version: VERSION.to_owned(),
        platform: Platform::current(),
        capabilities,
        feeds,
        bus: bus_status.map(|status| status.open),
    }
}

pub(crate) fn start_listen_in(session: RoundtableSession, roundtable: Arc<AgentRoundtable>, include_configured_models: bool) {
    thread::spawn(move || {
        let fleet = loop {
            if !roundtable.is_active(&session.id) {
                return;
            }
            if let Some(fleet) = ACTIVE.get().cloned() {
                break fleet;
            }
            thread::sleep(Duration::from_millis(500));
        };
        thread::scope(|scope| {
            for node in &fleet.peers {
                let node = node.clone();
                let fleet = fleet.clone();
                let session = session.clone();
                let roundtable = roundtable.clone();
                scope.spawn(move || start_listen_in_on(&fleet, &node, &session, roundtable, include_configured_models));
            }
        });
    });
}

fn start_listen_in_on(
    fleet: &Fleet,
    node: &Node,
    session: &RoundtableSession,
    roundtable: Arc<AgentRoundtable>,
    include_configured_models: bool,
) {
    if !roundtable.is_active(&session.id) {
        return;
    }
    let Ok(mut status_stream) = fleet.connect(node) else { return };
    if send(&mut status_stream, &Request::StatusV2).is_err() {
        return;
    }
    let Ok(report) = read::<Report>(&mut status_stream) else { return };
    drop(status_stream);
    if report.version != VERSION {
        let node_name = node
            .name
            .chars()
            .filter(|character| !character.is_control())
            .take(80)
            .collect::<String>();
        let reported_version = report
            .version
            .chars()
            .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+'))
            .take(32)
            .collect::<String>();
        crate::log::write(&format!(
            "Listen In skipped enrolled node {node_name}: OpenDive {reported_version} is running, but the room owner requires {VERSION}."
        ));
        return;
    }
    if !report.capabilities.contains(&Capability::ListenInRoom) {
        crate::log::write(&format!(
            "Listen In skipped enrolled node {}: it does not advertise Listen In room support.",
            node.name
                .chars()
                .filter(|character| !character.is_control())
                .take(80)
                .collect::<String>()
        ));
        return;
    }
    let (supports_roster, supports_streaming) = remote_listen_in_capabilities(fleet, node);
    let Ok(grant) = roundtable.grant_to_node(&session.id, node.id.as_str()) else {
        return;
    };
    let model_grant = if include_configured_models {
        roundtable.grant_model_to_node(&session.id, node.id.as_str()).ok()
    } else {
        None
    };
    let Ok(mut stream) = fleet.connect(node) else { return };
    if send(
        &mut stream,
        &Request::RoundtableStart {
            version: VERSION.to_owned(),
            session: session.clone(),
            grant: grant.clone(),
            streaming: supports_streaming,
        },
    )
    .is_ok()
    {
        if read::<State>(&mut stream).is_ok_and(|state| state == State::Running) {
            if supports_roster {
                let supports_model_roster = update_remote_model_roster(fleet, node, &session, &grant, roundtable.clone()).unwrap_or(false);
                start_remote_presence_on(
                    fleet.clone(),
                    node.clone(),
                    session.clone(),
                    grant.clone(),
                    roundtable.clone(),
                    supports_model_roster,
                );
            }
            if let Some(model_grant) = model_grant
                && let Ok(mut invite) = fleet.connect(node)
                && send(
                    &mut invite,
                    &Request::RoundtableModelInvite {
                        version: VERSION.to_owned(),
                        session_id: session.id.clone(),
                        grant,
                        model_grant,
                    },
                )
                .is_ok()
            {
                let _ = read::<State>(&mut invite);
            }
        }
    }
}

fn remote_listen_in_capabilities(fleet: &Fleet, node: &Node) -> (bool, bool) {
    let Ok(mut stream) = fleet.connect_with_timeout(node, Duration::from_secs(2)) else {
        return (false, false);
    };
    if send(&mut stream, &Request::StatusV3).is_err() {
        return (false, false);
    }
    read::<Report>(&mut stream).map_or((false, false), |report| {
        if report.version != VERSION {
            return (false, false);
        }
        (
            report.capabilities.contains(&Capability::ListenInRoster),
            report.capabilities.contains(&Capability::ListenInStream),
        )
    })
}

fn start_remote_presence_on(
    fleet: Fleet,
    node: Node,
    session: RoundtableSession,
    grant: String,
    roundtable: Arc<AgentRoundtable>,
    supports_model_roster: bool,
) {
    thread::spawn(move || {
        let mut disconnected_at = None;
        while roundtable.is_active(&session.id) {
            let result = (|| -> anyhow::Result<bool> {
                let mut stream = fleet.connect_with_timeout(&node, Duration::from_secs(2))?;
                send(
                    &mut stream,
                    &Request::RoundtableRoster {
                        version: VERSION.to_owned(),
                        session_id: session.id.clone(),
                        grant: grant.clone(),
                    },
                )?;
                let reply: RoundtableRosterReply = read(&mut stream)?;
                if !reply.active {
                    return Ok(false);
                }
                roundtable
                    .update_remote_mcp_clients(&session.id, &node.name, &reply.clients)
                    .map_err(anyhow::Error::msg)?;
                if supports_model_roster && !update_remote_model_roster(&fleet, &node, &session, &grant, roundtable.clone())? {
                    return Ok(false);
                }
                Ok(true)
            })();
            match result {
                Ok(true) => disconnected_at = None,
                Ok(false) => break,
                Err(_) => {
                    let since = disconnected_at.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(5) {
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
        roundtable.clear_remote_mcp_clients(&session.id, &node.name);
        roundtable.clear_remote_model_participants(&session.id, &node.name);
    });
}

fn update_remote_model_roster(
    fleet: &Fleet,
    node: &Node,
    session: &RoundtableSession,
    grant: &str,
    roundtable: Arc<AgentRoundtable>,
) -> anyhow::Result<bool> {
    let mut stream = fleet.connect_with_timeout(node, Duration::from_secs(2))?;
    send(
        &mut stream,
        &Request::RoundtableModelRoster {
            version: VERSION.to_owned(),
            session_id: session.id.clone(),
            grant: grant.to_owned(),
        },
    )?;
    let reply: RoundtableModelRosterReply = read(&mut stream)?;
    if !reply.active {
        return Ok(false);
    }
    let models = reply
        .models
        .into_iter()
        .take(64)
        .filter_map(|model| {
            let status = ModelParticipantStatus::from_label(&model.status)?;
            Some(ModelParticipantSummary {
                node: None,
                label: model.model_label,
                status,
            })
        })
        .collect::<Vec<_>>();
    roundtable
        .update_remote_model_participants(&session.id, &node.name, &models)
        .map_err(anyhow::Error::msg)?;
    Ok(true)
}

fn confirm_grant_at_owner(fleet: &Fleet, owner: &Node, session_id: &str, grant: &str) -> bool {
    let Ok(mut stream) = fleet.connect_with_timeout(owner, Duration::from_secs(2)) else {
        return false;
    };
    send(
        &mut stream,
        &Request::RoundtableGrantCheck {
            version: VERSION.to_owned(),
            session_id: session_id.to_owned(),
            grant: grant.to_owned(),
        },
    )
    .is_ok()
        && read::<State>(&mut stream).is_ok_and(|state| state == State::Running)
}

fn confirm_model_grant_at_owner(fleet: &Fleet, owner: &Node, session_id: &str, model_grant: &str) -> bool {
    let Ok(mut stream) = fleet.connect_with_timeout(owner, Duration::from_secs(2)) else {
        return false;
    };
    send(
        &mut stream,
        &Request::RoundtableModelGrantCheck {
            version: VERSION.to_owned(),
            session_id: session_id.to_owned(),
            model_grant: model_grant.to_owned(),
        },
    )
    .is_ok()
        && read::<State>(&mut stream).is_ok_and(|state| state == State::Running)
}

pub(crate) fn stop_listen_in(session_id: &str, roundtable: &AgentRoundtable) {
    let Some(fleet) = ACTIVE.get().cloned() else { return };
    let stops = fleet
        .peers
        .iter()
        .filter_map(|node| {
            roundtable
                .grant_for_node(session_id, node.id.as_str())
                .map(|grant| (node.clone(), grant))
        })
        .collect::<Vec<_>>();
    let session_id = session_id.to_owned();
    thread::spawn(move || {
        thread::scope(|scope| {
            for (node, grant) in stops {
                let fleet = fleet.clone();
                let session_id = session_id.clone();
                scope.spawn(move || {
                    if let Ok(mut stream) = fleet.connect(&node) {
                        let _ = send(
                            &mut stream,
                            &Request::RoundtableStop {
                                version: VERSION.to_owned(),
                                session_id,
                                grant,
                            },
                        );
                        let _ = read::<State>(&mut stream);
                    }
                });
            }
        });
    });
}

fn start_remote_room(
    fleet: Fleet,
    owner: Node,
    session: RoundtableSession,
    grant: String,
    roundtable: Arc<AgentRoundtable>,
    streaming: bool,
) {
    let worker_key = format!("{}:{}", session.id, owner.id.as_str());
    let workers = REMOTE_ROOMS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    if !workers.lock().unwrap_or_else(|error| error.into_inner()).insert(worker_key.clone()) {
        return;
    }
    thread::spawn(move || {
        let owner_id = owner.id.as_str().to_owned();
        let mut sent_cursor = None;
        let mut received_cursor = None;
        let mut sent_stream_cursor = 0;
        let mut received_stream_cursor = 0;
        let mut sent_streams = std::collections::HashMap::new();
        let mut disconnected_at = None;
        while roundtable.is_remote_owner(&session.id, &owner_id, &grant) {
            match sync_remote_room(
                &fleet,
                &owner,
                &session,
                &grant,
                &owner_id,
                &roundtable,
                streaming,
                &mut sent_cursor,
                &mut received_cursor,
                &mut sent_stream_cursor,
                &mut received_stream_cursor,
                &mut sent_streams,
                &mut disconnected_at,
            ) {
                Ok(active) if active => {}
                Ok(_) => break,
                Err(_) => {
                    let since = disconnected_at.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(5) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(300));
                }
            }
        }
        roundtable.leave_remote(&session.id, &owner_id, &grant);
        workers.lock().unwrap_or_else(|error| error.into_inner()).remove(&worker_key);
    });
}

fn sync_remote_room(
    fleet: &Fleet,
    owner: &Node,
    session: &RoundtableSession,
    grant: &str,
    owner_id: &str,
    roundtable: &AgentRoundtable,
    streaming: bool,
    sent_cursor: &mut Option<String>,
    received_cursor: &mut Option<String>,
    sent_stream_cursor: &mut u64,
    received_stream_cursor: &mut u64,
    sent_streams: &mut std::collections::HashMap<(Option<String>, String), (u32, String)>,
    disconnected_at: &mut Option<Instant>,
) -> anyhow::Result<bool> {
    let mut stream = fleet.connect_with_timeout(owner, Duration::from_secs(2))?;
    send(
        &mut stream,
        &Request::RoundtableBridge {
            version: VERSION.to_owned(),
            session_id: session.id.clone(),
            grant: grant.to_owned(),
            streaming,
        },
    )?;
    if read::<State>(&mut stream)? != State::Running {
        return Ok(false);
    }
    *disconnected_at = None;
    if streaming {
        // The next page after reconnect must resend a cumulative snapshot if a frame was lost.
        sent_streams.clear();
    }
    if !streaming {
        loop {
            if !roundtable.is_remote_owner(&session.id, owner_id, grant) {
                return Ok(false);
            }
            let outbound = roundtable
                .remote_page(&session.id, owner_id, grant, sent_cursor.as_deref(), 8)
                .map_err(anyhow::Error::msg)?;
            send(
                &mut stream,
                &LegacyRoundtableSyncFrame {
                    after_id: received_cursor.clone(),
                    messages: outbound.messages,
                },
            )?;
            let reply: LegacyRoundtableSyncReply = read(&mut stream)?;
            if !reply.active {
                return Ok(false);
            }
            roundtable
                .ingest_owner_messages(&session.id, owner_id, grant, &owner.name, &reply.messages)
                .map_err(anyhow::Error::msg)?;
            *sent_cursor = outbound.cursor;
            *received_cursor = reply.cursor;
            thread::sleep(Duration::from_millis(250));
        }
    }
    loop {
        if !roundtable.is_remote_owner(&session.id, owner_id, grant) {
            return Ok(false);
        }
        let outbound = roundtable
            .remote_page(&session.id, owner_id, grant, sent_cursor.as_deref(), 8)
            .map_err(anyhow::Error::msg)?;
        let stream_page = roundtable
            .remote_stream_page(&session.id, owner_id, grant, *sent_stream_cursor)
            .map_err(anyhow::Error::msg)?;
        let mut next_sent_streams = sent_streams.clone();
        let message_ids = outbound.messages.iter().map(|message| message.id.as_str()).collect::<Vec<_>>();
        let (streams, next_sent_stream_cursor, defer_messages) =
            next_stream_updates(&stream_page, *sent_stream_cursor, None, &message_ids, &mut next_sent_streams);
        send(
            &mut stream,
            &RoundtableSyncFrame {
                after_id: received_cursor.clone(),
                messages: if defer_messages { Vec::new() } else { outbound.messages.clone() },
                after_stream_cursor: *received_stream_cursor,
                sent_stream_cursor: next_sent_stream_cursor,
                streams,
            },
        )?;
        let reply: RoundtableSyncReply = read(&mut stream)?;
        if !reply.active {
            return Ok(false);
        }
        roundtable
            .ingest_owner_stream_updates(&session.id, owner_id, grant, &owner.name, &reply.streams)
            .map_err(anyhow::Error::msg)?;
        roundtable
            .ingest_owner_messages(&session.id, owner_id, grant, &owner.name, &reply.messages)
            .map_err(anyhow::Error::msg)?;
        if !defer_messages {
            *sent_cursor = outbound.cursor;
        }
        *received_cursor = reply.cursor;
        *sent_stream_cursor = reply.received_stream_cursor;
        *received_stream_cursor = reply.stream_cursor;
        *sent_streams = next_sent_streams;
        thread::sleep(Duration::from_millis(250));
    }
}

fn next_stream_updates(
    page: &RoundtableStreamPage,
    after_cursor: u64,
    exclude_source: Option<&str>,
    preferred_message_ids: &[&str],
    sent: &mut std::collections::HashMap<(Option<String>, String), (u32, String)>,
) -> (Vec<RoundtableStreamUpdate>, u64, bool) {
    let has_matching_complete = page.updates.iter().any(|snapshot| {
        snapshot.cursor > after_cursor
            && snapshot.state == RoundtableStreamState::Complete
            && snapshot.message_id.as_deref().is_some_and(|id| preferred_message_ids.contains(&id))
            && !exclude_source.is_some_and(|source| snapshot.source_node.as_deref() == Some(source))
            && sent
                .get(&stream_snapshot_key(snapshot))
                .is_none_or(|(sequence, _)| *sequence < snapshot.sequence)
    });
    let limit = if has_matching_complete || preferred_message_ids.is_empty() {
        MAX_SYNC_STREAM_UPDATES
    } else {
        1
    };
    let snapshots = page
        .updates
        .iter()
        .filter(|snapshot| {
            snapshot.cursor > after_cursor
                && !exclude_source.is_some_and(|source| snapshot.source_node.as_deref() == Some(source))
                && sent
                    .get(&stream_snapshot_key(snapshot))
                    .is_none_or(|(sequence, _)| *sequence < snapshot.sequence)
        })
        .take(limit)
        .collect::<Vec<_>>();
    let mut cursor = after_cursor;
    let mut updates = Vec::with_capacity(snapshots.len());
    for snapshot in snapshots {
        let key = stream_snapshot_key(snapshot);
        let previous = sent.get(&key);
        let (delta, replace_text) = match previous {
            Some((_, prior_text)) if snapshot.text.starts_with(prior_text) => (snapshot.text[prior_text.len()..].to_owned(), false),
            Some(_) => (snapshot.text.clone(), true),
            None => (snapshot.text.clone(), true),
        };
        updates.push(RoundtableStreamUpdate {
            session_id: snapshot.session_id.clone(),
            turn_id: snapshot.turn_id.clone(),
            source_node: snapshot.source_node.clone(),
            model_label: snapshot.model_label.clone(),
            sequence: snapshot.sequence,
            delta: if snapshot.state == RoundtableStreamState::Complete {
                String::new()
            } else {
                delta
            },
            replace_text,
            state: snapshot.state,
            final_text: (snapshot.state == RoundtableStreamState::Complete).then(|| snapshot.text.clone()),
            message_id: snapshot.message_id.clone(),
        });
        sent.insert(key, (snapshot.sequence, snapshot.text.clone()));
        cursor = snapshot.cursor;
    }
    if updates.is_empty() {
        cursor = page.cursor.max(after_cursor);
    }
    (updates, cursor, has_matching_complete)
}

fn stream_snapshot_key(snapshot: &RoundtableStreamSnapshot) -> (Option<String>, String) {
    (snapshot.source_node.clone(), snapshot.turn_id.clone())
}

fn review<S: std::io::Read + std::io::Write>(node: &str, goal: String, stream: &mut S, signals: &Signals) -> anyhow::Result<()> {
    review_with_action(node, goal, stream, signals, || Ok(()))
}

fn review_with_action<S, F>(node: &str, goal: String, stream: &mut S, signals: &Signals, on_approve: F) -> anyhow::Result<()>
where
    S: std::io::Read + std::io::Write,
    F: FnOnce() -> Result<(), String>,
{
    let invite = Invitation {
        id: RunId::random()?,
        from: node.to_owned(),
        goal,
        received: Instant::now(),
        state: Arc::new(Mutex::new(State::Review)),
    };
    signals.send(Signal::Panel(Message::FleetInvite(invite.clone())));
    signals.send(Signal::Call);
    let mut on_approve = Some(on_approve);
    let outcome = (|| -> anyhow::Result<()> {
        loop {
            if invite.received.elapsed() >= REVIEW && invite.state() == State::Review {
                invite.decide(State::Expired);
            }
            let state = apply_approved_action(invite.state(), &mut on_approve);
            if state == State::Failed {
                invite.fail_approved_action();
            }
            send(stream, &state)?;
            if !state.active() || invite.received.elapsed() >= LIMIT || !read::<bool>(stream)? {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    })();
    invite.disconnect(signals);
    outcome
}

fn apply_approved_action<F>(state: State, action: &mut Option<F>) -> State
where
    F: FnOnce() -> Result<(), String>,
{
    if state != State::Done {
        return state;
    }
    match action.take() {
        Some(action) => {
            if action().is_err() {
                State::Failed
            } else {
                State::Done
            }
        }
        None => State::Done,
    }
}

fn valid_goal(goal: &str) -> bool {
    !goal.is_empty()
        && goal == goal.trim()
        && goal.len() <= 1024
        && !goal
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        && !is_command(goal)
        && matches!(Written::read(goal), Written::Goal)
}

#[derive(Clone, Debug)]
pub struct Target {
    pub name: String,
    pub stop: Stop,
}
impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

fn summary(f: &Fleet, node: &Node) -> anyhow::Result<String> {
    let mut stream = f.connect(node)?;
    send(&mut stream, &Request::StatusV2)?;
    let report: Report = match read(&mut stream) {
        Ok(report) => report,
        Err(_) => {
            // Older peers do not know StatusV2. Reconnect with the original bounded,
            // read-only request, whose response shape remains unchanged for old clients.
            drop(stream);
            let mut legacy = f.connect(node)?;
            send(&mut legacy, &Request::Status)?;
            let report: LegacyReport = read(&mut legacy)?;
            Report {
                version: report.version,
                platform: Platform::Unknown,
                capabilities: Vec::new(),
                feeds: report.feeds,
                bus: report.bus,
            }
        }
    };
    anyhow::ensure!(report.version.len() <= 32 && report.version.bytes().all(|b| b.is_ascii_digit() || b == b'.'));
    let matched = if report.version == VERSION {
        "same version"
    } else {
        "version differs"
    };
    let capabilities = if report.capabilities.is_empty() {
        "legacy capability report".to_owned()
    } else {
        report
            .capabilities
            .iter()
            .map(|capability| capability.label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let bus = match report.bus {
        Some(true) => "AgentBus open",
        Some(false) => "AgentBus closed",
        None => "AgentBus unavailable",
    };
    let mut row = format!(
        "{} · {} · {} · {matched} · {bus} · capabilities: {capabilities}",
        node.name,
        report.platform.label(),
        report.version
    );
    for feed in report.feeds.iter().take(32) {
        if feed.len() <= 256 && !feed.chars().any(char::is_control) {
            row.push_str(&format!("\nCCTV · {feed}"));
        }
    }
    Ok(row)
}

pub fn overview() -> Vec<String> {
    let mut rows = vec![format!("This desktop · OpenDive {VERSION}")];
    match crate::cctv::status() {
        Ok(feeds) if !feeds.is_empty() => rows.extend(feeds.into_iter().map(|f| format!("CCTV · {f}"))),
        _ => rows.push("No local CCTV feeds available.".to_string()),
    }
    match fleet() {
        Ok(f) => thread::scope(|s| {
            let checks: Vec<_> = f.peers.iter().map(|node| (node, s.spawn(move || summary(f, node)))).collect();
            for (node, result) in checks {
                rows.push(
                    result
                        .join()
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_else(|| format!("{} · unavailable or identity check failed", node.name)),
                );
            }
        }),
        Err(problem) => rows.push(problem),
    }
    rows
}

fn task(f: &Fleet, node: &Node, goal: &str, stop: &Stop, individual: &Stop, signals: &Signals) -> anyhow::Result<State> {
    let mut stream = f.connect(node)?;
    if stop.asked() || individual.asked() {
        return Ok(State::Stopped);
    }
    send(
        &mut stream,
        &Request::Invite {
            version: VERSION.into(),
            goal: goal.into(),
        },
    )?;
    let mut last = None;
    let began = Instant::now();
    loop {
        let state: State = read(&mut stream)?;
        if !state.active() {
            return Ok(state);
        }
        if last != Some(state) {
            last = Some(state);
            signals.send(Signal::Panel(Message::Progress(Progress::AgentUpdate {
                identity: node.name.clone(),
                text: state.label().to_owned(),
            })));
        }
        let keep = !stop.asked() && !individual.asked() && began.elapsed() < LIMIT;
        send(&mut stream, &keep)?;
        if !keep {
            return Ok(State::StopRequested);
        }
    }
}

fn open_wall_on(f: &Fleet, node: &Node, stop: &Stop, individual: &Stop, signals: &Signals) -> anyhow::Result<State> {
    let mut stream = f.connect(node)?;
    send(&mut stream, &Request::OpenWall { version: VERSION.into() })?;
    let began = Instant::now();
    let mut last = None;
    loop {
        let state: State = read(&mut stream)?;
        if !state.active() {
            return Ok(state);
        }
        if last != Some(state) {
            last = Some(state);
            signals.send(Signal::Panel(Message::Progress(Progress::AgentUpdate {
                identity: node.name.clone(),
                text: format!("CCTV wall · {}", state.label()),
            })));
        }
        let keep = !stop.asked() && !individual.asked() && began.elapsed() < LIMIT;
        send(&mut stream, &keep)?;
        if !keep {
            return Ok(State::StopRequested);
        }
    }
}

enum Action<'a> {
    Wall,
    RemoteWall(String),
    RemoteCamera(String),
    Status,
    Invite(&'a str, &'a str),
}

fn parse(line: &str) -> Option<Action<'_>> {
    let line = line.trim();
    let lower = line.to_ascii_lowercase();
    let normalized = lower.trim_end_matches(['.', '!', '?']).trim();
    for prefix in [
        "open cctv wall on ",
        "open the cctv wall on ",
        "open cctv walls on ",
        "open the cctv walls on ",
    ] {
        if let Some(selector) = normalized.strip_prefix(prefix) {
            let selector = match selector.trim() {
                "all desktops" | "all nodes" | "the fleet" => "all".to_owned(),
                selector => selector.to_owned(),
            };
            return Some(Action::RemoteWall(selector.trim().to_owned()));
        }
    }
    for prefix in ["open camera preview on ", "open webcam preview on ", "show camera from "] {
        if let Some(selector) = normalized.strip_prefix(prefix) {
            let selector = selector.trim();
            let selector = if matches!(selector, "all nodes" | "all desktops" | "the fleet") {
                "all"
            } else {
                selector
            };
            return Some(Action::RemoteCamera(selector.to_owned()));
        }
    }
    match lower.trim_end_matches(['.', '!', '?']).trim() {
        "fleet status" | "mesh status" | "check the fleet" | "check my fleet" | "check cctv" | "cctv status" | "check the cameras"
        | "camera status" => return Some(Action::Status),
        "open cctv" | "open the cctv wall" | "show the cctv wall" | "show cctv" | "open cctv wall" => return Some(Action::Wall),
        _ => {}
    }
    for prefix in ["ask the fleet to ", "ask all desktops to ", "on all desktops, ", "on all desktops "] {
        if lower.starts_with(prefix) {
            return Some(Action::Invite("all", line[prefix.len()..].trim()));
        }
    }
    if let Some(rest) = lower.strip_prefix("fleet ") {
        if let Some(delimiter) = rest.find(':').into_iter().chain(rest.find(" to ")).min() {
            let offset = "fleet ".len() + delimiter;
            let size = if line.as_bytes()[offset] == b':' { 1 } else { 4 };
            return Some(Action::Invite(line["fleet ".len()..offset].trim(), line[offset + size..].trim()));
        }
        return Some(Action::Invite("", ""));
    }
    None
}

fn is_command(line: &str) -> bool {
    parse(line).is_some()
}

fn select<'a>(f: &'a Fleet, selector: &str) -> Result<Vec<&'a Node>, String> {
    if selector.eq_ignore_ascii_case("all") {
        return Ok(f.peers.iter().collect());
    }
    let mut selected: Vec<&Node> = Vec::new();
    for word in selector
        .split([',', ' '])
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("and"))
    {
        let node = f
            .peers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(word))
            .ok_or("Unknown desktop. Say “fleet status” to see enrolled names. No goal was sent.")?;
        if !selected.iter().any(|n| n.id == node.id) {
            selected.push(node)
        }
    }
    if selected.is_empty() {
        return Err("Choose a desktop or use “Ask the fleet to…”.".into());
    }
    Ok(selected)
}

pub(crate) fn command(line: &str, mode: Mode, stop: &Stop, signals: &Signals) -> Option<Result<Ending, String>> {
    let action = parse(line)?;
    let note = |text: String| signals.send(Signal::Panel(Message::Progress(Progress::LocalNote(text))));
    let update = |identity: String, text: String| signals.send(Signal::Panel(Message::Progress(Progress::AgentUpdate { identity, text })));
    Some((|| {
        let summary = match action {
            Action::Wall => {
                if mode == Mode::DryRun {
                    note("Would open the local CCTV wall.".into());
                    return Ok(Ending::Shown);
                }
                crate::cctv::open_wall()?;
                "Opened the local CCTV wall.".to_string()
            }
            Action::RemoteWall(selector) => {
                let f = fleet()?;
                let nodes = select(f, &selector)?;
                let names = nodes.iter().map(|node| node.name.as_str()).collect::<Vec<_>>().join(", ");
                if mode == Mode::DryRun {
                    note(format!("Would request local approval to open the CCTV wall on {names}."));
                    return Ok(Ending::Shown);
                }
                let targets: Vec<_> = nodes
                    .iter()
                    .map(|node| Target {
                        name: node.name.clone(),
                        stop: Stop::default(),
                    })
                    .collect();
                signals.send(Signal::Panel(Message::FleetTargets(targets.clone())));
                let results = thread::scope(|scope| {
                    nodes
                        .into_iter()
                        .zip(&targets)
                        .map(|(node, target)| {
                            scope.spawn(move || {
                                let state = open_wall_on(f, node, stop, &target.stop, signals).unwrap_or(State::Failed);
                                update(node.name.clone(), format!("CCTV wall · {}", state.label()));
                                state
                            })
                        })
                        .collect::<Vec<_>>()
                        .into_iter()
                        .map(|run| run.join().unwrap_or(State::Failed))
                        .collect::<Vec<_>>()
                });
                if stop.asked() {
                    return Ok(Ending::Stopped);
                }
                let opened = results.iter().filter(|state| **state == State::Done).count();
                format!(
                    "The CCTV wall opened on {opened} of {} desktops after local approval.",
                    results.len()
                )
            }
            Action::RemoteCamera(selector) => {
                let f = fleet()?;
                if selector.eq_ignore_ascii_case("all") {
                    return Err("Choose one enrolled camera node by name. OpenDive will preview it only on this desktop.".into());
                }
                let nodes = select(f, &selector)?;
                if nodes.len() != 1 {
                    return Err("Choose one camera node by name for this preview.".into());
                }
                let node = nodes[0];
                if mode == Mode::DryRun {
                    note(format!(
                        "Would ask {} to approve a camera preview sent only to this desktop.",
                        node.name
                    ));
                    return Ok(Ending::Shown);
                }
                let state = camera::open_preview(f, node, stop, signals).unwrap_or(State::Failed);
                if stop.asked() {
                    return Ok(Ending::Stopped);
                }
                match state {
                    State::Stopped | State::StopRequested => return Ok(Ending::Stopped),
                    State::Declined => return Err(format!("{} declined the camera preview.", node.name)),
                    State::Expired => return Err(format!("The camera request to {} expired.", node.name)),
                    State::Incompatible => return Err(format!("Update {} to the same OpenDive version.", node.name)),
                    State::CameraUnavailable => return Err(format!("{} does not advertise a supported camera preview.", node.name)),
                    State::Done => {
                        return Ok(Ending::Done {
                            summary: "Camera preview finished.".into(),
                        });
                    }
                    _ => return Err(format!("Could not open the camera preview on {}.", node.name)),
                }
            }
            Action::Status => overview().join("\n"),
            Action::Invite(selector, goal) => {
                if !valid_goal(goal) {
                    return Err("Use “Ask the fleet to…” followed by one plain-language goal, up to 1,024 bytes. Direct input commands are local only.".into());
                }
                let f = fleet()?;
                let nodes = select(f, selector)?;
                let targets: Vec<_> = nodes
                    .iter()
                    .map(|n| Target {
                        name: n.name.clone(),
                        stop: Stop::default(),
                    })
                    .collect();
                if mode == Mode::DryRun {
                    let names = nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", ");
                    note(format!("Would request local approval on {names} for “{goal}”."));
                    return Ok(Ending::Shown);
                }
                signals.send(Signal::Panel(Message::FleetTargets(targets.clone())));
                let results = thread::scope(|s| {
                    let runs: Vec<_> = nodes
                        .into_iter()
                        .zip(&targets)
                        .map(|(node, target)| {
                            s.spawn(move || {
                                let status = task(f, node, goal, stop, &target.stop, signals)
                                    .map_or("connection unavailable · check that desktop", State::label);
                                update(node.name.clone(), status.to_owned());
                                status
                            })
                        })
                        .collect();
                    runs.into_iter().map(|r| r.join().unwrap_or("interrupted")).collect::<Vec<_>>()
                });
                if stop.asked() {
                    return Ok(Ending::Stopped);
                }
                let done = results.iter().filter(|&&label| label == State::Done.label()).count();
                format!("{done} of {} desktops finished. See each desktop’s result above.", results.len())
            }
        };
        if stop.asked() {
            return Ok(Ending::Stopped);
        }
        note(summary.clone());
        Ok(Ending::Done { summary })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_model_invite_has_its_own_room_grant() {
        let invite = serde_json::to_value(Request::RoundtableModelInvite {
            version: VERSION.to_owned(),
            session_id: "room-1234567890abcdef".to_owned(),
            grant: "sync-grant-1234567890".to_owned(),
            model_grant: "model-grant-1234567890".to_owned(),
        })
        .unwrap();
        assert_eq!(invite["request"], "roundtable_model_invite");
        assert_eq!(invite["grant"], "sync-grant-1234567890");
        assert_eq!(invite["model_grant"], "model-grant-1234567890");
    }

    #[test]
    fn roundtable_sync_stream_frames_keep_separate_cursors_and_append_deltas() {
        let snapshot = RoundtableStreamSnapshot {
            cursor: 8,
            session_id: "room-1234567890abcdef".to_owned(),
            turn_id: "turn-1234567890abcdef".to_owned(),
            source_node: Some("rjs-air".to_owned()),
            model_label: "Qwen local".to_owned(),
            sequence: 1,
            text: "Hello".to_owned(),
            state: RoundtableStreamState::Open,
            message_id: None,
            owner_relayed: false,
            updated_at_ms: 123,
        };
        let page = opendive_roundtable_store::RoundtableStreamPage {
            updates: vec![snapshot.clone()],
            cursor: snapshot.cursor,
        };
        let mut sent = std::collections::HashMap::new();
        let (updates, cursor, defer_messages) = next_stream_updates(&page, 7, None, &[], &mut sent);
        let frame = RoundtableSyncFrame {
            after_id: None,
            messages: Vec::new(),
            after_stream_cursor: 7,
            sent_stream_cursor: cursor,
            streams: updates,
        };
        let decoded: RoundtableSyncFrame = serde_json::from_slice(&serde_json::to_vec(&frame).unwrap()).unwrap();
        assert_eq!(decoded.after_stream_cursor, 7);
        assert_eq!(decoded.sent_stream_cursor, 8);
        assert_eq!(decoded.streams[0].delta, "Hello");
        assert!(decoded.streams[0].replace_text);
        assert!(!defer_messages);

        let next = RoundtableStreamSnapshot {
            cursor: 9,
            sequence: 2,
            text: "Hello world".to_owned(),
            updated_at_ms: 124,
            ..snapshot
        };
        let page = opendive_roundtable_store::RoundtableStreamPage {
            updates: vec![next],
            cursor: 9,
        };
        let (updates, _, defer_messages) = next_stream_updates(&page, 8, None, &[], &mut sent);
        assert_eq!(updates[0].delta, " world");
        assert!(!updates[0].replace_text);
        assert!(!defer_messages);
    }

    #[test]
    fn roundtable_sync_prefers_the_complete_stream_linked_to_the_next_message() {
        let page = opendive_roundtable_store::RoundtableStreamPage {
            updates: vec![
                RoundtableStreamSnapshot {
                    cursor: 10,
                    session_id: "room-1234567890abcdef".to_owned(),
                    turn_id: "1111111111111111".to_owned(),
                    source_node: Some("rjs-air".to_owned()),
                    model_label: "Qwen local".to_owned(),
                    sequence: 2,
                    text: "Another open draft".to_owned(),
                    state: RoundtableStreamState::Open,
                    message_id: None,
                    owner_relayed: false,
                    updated_at_ms: 123,
                },
                RoundtableStreamSnapshot {
                    cursor: 11,
                    session_id: "room-1234567890abcdef".to_owned(),
                    turn_id: "2222222222222222".to_owned(),
                    source_node: Some("rjs-air".to_owned()),
                    model_label: "Qwen local".to_owned(),
                    sequence: 3,
                    text: "The final linked reply.".to_owned(),
                    state: RoundtableStreamState::Complete,
                    message_id: Some("3333333333333333".to_owned()),
                    owner_relayed: false,
                    updated_at_ms: 124,
                },
            ],
            cursor: 11,
        };
        let mut sent = std::collections::HashMap::new();
        let (updates, cursor, defer_messages) = next_stream_updates(&page, 9, None, &["3333333333333333"], &mut sent);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[1].state, RoundtableStreamState::Complete);
        assert_eq!(updates[1].message_id.as_deref(), Some("3333333333333333"));
        assert_eq!(cursor, 11);
        assert!(defer_messages);
    }

    #[test]
    fn completion_batches_advance_only_over_a_contiguous_stream_prefix() {
        let mut snapshots = (1..=5)
            .map(|cursor| RoundtableStreamSnapshot {
                cursor,
                session_id: "room-1234567890abcdef".to_owned(),
                turn_id: format!("{cursor:016x}"),
                source_node: Some("rjs-air".to_owned()),
                model_label: "Qwen local".to_owned(),
                sequence: 1,
                text: format!("Open draft {cursor}"),
                state: RoundtableStreamState::Open,
                message_id: None,
                owner_relayed: false,
                updated_at_ms: 123,
            })
            .collect::<Vec<_>>();
        snapshots.push(RoundtableStreamSnapshot {
            cursor: 6,
            session_id: "room-1234567890abcdef".to_owned(),
            turn_id: "ffffffffffffffff".to_owned(),
            source_node: Some("rjs-air".to_owned()),
            model_label: "Qwen local".to_owned(),
            sequence: 2,
            text: "The final linked reply.".to_owned(),
            state: RoundtableStreamState::Complete,
            message_id: Some("eeeeeeeeeeeeeeee".to_owned()),
            owner_relayed: false,
            updated_at_ms: 124,
        });
        let page = opendive_roundtable_store::RoundtableStreamPage {
            updates: snapshots,
            cursor: 6,
        };
        let mut sent = std::collections::HashMap::new();

        let (first, first_cursor, defer_first) = next_stream_updates(&page, 0, None, &["eeeeeeeeeeeeeeee"], &mut sent);
        assert_eq!(first.len(), MAX_SYNC_STREAM_UPDATES);
        assert_eq!(first_cursor, 4);
        assert!(defer_first);

        let (second, second_cursor, defer_second) = next_stream_updates(&page, first_cursor, None, &["eeeeeeeeeeeeeeee"], &mut sent);
        assert_eq!(second.len(), 2);
        assert_eq!(second.last().unwrap().state, RoundtableStreamState::Complete);
        assert_eq!(second_cursor, 6);
        assert!(defer_second);

        let (last, last_cursor, defer_last) = next_stream_updates(&page, second_cursor, None, &["eeeeeeeeeeeeeeee"], &mut sent);
        assert!(last.is_empty());
        assert_eq!(last_cursor, 6);
        assert!(!defer_last);
    }

    #[test]
    fn stream_capability_preserves_legacy_bridge_request_shape_when_disabled() {
        let legacy_start = serde_json::to_value(Request::RoundtableStart {
            version: VERSION.to_owned(),
            session: RoundtableSession {
                version: opendive_core::roundtable::ROUNDTABLE_VERSION,
                id: "room-1234567890abcdef".to_owned(),
                topic: "A bounded room".to_owned(),
                started_at_ms: 1,
                expires_at_ms: 2,
                max_messages: 2,
                max_agent_turns: 1,
            },
            grant: "grant-1234567890abcdef".to_owned(),
            streaming: false,
        })
        .unwrap();
        assert!(legacy_start.get("streaming").is_none());

        let old_bridge = serde_json::json!({
            "request": "roundtable_bridge",
            "version": VERSION,
            "session_id": "room-1234567890abcdef",
            "grant": "grant-1234567890abcdef"
        });
        let decoded: Request = serde_json::from_value(old_bridge).unwrap();
        assert!(matches!(decoded, Request::RoundtableBridge { streaming: false, .. }));
    }

    #[test]
    fn legacy_sync_message_shape_roundtrips_without_stream_link() {
        let message = RoundtableMessage {
            version: opendive_core::roundtable::ROUNDTABLE_VERSION,
            id: "message-1234567890".to_owned(),
            session_id: "room-1234567890abcdef".to_owned(),
            client: "OpenDive model".to_owned(),
            source_node: Some("rjs-air".to_owned()),
            speaker: None,
            text: "A completed answer".to_owned(),
            created_at_ms: 123,
        };
        let frame = LegacyRoundtableSyncFrame {
            after_id: None,
            messages: vec![message],
        };

        let encoded = serde_json::to_value(&frame).unwrap();
        assert!(encoded["messages"][0].get("stream_turn_id").is_none());
        let decoded: LegacyRoundtableSyncFrame = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.messages[0].text, "A completed answer");
    }

    #[test]
    fn listener_slots_allow_one_camera_stop_connection_and_stay_bounded() {
        let first: IpAddr = "100.64.0.1".parse().unwrap();
        let mut slots = std::collections::HashMap::new();
        assert!(reserve_connection(&mut slots, first));
        assert!(reserve_connection(&mut slots, first));
        assert!(!reserve_connection(&mut slots, first));
        release_connection(&mut slots, first);
        assert!(reserve_connection(&mut slots, first));
        release_connection(&mut slots, first);
        release_connection(&mut slots, first);
        assert!(slots.is_empty());

        for suffix in 1..=12 {
            let peer: IpAddr = format!("100.64.0.{suffix}").parse().unwrap();
            assert!(reserve_connection(&mut slots, peer));
            assert!(reserve_connection(&mut slots, peer));
        }
        assert_eq!(slots.values().sum::<usize>(), 24);
        assert!(!reserve_connection(&mut slots, "100.64.1.1".parse().unwrap()));
    }

    #[test]
    fn spoken_selectors_preserve_the_note() {
        let Some(Action::Invite(names, goal)) = parse("Fleet office and studio to take a note: Call Sam.") else {
            panic!("missing invitation")
        };
        assert_eq!(names, "office and studio");
        assert_eq!(goal, "take a note: Call Sam.");
        assert!(valid_goal(goal));
        assert!(matches!(
            parse("Ask the fleet to take a note for tomorrow"),
            Some(Action::Invite("all", _))
        ));
        assert!(matches!(parse("CCTV status."), Some(Action::Status)));
        assert!(matches!(parse("Open the CCTV wall!"), Some(Action::Wall)));
        assert!(matches!(parse("Open CCTV wall on all desktops."), Some(Action::RemoteWall(selector)) if selector == "all"));
        assert!(matches!(
            parse("Open camera preview on rjs-macbook-air."),
            Some(Action::RemoteCamera(selector)) if selector == "rjs-macbook-air"
        ));
        assert!(matches!(
            parse("Open camera preview on all."),
            Some(Action::RemoteCamera(selector)) if selector == "all"
        ));
        assert!(matches!(parse("Open the CCTV wall on office!"), Some(Action::RemoteWall(selector)) if selector == "office"));
        assert!(matches!(
            parse("Open CCTV walls on studio and office"),
            Some(Action::RemoteWall(selector)) if selector == "studio and office"
        ));
    }

    #[test]
    fn fleet_report_lists_supported_platform_capabilities_and_keeps_old_nodes_readable() {
        let report = Report {
            version: VERSION.to_owned(),
            platform: Platform::Macos,
            capabilities: vec![
                Capability::FleetGoalReview,
                Capability::CctvWall,
                Capability::CameraCapture,
                Capability::ListenInRoom,
            ],
            feeds: vec!["Office: fresh · age 0.2s".into()],
            bus: Some(true),
        };
        let encoded = serde_json::to_vec(&report).unwrap();
        let decoded: Report = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.platform, Platform::Macos);
        assert_eq!(
            decoded.capabilities,
            vec![
                Capability::FleetGoalReview,
                Capability::CctvWall,
                Capability::CameraCapture,
                Capability::ListenInRoom
            ]
        );

        let legacy = LegacyReport {
            version: "0.1.42".into(),
            feeds: vec![],
            bus: None,
        };
        let legacy_response = serde_json::to_vec(&legacy).unwrap();
        let old_node: Report = serde_json::from_slice(&legacy_response).unwrap();
        assert_eq!(old_node.platform, Platform::Unknown);
        assert!(old_node.capabilities.is_empty());
    }

    #[test]
    fn listen_in_roster_has_a_separate_capability_and_request_from_v2_messaging() {
        let status_v3 = serde_json::to_value(Request::StatusV3).unwrap();
        let roster_request = serde_json::to_value(Request::RoundtableRoster {
            version: VERSION.to_owned(),
            session_id: "0123456789abcdef0123456789abcdef".to_owned(),
            grant: "fedcba9876543210".to_owned(),
        })
        .unwrap();
        let model_roster_request = serde_json::to_value(Request::RoundtableModelRoster {
            version: VERSION.to_owned(),
            session_id: "0123456789abcdef0123456789abcdef".to_owned(),
            grant: "fedcba9876543210".to_owned(),
        })
        .unwrap();
        let capability = serde_json::to_value(Capability::ListenInRoster).unwrap();

        assert_eq!(status_v3["request"], "status_v3");
        assert_eq!(roster_request["request"], "roundtable_roster");
        assert_eq!(model_roster_request["request"], "roundtable_model_roster");
        assert_eq!(capability, "listen_in_roster");
    }

    #[test]
    fn reject_input_commands_and_nested_invites() {
        for goal in [
            "click 1 2",
            r#"type "hello""#,
            "fleet office: take a note",
            "  fleet status",
            "hello\nthere",
            "x\u{202e}y",
            "",
        ] {
            assert!(!valid_goal(goal), "{goal:?}");
        }
        assert!(!valid_goal(&"a".repeat(1025)));
    }

    #[test]
    fn voice_review_needs_a_specific_decision_and_disconnect_stops_work() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        let mut panel = crate::panel::Panel::new(desktop.clone(), false);
        while let Some(m) = desktop.next_message() {
            panel.receive(m);
        }
        let invite = Invitation {
            id: RunId::random().unwrap(),
            from: "desk".into(),
            goal: "take a note for today".into(),
            received: Instant::now(),
            state: Arc::new(Mutex::new(State::Review)),
        };
        panel.receive(Message::FleetInvite(invite.clone()));
        panel.receive(Message::Progress(Progress::Heard("Yes.".into())));
        assert_eq!(invite.state(), State::Review);
        assert!(desktop.sent("send").is_empty());
        panel.receive(Message::Progress(Progress::Heard("Run fleet goal.".into())));
        assert_eq!(invite.state(), State::Running);
        assert_eq!(desktop.sent("send"), vec!["send take a note for today"]);
        panel.receive(Message::FleetClosed(invite.id));
        assert_eq!(desktop.sent("stop"), vec!["stop"]);
    }

    #[test]
    fn camera_share_needs_specific_local_voice_approval_and_voice_stop() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        let mut panel = crate::panel::Panel::new(desktop.clone(), false);
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }
        let invite = CameraInvite::new(
            RunId::from_bytes([9; 16]),
            "windows-controller".into(),
            "windows-controller-id".into(),
            "rj-macbook-air".into(),
        );
        panel.receive(Message::CameraInvite(invite.clone()));
        panel.receive(Message::Progress(Progress::Heard("yes".into())));
        assert_eq!(invite.state(), State::Review);
        panel.receive(Message::Progress(Progress::Heard("allow camera once".into())));
        assert_eq!(invite.state(), State::Running);
        assert_eq!(panel.camera().map(|session| session.id), Some(invite.id));
        panel.receive(Message::Progress(Progress::Heard("stop camera".into())));
        assert!(invite.session.stop_requested());
        panel.receive(Message::CameraEnded {
            id: invite.id,
            state: State::Stopped,
        });
        assert!(panel.camera().is_none());
    }

    #[test]
    fn start_muted_camera_consent_listens_locally_until_voice_stop() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        desktop.initially_muted.set(true);
        let mut panel = crate::panel::Panel::new(desktop.clone(), true);
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }
        assert!(desktop.sent("listen").is_empty());

        let invite = CameraInvite::new(
            RunId::from_bytes([10; 16]),
            "controller".into(),
            "controller-id".into(),
            "air".into(),
        );
        panel.receive(Message::CameraInvite(invite.clone()));
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }
        assert_eq!(desktop.sent("listen"), vec!["listen"]);
        panel.receive(Message::Progress(Progress::Heard("yes".into())));
        assert_eq!(invite.state(), State::Review);

        panel.receive(Message::Progress(Progress::Heard("allow camera once".into())));
        assert_eq!(invite.state(), State::Running);
        assert!(panel.camera().is_some());
        assert!(desktop.sent("stopListening").is_empty());
        panel.receive(Message::Progress(Progress::Heard("open my mail".into())));
        assert!(desktop.sent("send").is_empty());

        panel.receive(Message::Progress(Progress::Heard("stop camera".into())));
        assert!(invite.session.stop_requested());
        assert_eq!(desktop.sent("stopListening"), vec!["stopListening"]);
        panel.receive(Message::CameraEnded {
            id: invite.id,
            state: State::Stopped,
        });
        assert!(panel.camera().is_none());
    }

    #[test]
    fn camera_auto_approval_is_scoped_to_one_controller_and_can_be_revoked_by_voice() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        let mut panel = crate::panel::Panel::new(desktop.clone(), true);
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }

        let approved = CameraInvite::new(
            RunId::from_bytes([11; 16]),
            "teespc".into(),
            "controller-node-id".into(),
            "rj-macbook-air".into(),
        );
        panel.receive(Message::CameraInvite(approved.clone()));
        panel.receive(Message::Progress(Progress::Heard("allow camera".into())));
        assert_eq!(approved.state(), State::Running);
        assert_eq!(&*desktop.camera_auto_approvals.borrow(), &["controller-node-id"]);

        panel.receive(Message::CameraEnded {
            id: approved.id,
            state: State::Stopped,
        });
        let other_controller = CameraInvite::new(
            RunId::from_bytes([12; 16]),
            "other-desktop".into(),
            "other-controller-id".into(),
            "rj-macbook-air".into(),
        );
        panel.receive(Message::CameraInvite(other_controller.clone()));
        assert_eq!(other_controller.state(), State::Review);
        panel.receive(Message::Progress(Progress::Heard("decline camera".into())));
        assert_eq!(other_controller.state(), State::Declined);

        let next_from_approved = CameraInvite::new(
            RunId::from_bytes([13; 16]),
            "teespc".into(),
            "controller-node-id".into(),
            "rj-macbook-air".into(),
        );
        panel.receive(Message::CameraInvite(next_from_approved.clone()));
        assert_eq!(next_from_approved.state(), State::Running);
        panel.receive(Message::Progress(Progress::Heard("forget camera approvals".into())));
        assert!(next_from_approved.session.stop_requested());
        assert!(desktop.camera_auto_approvals.borrow().is_empty());
    }

    #[test]
    fn stale_camera_invite_does_not_create_a_saved_auto_approval() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        let mut panel = crate::panel::Panel::new(desktop.clone(), true);
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }

        let stale = CameraInvite::new(
            RunId::from_bytes([14; 16]),
            "teespc".into(),
            "controller-node-id".into(),
            "rj-macbook-air".into(),
        );
        assert!(stale.decide(false));
        panel.receive(Message::CameraInvite(stale.clone()));
        panel.receive(Message::Progress(Progress::Heard("always allow camera".into())));

        assert_eq!(stale.state(), State::Declined);
        assert!(panel.camera().is_none());
        assert!(desktop.camera_auto_approvals.borrow().is_empty());
    }

    #[test]
    fn failed_camera_auto_approval_save_keeps_only_the_current_preview_running() {
        let desktop = std::rc::Rc::new(crate::fakes::FakeDesktop::default());
        desktop.no_saving.replace("settings unavailable".into());
        let mut panel = crate::panel::Panel::new(desktop.clone(), true);
        while let Some(message) = desktop.next_message() {
            panel.receive(message);
        }

        let invite = CameraInvite::new(
            RunId::from_bytes([15; 16]),
            "teespc".into(),
            "controller-node-id".into(),
            "rj-macbook-air".into(),
        );
        panel.receive(Message::CameraInvite(invite.clone()));
        panel.receive(Message::Progress(Progress::Heard("always allow camera".into())));

        assert_eq!(invite.state(), State::Running);
        assert_eq!(panel.camera().map(|session| session.id), Some(invite.id));
        assert!(desktop.camera_auto_approvals.borrow().is_empty());
        assert!(
            desktop
                .spoken
                .borrow()
                .iter()
                .any(|line| line.contains("preview is running for this request"))
        );
    }

    #[test]
    fn decisions_are_single_use_and_expire_locally() {
        let mut pending = Invitation {
            id: RunId::random().unwrap(),
            from: "desk".into(),
            goal: "take a note for today".into(),
            received: Instant::now(),
            state: Arc::new(Mutex::new(State::Review)),
        };
        assert!(pending.decide(State::Declined));
        assert!(!pending.decide(State::Running));
        pending.state = Arc::new(Mutex::new(State::Review));
        pending.received -= REVIEW;
        assert!(!pending.decide(State::Running));
        assert_eq!(pending.state(), State::Expired);
    }

    #[test]
    fn approved_action_waits_for_approval_and_runs_once() {
        let calls = std::cell::Cell::new(0);
        let mut action = Some(|| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert_eq!(apply_approved_action(State::Review, &mut action), State::Review);
        assert_eq!(calls.get(), 0);
        assert_eq!(apply_approved_action(State::Done, &mut action), State::Done);
        assert_eq!(calls.get(), 1);
        assert_eq!(apply_approved_action(State::Done, &mut action), State::Done);
        assert_eq!(calls.get(), 1);

        let mut failed = Some(|| Err("hub unavailable".to_owned()));
        assert_eq!(apply_approved_action(State::Done, &mut failed), State::Failed);
    }
}
