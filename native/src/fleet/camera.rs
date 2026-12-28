//! One consented webcam preview over the enrolled fleet TLS connection.
//!
//! The preview is deliberately separate from screen capture and the model action loop. Frames stay
//! in a single replaceable in-memory slot on each endpoint; they are never queued or written to disk.

use std::collections::HashMap;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use opendive_mesh::RunId;
use serde::{Deserialize, Serialize};

use super::{
    State,
    transport::{self, Fleet, Node},
};

const REVIEW: Duration = Duration::from_secs(90);
pub(super) const CAMERA_READ_TIMEOUT: Duration = Duration::from_secs(120);
const STOP_RETRY_FOR: Duration = Duration::from_secs(15);
const FRAME_INTERVAL: Duration = Duration::from_millis(200);
const MAX_FAILURE_REASON_BYTES: usize = 256;
static ACTIVE_SESSIONS: OnceLock<Mutex<HashMap<RunId, (String, CameraSession)>>> = OnceLock::new();
static MODEL_CONTEXT_SESSION: OnceLock<Mutex<Option<CameraSession>>> = OnceLock::new();

fn bounded_failure_reason(reason: &str) -> String {
    let mut bounded = String::new();
    for character in reason.chars() {
        if character.is_control()
            || matches!(
                character,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        {
            continue;
        }
        if bounded.len() + character.len_utf8() > MAX_FAILURE_REASON_BYTES {
            break;
        }
        bounded.push(character);
    }
    if bounded.is_empty() {
        "Camera capture failed.".to_owned()
    } else {
        bounded
    }
}

fn active_sessions() -> &'static Mutex<HashMap<RunId, (String, CameraSession)>> {
    ACTIVE_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn model_context_session() -> &'static Mutex<Option<CameraSession>> {
    MODEL_CONTEXT_SESSION.get_or_init(|| Mutex::new(None))
}

fn register_model_context_session(session: &CameraSession) -> bool {
    let mut active = model_context_session().lock().unwrap_or_else(|error| error.into_inner());
    if active.as_ref().is_some_and(|current| current.active() && !current.stop_requested()) {
        return false;
    }
    *active = Some(session.clone());
    true
}

fn remove_model_context_session(id: RunId) {
    let mut active = model_context_session().lock().unwrap_or_else(|error| error.into_inner());
    if active.as_ref().is_some_and(|current| current.id == id) {
        *active = None;
    }
}

/// Returns exactly the latest still from an active camera session after the user enabled sharing.
pub(crate) fn model_context_frame() -> Option<opendive_core::CameraFrame> {
    let session = model_context_session().lock().unwrap_or_else(|error| error.into_inner()).clone()?;
    if !session.model_share_enabled() {
        return None;
    }
    let frame = session.latest()?;
    if frame.width == 0
        || frame.height == 0
        || frame.width > transport::MAX_CAMERA_WIDTH
        || frame.height > transport::MAX_CAMERA_HEIGHT
        || frame.jpeg.len() > transport::MAX_CAMERA_FRAME_BYTES
    {
        return None;
    }
    Some(opendive_core::CameraFrame {
        width: frame.width,
        height: frame.height,
        jpeg: frame.jpeg,
    })
}

/// Returns a still only for the exact Listen In room whose user separately enabled camera sharing.
pub(crate) fn roundtable_context_frame(session_id: &str) -> Option<opendive_core::CameraFrame> {
    let session = model_context_session().lock().unwrap_or_else(|error| error.into_inner()).clone()?;
    session.roundtable_frame(session_id)
}

pub(crate) fn set_roundtable_share_enabled(session_id: &str, enabled: bool) -> bool {
    let session = model_context_session().lock().unwrap_or_else(|error| error.into_inner()).clone();
    session.is_some_and(|session| session.set_roundtable_share_enabled(session_id, enabled))
}

pub(crate) fn roundtable_share_enabled(session_id: &str) -> bool {
    let session = model_context_session().lock().unwrap_or_else(|error| error.into_inner()).clone();
    session.is_some_and(|session| session.roundtable_share_enabled(session_id))
}

fn register_session(session: &CameraSession, controller: &str) -> bool {
    let mut sessions = active_sessions().lock().unwrap_or_else(|error| error.into_inner());
    if sessions.contains_key(&session.id) {
        return false;
    }
    sessions.insert(session.id, (controller.to_owned(), session.clone()));
    true
}

fn remove_session(session: RunId) {
    active_sessions().lock().unwrap_or_else(|error| error.into_inner()).remove(&session);
}

fn peer_disconnected(socket: &TcpStream) -> bool {
    let mut byte = [0_u8; 1];
    match socket.peek(&mut byte) {
        Ok(0) => true,
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => false,
        Err(_) => true,
    }
}

/// Stops only the session owned by this authenticated, pinned controller peer.
pub(super) fn request_stop(session: RunId, controller: &str) -> bool {
    let sessions = active_sessions().lock().unwrap_or_else(|error| error.into_inner());
    let Some((owner, active)) = sessions.get(&session) else {
        return false;
    };
    if owner != controller {
        return false;
    }
    active.request_stop();
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Command {
    Continue,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Event {
    Review {
        session: RunId,
    },
    Active {
        session: RunId,
    },
    Frame {
        session: RunId,
        sequence: u64,
        width: u16,
        height: u16,
        bytes: u32,
    },
    Declined {
        session: RunId,
    },
    Expired {
        session: RunId,
    },
    Incompatible {
        session: RunId,
    },
    Unsupported {
        session: RunId,
    },
    Stopped {
        session: RunId,
    },
    Failed {
        session: RunId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u16,
    pub height: u16,
    pub jpeg: Arc<[u8]>,
}

/// A session's latest preview frame and its stop signal. The slot is replaceable so a slow UI
/// cannot accumulate a backlog of camera images.
#[derive(Clone)]
pub struct CameraSession {
    pub id: RunId,
    pub source: String,
    pub recipient: String,
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
    latest: Arc<Mutex<Option<Frame>>>,
    notified: Arc<AtomicBool>,
    model_share_enabled: Arc<AtomicBool>,
    roundtable_share_id: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for CameraSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraSession")
            .field("id", &self.id)
            .field("source", &self.source)
            .field("recipient", &self.recipient)
            .finish_non_exhaustive()
    }
}

impl PartialEq for CameraSession {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for CameraSession {}

impl CameraSession {
    fn new(id: RunId, source: String, recipient: String) -> Self {
        Self {
            id,
            source,
            recipient,
            stop: Arc::new(AtomicBool::new(false)),
            state: Arc::new(AtomicU8::new(0)),
            latest: Arc::new(Mutex::new(None)),
            notified: Arc::new(AtomicBool::new(false)),
            model_share_enabled: Arc::new(AtomicBool::new(false)),
            roundtable_share_id: Arc::new(Mutex::new(None)),
        }
    }

    pub fn request_stop(&self) {
        self.model_share_enabled.store(false, Ordering::Release);
        *self.roundtable_share_id.lock().unwrap_or_else(|error| error.into_inner()) = None;
        self.stop.store(true, Ordering::Release);
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn active(&self) -> bool {
        self.state.load(Ordering::Acquire) == 1
    }

    pub fn model_share_enabled(&self) -> bool {
        self.active() && !self.stop_requested() && self.model_share_enabled.load(Ordering::Acquire)
    }

    pub fn set_model_share_enabled(&self, enabled: bool) -> bool {
        if enabled && (!self.active() || self.stop_requested()) {
            return false;
        }
        self.model_share_enabled.store(enabled, Ordering::Release);
        true
    }

    pub fn set_roundtable_share_enabled(&self, session_id: &str, enabled: bool) -> bool {
        let mut shared_session = self.roundtable_share_id.lock().unwrap_or_else(|error| error.into_inner());
        if enabled && (!self.active() || self.stop_requested() || session_id.trim().is_empty()) {
            return false;
        }
        *shared_session = enabled.then(|| session_id.to_owned());
        true
    }

    pub fn roundtable_share_enabled(&self, session_id: &str) -> bool {
        self.active()
            && !self.stop_requested()
            && self
                .roundtable_share_id
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_deref()
                == Some(session_id)
    }

    pub fn roundtable_shared_with_any_room(&self) -> bool {
        self.active() && !self.stop_requested() && self.roundtable_share_id.lock().unwrap_or_else(|error| error.into_inner()).is_some()
    }

    pub fn roundtable_frame(&self, session_id: &str) -> Option<opendive_core::CameraFrame> {
        if !self.roundtable_share_enabled(session_id) {
            return None;
        }
        let frame = self.latest()?;
        if frame.width == 0
            || frame.height == 0
            || frame.width > transport::MAX_CAMERA_WIDTH
            || frame.height > transport::MAX_CAMERA_HEIGHT
            || frame.jpeg.len() > transport::MAX_CAMERA_FRAME_BYTES
        {
            return None;
        }
        Some(opendive_core::CameraFrame {
            width: frame.width,
            height: frame.height,
            jpeg: frame.jpeg,
        })
    }

    pub(super) fn set_active(&self, active: bool) {
        self.state.store(u8::from(active), Ordering::Release);
        if !active {
            self.model_share_enabled.store(false, Ordering::Release);
            *self.roundtable_share_id.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    pub(super) fn publish(&self, frame: Frame, signals: &crate::system::Signals) {
        *self.latest.lock().unwrap_or_else(|error| error.into_inner()) = Some(frame);
        if !self.notified.swap(true, Ordering::AcqRel) {
            signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraChanged(self.id)));
        }
    }

    pub fn latest(&self) -> Option<Frame> {
        self.latest.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    pub(crate) fn clear_notification(&self) {
        self.notified.store(false, Ordering::Release);
    }
}

#[derive(Clone)]
pub struct CameraInvite {
    pub id: RunId,
    /// The enrolled desktop that requested the preview.
    pub from: String,
    /// The authenticated controller's stable Tailscale identity, never displayed as a label.
    pub(crate) from_id: String,
    /// The only recipient, the requester's local OpenDive preview.
    pub recipient: String,
    received: Instant,
    state: Arc<Mutex<State>>,
    pub session: CameraSession,
}

struct ModelContextRegistration(CameraSession);

impl Drop for ModelContextRegistration {
    fn drop(&mut self) {
        self.0.request_stop();
        self.0.set_active(false);
        remove_model_context_session(self.0.id);
    }
}

impl std::fmt::Debug for CameraInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraInvite")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("recipient", &self.recipient)
            .finish_non_exhaustive()
    }
}

impl PartialEq for CameraInvite {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl CameraInvite {
    pub(super) fn new(id: RunId, from: String, from_id: String, source: String) -> Self {
        let session = CameraSession::new(id, source, from.clone());
        Self {
            id,
            from,
            from_id,
            recipient: session.recipient.clone(),
            received: Instant::now(),
            state: Arc::new(Mutex::new(State::Review)),
            session,
        }
    }

    pub fn state(&self) -> State {
        *self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn decide(&self, allow: bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if *state != State::Review {
            return false;
        }
        if self.received.elapsed() >= REVIEW {
            *state = State::Expired;
            return false;
        }
        *state = if allow { State::Running } else { State::Declined };
        if !allow {
            self.session.request_stop();
        }
        true
    }
}

struct EndSignal {
    session: CameraSession,
    signals: crate::system::Signals,
    state: State,
}

impl Drop for EndSignal {
    fn drop(&mut self) {
        self.session.set_active(false);
        self.session.request_stop();
        remove_session(self.session.id);
        self.signals
            .send(crate::system::Signal::Panel(crate::desktop::Message::CameraEnded {
                id: self.session.id,
                state: self.state,
            }));
    }
}

/// Requests one explicitly approved camera preview from an enrolled source node. The server does
/// not open a camera until that node's owner approves the named Windows recipient locally.
pub(super) fn serve(
    controller: &Node,
    source: &Node,
    session_id: RunId,
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    signals: &crate::system::Signals,
) -> anyhow::Result<()> {
    let invite = CameraInvite::new(
        session_id,
        controller.name.clone(),
        controller.id.as_str().to_owned(),
        source.name.clone(),
    );
    anyhow::ensure!(
        register_session(&invite.session, &controller.name),
        "camera session id is already active"
    );
    let mut end_signal = EndSignal {
        session: invite.session.clone(),
        signals: signals.clone(),
        state: State::Failed,
    };
    let source_stop_socket = stream.get_ref().try_clone()?;
    let source_watcher_done = Arc::new(AtomicBool::new(false));
    let source_watcher_done_flag = source_watcher_done.clone();
    let source_watcher_session = invite.session.clone();
    let source_stop_watcher = thread::spawn(move || {
        while !source_watcher_done_flag.load(Ordering::Acquire) {
            if source_watcher_session.stop_requested() {
                let _ = source_stop_socket.shutdown(Shutdown::Both);
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    });
    signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraInvite(invite.clone())));
    signals.send(crate::system::Signal::Call);
    let mut failure_reason = None;
    let result = (|| -> anyhow::Result<State> {
        let review_began = Instant::now();
        let state = loop {
            if invite.session.stop_requested() {
                invite.decide(false);
                break State::Stopped;
            }
            if invite.state() == State::Review && review_began.elapsed() >= REVIEW {
                invite.decide(false);
                break State::Expired;
            }
            match invite.state() {
                State::Review => {
                    transport::send(stream, &Event::Review { session: session_id })?;
                    if transport::read::<Command>(stream)? == Command::Stop {
                        invite.decide(false);
                        break invite.state();
                    }
                    thread::sleep(Duration::from_millis(250));
                }
                State::Running => break State::Running,
                State::Declined => break State::Declined,
                State::Expired => break State::Expired,
                State::StopRequested | State::Stopped => break State::Stopped,
                _ => break State::Failed,
            }
        };
        match state {
            State::Declined | State::Expired | State::Stopped => return Ok(state),
            State::Running => {}
            _ => return Ok(State::Failed),
        }
        if invite.session.stop_requested() {
            return Ok(State::Stopped);
        }

        // This call is intentionally after local approval. AVFoundation asks macOS for camera
        // access on first use; a denied or missing permission returns an error and sends no frames.
        // While AVFoundation waits for the operating-system permission prompt, no TLS operation
        // is running on this socket. A nonblocking peek also notices controller disconnect if the
        // authenticated side-channel stop request cannot reach the source.
        stream.get_ref().set_nonblocking(true)?;
        let camera_result = opendive_platform::SystemCamera::open_with_cancelled(|| {
            if invite.session.stop_requested() || peer_disconnected(stream.get_ref()) {
                invite.session.request_stop();
            }
            invite.session.stop_requested()
        });
        stream.get_ref().set_nonblocking(false)?;
        let mut camera = match camera_result {
            Ok(camera) => camera,
            Err(_) if invite.session.stop_requested() => return Ok(State::Stopped),
            Err(error) => {
                failure_reason = Some(error);
                return Err(anyhow::anyhow!("camera capture could not be started"));
            }
        };
        if invite.session.stop_requested() {
            drop(camera);
            return Ok(State::Stopped);
        }
        invite.session.set_active(true);
        signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraChanged(session_id)));
        transport::send(stream, &Event::Active { session: session_id })?;

        let began = Instant::now();
        let mut sequence = 0_u64;
        loop {
            if invite.session.stop_requested() || began.elapsed() >= super::LIMIT {
                return Ok(State::Stopped);
            }
            let (width, height, jpeg) = match camera.capture_jpeg() {
                Ok(frame) => frame,
                Err(error) => {
                    failure_reason = Some(error);
                    return Err(anyhow::anyhow!("camera capture failed"));
                }
            };
            if invite.session.stop_requested() {
                return Ok(State::Stopped);
            }
            if width == 0
                || height == 0
                || width > transport::MAX_CAMERA_WIDTH
                || height > transport::MAX_CAMERA_HEIGHT
                || jpeg.len() > transport::MAX_CAMERA_FRAME_BYTES
            {
                failure_reason = Some("The camera frame exceeded the supported size.".to_owned());
                return Ok(State::Failed);
            }
            sequence = sequence
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("camera sequence exhausted"))?;
            let frame = Frame {
                width,
                height,
                jpeg: Arc::from(jpeg),
            };
            invite.session.publish(frame.clone(), signals);
            transport::send(
                stream,
                &Event::Frame {
                    session: session_id,
                    sequence,
                    width,
                    height,
                    bytes: u32::try_from(frame.jpeg.len())?,
                },
            )?;
            transport::write_camera_jpeg(stream, &frame.jpeg)?;
            if transport::read::<Command>(stream)? == Command::Stop {
                invite.session.request_stop();
            }
            thread::sleep(FRAME_INTERVAL);
        }
    })();
    let state = match result {
        Ok(state) => state,
        Err(_) if invite.session.stop_requested() => State::Stopped,
        Err(_) => State::Failed,
    };
    if state == State::Failed {
        let reason = failure_reason.as_deref().unwrap_or("The camera session or transport failed.");
        crate::log::write(&format!("camera source failed: {}", bounded_failure_reason(reason)));
    }
    source_watcher_done.store(true, Ordering::Release);
    let _ = source_stop_watcher.join();
    end_signal.state = state;
    let event = match state {
        State::Declined => Event::Declined { session: session_id },
        State::Expired => Event::Expired { session: session_id },
        State::Failed => Event::Failed { session: session_id },
        _ => Event::Stopped { session: session_id },
    };
    let _ = transport::send(stream, &event);
    Ok(())
}

/// Runs the controller side of one camera preview. Frames are validated and replace the latest
/// image in memory; stop, disconnect, and time limit all terminate this request without reconnect.
pub(super) fn open_preview(
    fleet: &Fleet,
    node: &Node,
    global_stop: &opendive_core::Stop,
    signals: &crate::system::Signals,
) -> anyhow::Result<State> {
    let mut status = match fleet.connect(node) {
        Ok(stream) => stream,
        Err(_) => return Ok(State::CameraUnavailable),
    };
    if transport::send(&mut status, &super::Request::StatusV2).is_err() {
        return Ok(State::CameraUnavailable);
    }
    let report: super::Report = match transport::read(&mut status) {
        Ok(report) => report,
        Err(_) => return Ok(State::CameraUnavailable),
    };
    if report.version != super::VERSION {
        return Ok(State::Incompatible);
    }
    if !report.capabilities.contains(&super::Capability::CameraCapture) {
        return Ok(State::CameraUnavailable);
    }
    drop(status);

    let session_id = RunId::random()?;
    let session = CameraSession::new(session_id, node.name.clone(), fleet.local.name.clone());
    if !register_model_context_session(&session) {
        return Ok(State::Failed);
    }
    let _model_context_registration = ModelContextRegistration(session.clone());
    signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraStarted(
        session.clone(),
    )));
    let result = (|| -> anyhow::Result<State> {
        let mut stream = fleet.connect(node)?;
        stream.get_mut().set_read_timeout(Some(CAMERA_READ_TIMEOUT))?;
        transport::send(
            &mut stream,
            &super::Request::CameraPreview {
                version: super::VERSION.into(),
                session: session_id,
            },
        )?;
        let stop_socket = stream.get_ref().try_clone()?;
        let watcher_done = Arc::new(AtomicBool::new(false));
        let watcher_fleet = fleet.clone();
        let watcher_node = node.clone();
        let watcher_session = session.clone();
        let watcher_stop = global_stop.clone();
        let watcher_done_flag = watcher_done.clone();
        let stop_watcher = thread::spawn(move || {
            while !watcher_done_flag.load(Ordering::Acquire) {
                if watcher_session.stop_requested() || watcher_stop.asked() {
                    watcher_session.request_stop();
                    let deadline = Instant::now() + STOP_RETRY_FOR;
                    while !watcher_done_flag.load(Ordering::Acquire) && Instant::now() < deadline {
                        if let Ok(mut control) = watcher_fleet.connect(&watcher_node)
                            && transport::send(
                                &mut control,
                                &super::Request::CameraStop {
                                    version: super::VERSION.into(),
                                    session: watcher_session.id,
                                },
                            )
                            .is_ok()
                            && matches!(transport::read::<State>(&mut control), Ok(State::Stopped))
                        {
                            break;
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                    let _ = stop_socket.shutdown(Shutdown::Both);
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
        });
        let began = Instant::now();
        let mut last_sequence = 0_u64;
        let outcome = (|| -> anyhow::Result<State> {
            loop {
                let event: Event = match transport::read(&mut stream) {
                    Ok(event) => event,
                    Err(_) if session.stop_requested() || global_stop.asked() => return Ok(State::Stopped),
                    Err(error) => return Err(error.into()),
                };
                match event {
                    Event::Review { session: received } if received == session_id => {
                        let keep = !global_stop.asked() && !session.stop_requested() && began.elapsed() < super::LIMIT;
                        transport::send(&mut stream, &if keep { Command::Continue } else { Command::Stop })?;
                    }
                    Event::Active { session: received } if received == session_id => {
                        session.set_active(true);
                        signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraChanged(session_id)));
                    }
                    Event::Frame {
                        session: received,
                        sequence,
                        width,
                        height,
                        bytes,
                    } if received == session_id
                        && sequence > last_sequence
                        && width > 0
                        && height > 0
                        && width <= transport::MAX_CAMERA_WIDTH
                        && height <= transport::MAX_CAMERA_HEIGHT =>
                    {
                        let jpeg = transport::read_camera_jpeg(&mut stream, bytes as usize, width, height)?;
                        last_sequence = sequence;
                        session.publish(
                            Frame {
                                width,
                                height,
                                jpeg: Arc::from(jpeg),
                            },
                            signals,
                        );
                        let keep = !global_stop.asked() && !session.stop_requested() && began.elapsed() < super::LIMIT;
                        transport::send(&mut stream, &if keep { Command::Continue } else { Command::Stop })?;
                    }
                    Event::Declined { session: received } if received == session_id => return Ok(State::Declined),
                    Event::Expired { session: received } if received == session_id => return Ok(State::Expired),
                    Event::Incompatible { session: received } if received == session_id => return Ok(State::Incompatible),
                    Event::Unsupported { session: received } if received == session_id => return Ok(State::CameraUnavailable),
                    Event::Stopped { session: received } if received == session_id => return Ok(State::Stopped),
                    Event::Failed { session: received } if received == session_id => return Ok(State::Failed),
                    _ => return Err(anyhow::anyhow!("camera session or frame sequence mismatch")),
                }
            }
        })();
        watcher_done.store(true, Ordering::Release);
        let _ = stop_watcher.join();
        outcome
    })();
    let result = stopped_if_cancelled(result, &session, global_stop);
    session.set_active(false);
    signals.send(crate::system::Signal::Panel(crate::desktop::Message::CameraEnded {
        id: session_id,
        state: result.as_ref().map(|state| *state).unwrap_or(State::Failed),
    }));
    result
}

fn stopped_if_cancelled(
    result: anyhow::Result<State>,
    session: &CameraSession,
    global_stop: &opendive_core::Stop,
) -> anyhow::Result<State> {
    match result {
        Err(_) if session.stop_requested() || global_stop.asked() => Ok(State::Stopped),
        Ok(State::Failed) if session.stop_requested() || global_stop.asked() => Ok(State::Stopped),
        outcome => outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_failure_reason_is_bounded_and_single_line() {
        let reason = bounded_failure_reason(&format!("camera\n\u{202e}{}", "é".repeat(200)));
        assert!(!reason.contains('\n'));
        assert!(!reason.contains('\u{202e}'));
        assert!(reason.len() <= MAX_FAILURE_REASON_BYTES);
        assert!(reason.starts_with("camera"));
    }

    #[test]
    fn empty_camera_failure_reason_has_a_safe_fallback() {
        assert_eq!(bounded_failure_reason("\n\t"), "Camera capture failed.");
    }

    #[test]
    fn permission_wait_can_detect_a_closed_controller_socket() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (source, _) = listener.accept().unwrap();
        source.set_nonblocking(true).unwrap();
        assert!(!peer_disconnected(&source));
        drop(peer);

        let deadline = Instant::now() + Duration::from_secs(1);
        while !peer_disconnected(&source) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(peer_disconnected(&source));
    }

    #[test]
    fn camera_invite_requires_one_local_decision_and_has_one_named_recipient() {
        let invite = CameraInvite::new(
            RunId::from_bytes([7; 16]),
            "windows-controller".into(),
            "windows-controller-id".into(),
            "rj-mac".into(),
        );
        assert_eq!(invite.state(), State::Review);
        assert_eq!(invite.session.source, "rj-mac");
        assert_eq!(invite.recipient, "windows-controller");
        assert!(invite.decide(true));
        assert_eq!(invite.state(), State::Running);
        assert!(!invite.decide(false));
    }

    #[test]
    fn model_frame_sharing_is_off_by_default_and_ends_with_the_camera_session() {
        let session = CameraSession::new(RunId::from_bytes([9; 16]), "air".into(), "controller".into());
        assert!(!session.model_share_enabled());
        assert!(!session.set_model_share_enabled(true));

        session.set_active(true);
        assert!(session.set_model_share_enabled(true));
        assert!(session.model_share_enabled());
        session.request_stop();
        assert!(!session.model_share_enabled());
    }

    #[test]
    fn roundtable_camera_consent_is_bound_to_one_active_room_and_clears_on_stop() {
        let session = CameraSession::new(RunId::from_bytes([10; 16]), "air".into(), "controller".into());
        assert!(!session.set_roundtable_share_enabled("room-1", true));

        session.set_active(true);
        assert!(session.set_roundtable_share_enabled("room-1", true));
        assert!(session.roundtable_share_enabled("room-1"));
        assert!(session.roundtable_shared_with_any_room());
        assert!(!session.roundtable_share_enabled("room-2"));
        assert!(session.set_roundtable_share_enabled("room-1", false));
        assert!(!session.roundtable_share_enabled("room-1"));
        assert!(!session.roundtable_shared_with_any_room());

        assert!(session.set_roundtable_share_enabled("room-1", true));
        session.request_stop();
        assert!(!session.roundtable_share_enabled("room-1"));
    }

    #[test]
    fn local_stop_is_shared_with_the_capture_worker() {
        let invite = CameraInvite::new(
            RunId::from_bytes([8; 16]),
            "controller".into(),
            "controller-id".into(),
            "camera-node".into(),
        );
        let worker = invite.session.clone();
        invite.session.request_stop();
        assert!(worker.stop_requested());
    }

    #[test]
    fn out_of_band_stop_is_bound_to_the_authenticated_controller() {
        let id = RunId::from_bytes([11; 16]);
        let session = CameraSession::new(id, "air".into(), "controller".into());
        assert!(register_session(&session, "controller-node"));
        assert!(!request_stop(id, "other-node"));
        assert!(!session.stop_requested());
        assert!(request_stop(id, "controller-node"));
        assert!(session.stop_requested());
        remove_session(id);
        assert!(!request_stop(id, "controller-node"));
    }

    #[test]
    fn interrupted_preview_reads_report_stopped_after_a_local_or_global_stop() {
        let session = CameraSession::new(RunId::from_bytes([12; 16]), "air".into(), "controller".into());
        let global_stop = opendive_core::Stop::default();
        session.request_stop();
        assert_eq!(
            stopped_if_cancelled(Err(anyhow::anyhow!("partial frame read interrupted")), &session, &global_stop).unwrap(),
            State::Stopped
        );

        let session = CameraSession::new(RunId::from_bytes([13; 16]), "air".into(), "controller".into());
        let global_stop = opendive_core::Stop::default();
        global_stop.ask();
        assert_eq!(
            stopped_if_cancelled(Err(anyhow::anyhow!("partial frame read interrupted")), &session, &global_stop).unwrap(),
            State::Stopped
        );
    }
}
