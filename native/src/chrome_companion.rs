//! Authenticated loopback transport for the optional OpenDive Chrome extension.
//!
//! Chrome bookmarks and tab metadata stay inside this process until a model explicitly requests
//! a filtered inspection. Browser changes use the core protocol's expected-before state and are
//! verified by the extension before it returns success.

use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use opendive_core::browser::{BrowserReply, BrowserRequest, BrowserTransport};
use serde_json::{Value, json};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::{Message, WebSocket, WebSocketConfig};
use tungstenite::{Error as WebSocketError, accept_hdr_with_config};

const ADDRESS: &str = "127.0.0.1:47621";
const EXTENSION_ORIGIN: &str = "chrome-extension://fkglnkdakcapojlmlmckppkbgilbgjma";
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const PAIR_ATTEMPT_LIMIT: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeCompanionStatus {
    pub connected: bool,
    pub paired: bool,
    /// Shown only in OpenDive Settings until the user pairs the extension.
    pub pairing_code: Option<String>,
    /// Whether the local pairing listener is available for recovery or pairing.
    pub available: bool,
    pub problem: Option<String>,
}

#[derive(Clone)]
pub struct ChromeCompanion {
    commands: Sender<Dispatch>,
    state: Arc<State>,
}

struct State {
    connected: AtomicBool,
    paired: AtomicBool,
    pairing_code: Mutex<Option<String>>,
    session_token: Mutex<Option<String>>,
    session_gate: Mutex<()>,
    session_generation: AtomicU64,
    listener_ready: AtomicBool,
    failed_pair_attempts: AtomicU8,
    problem: Mutex<Option<String>>,
}

struct Dispatch {
    request: BrowserRequest,
    reply: SyncSender<Result<BrowserReply, String>>,
    generation: u64,
}

impl ChromeCompanion {
    pub fn start() -> Self {
        let (commands, receiver) = mpsc::channel();
        let (session_token, pairing_code) = match load_or_create_pairing() {
            Ok(pairing) => pairing,
            Err(problem) => {
                let state = Arc::new(State {
                    connected: AtomicBool::new(false),
                    paired: AtomicBool::new(false),
                    pairing_code: Mutex::new(None),
                    session_token: Mutex::new(None),
                    session_gate: Mutex::new(()),
                    session_generation: AtomicU64::new(0),
                    listener_ready: AtomicBool::new(false),
                    failed_pair_attempts: AtomicU8::new(PAIR_ATTEMPT_LIMIT),
                    problem: Mutex::new(Some(problem)),
                });
                return Self { commands, state };
            }
        };
        let state = Arc::new(State {
            connected: AtomicBool::new(false),
            paired: AtomicBool::new(session_token.is_some()),
            pairing_code: Mutex::new(pairing_code),
            session_token: Mutex::new(session_token),
            session_gate: Mutex::new(()),
            session_generation: AtomicU64::new(0),
            listener_ready: AtomicBool::new(false),
            failed_pair_attempts: AtomicU8::new(0),
            problem: Mutex::new(None),
        });

        match TcpListener::bind(ADDRESS) {
            Ok(listener) => {
                if let Err(error) = listener.set_nonblocking(true) {
                    *lock(&state.problem) = Some(format!("Chrome companion listener could not start: {error}"));
                    return Self { commands, state };
                }
                let server_state = Arc::clone(&state);
                match thread::Builder::new()
                    .name("opendive-chrome-companion".to_owned())
                    .spawn(move || serve(listener, receiver, server_state))
                {
                    Ok(_thread) => state.listener_ready.store(true, Ordering::Release),
                    Err(error) => {
                        *lock(&state.problem) = Some(format!("Chrome companion listener could not start: {error}"));
                    }
                }
            }
            Err(error) => {
                *lock(&state.problem) = Some(format!("Chrome companion port is unavailable: {error}"));
            }
        }
        Self { commands, state }
    }

    pub fn status(&self) -> ChromeCompanionStatus {
        let paired = self.state.paired.load(Ordering::Acquire);
        ChromeCompanionStatus {
            connected: self.state.connected.load(Ordering::Acquire),
            paired,
            pairing_code: lock(&self.state.pairing_code).clone(),
            available: self.state.listener_ready.load(Ordering::Acquire),
            problem: lock(&self.state.problem).clone(),
        }
    }

    /// Revokes the current browser session and makes a fresh one-time pairing code available.
    pub fn reset_pairing(&self) -> Result<(), String> {
        if !self.state.listener_ready.load(Ordering::Acquire) {
            return Err("The Chrome companion listener is unavailable, so pairing cannot be reset.".to_owned());
        }
        let code = pairing_code().map_err(|error| format!("A fresh Chrome pairing code could not be created: {error}"))?;
        let _session = lock(&self.state.session_gate);
        delete_persisted_token()?;
        *lock(&self.state.session_token) = None;
        *lock(&self.state.pairing_code) = Some(code);
        self.state.failed_pair_attempts.store(0, Ordering::Release);
        self.state.session_generation.fetch_add(1, Ordering::AcqRel);
        self.state.paired.store(false, Ordering::Release);
        self.state.connected.store(false, Ordering::Release);
        set_problem(&self.state, None);
        Ok(())
    }
}

impl BrowserTransport for ChromeCompanion {
    fn send(&mut self, request: BrowserRequest) -> Result<BrowserReply, String> {
        let (reply, result) = mpsc::sync_channel(1);
        {
            let _session = lock(&self.state.session_gate);
            if !self.state.paired.load(Ordering::Acquire) {
                return Err(
                    "Chrome is not paired. Open OpenDive Settings and enter its pairing code in the OpenDive Chrome companion options."
                        .to_owned(),
                );
            }
            if !self.state.connected.load(Ordering::Acquire) {
                return Err(
                    "The OpenDive Chrome companion is not connected. Open Chrome and reload the OpenDive companion extension.".to_owned(),
                );
            }
            let generation = self.state.session_generation.load(Ordering::Acquire);
            self.commands
                .send(Dispatch {
                    request,
                    reply,
                    generation,
                })
                .map_err(|_| "The OpenDive Chrome companion stopped.".to_owned())?;
        }
        result
            .recv_timeout(REQUEST_TIMEOUT + Duration::from_millis(250))
            .map_err(|_| "Chrome did not verify the requested change in time. Inspect the browser before retrying.".to_owned())?
    }
}

fn serve(listener: TcpListener, requests: Receiver<Dispatch>, state: Arc<State>) {
    loop {
        match listener.accept() {
            Ok((stream, _address)) => {
                if let Err(error) = stream.set_read_timeout(Some(Duration::from_secs(2))) {
                    set_problem(&state, format!("Chrome companion handshake failed: {error}"));
                    continue;
                }
                if let Err(error) = stream.set_write_timeout(Some(Duration::from_secs(2))) {
                    set_problem(&state, format!("Chrome companion handshake failed: {error}"));
                    continue;
                }
                match accept_extension(stream) {
                    Ok(mut socket) => {
                        set_problem(&state, None);
                        if let Err(error) = socket.get_mut().set_nonblocking(true) {
                            set_problem(&state, Some(format!("Chrome companion connection failed: {error}")));
                            continue;
                        }
                        let generation = state.session_generation.load(Ordering::Acquire);
                        let authenticated = match authenticate(&mut socket, &state, generation) {
                            Ok(authenticated) => authenticated,
                            Err(problem) => {
                                set_problem(&state, Some(problem));
                                false
                            }
                        };
                        if authenticated {
                            let _session = lock(&state.session_gate);
                            if generation == state.session_generation.load(Ordering::Acquire) && state.paired.load(Ordering::Acquire) {
                                state.connected.store(true, Ordering::Release);
                                drop(_session);
                                serve_authenticated(&mut socket, &requests, &state, generation);
                                state.connected.store(false, Ordering::Release);
                            }
                        }
                    }
                    Err(_error) => {}
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(40)),
            Err(error) => {
                set_problem(&state, Some(format!("Chrome companion listener failed: {error}")));
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

fn accept_extension(stream: TcpStream) -> Result<WebSocket<TcpStream>, String> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    accept_hdr_with_config(
        stream,
        |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            let origin = request.headers().get("origin").and_then(|value| value.to_str().ok());
            if origin == Some(EXTENSION_ORIGIN) && request.uri().path() == "/" {
                Ok(response)
            } else {
                let mut denied = ErrorResponse::new(Some("OpenDive Chrome companion only".to_owned()));
                *denied.status_mut() = StatusCode::FORBIDDEN;
                Err(denied)
            }
        },
        Some(config),
    )
    .map_err(|error| error.to_string())
}

fn authenticate(socket: &mut WebSocket<TcpStream>, state: &State, generation: u64) -> Result<bool, String> {
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Chrome companion pairing timed out. Reset pairing in OpenDive Settings to create a fresh code.".to_owned());
        }
        if generation != state.session_generation.load(Ordering::Acquire) {
            return Err("Chrome pairing was reset. Reconnect the extension and use the new code in OpenDive Settings.".to_owned());
        }
        let Some(message) = read_message(socket, remaining, state, generation)? else {
            return Err("Chrome companion disconnected during pairing.".to_owned());
        };
        let text = message
            .into_text()
            .map_err(|_| "Chrome companion sent an invalid handshake.".to_owned())?;
        if text.as_str() == "keepalive" {
            continue;
        }
        let value: Value = serde_json::from_str(text.as_str()).map_err(|_| "Chrome companion sent an invalid handshake.".to_owned())?;
        if value.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("Chrome companion protocol version is not supported.".to_owned());
        }
        let message_type = value.get("type").and_then(Value::as_str);
        let expected_fields: &[&str] = match message_type {
            Some("hello") => &["version", "type", "token"],
            Some("pair") => &["version", "type", "code"],
            _ => return Err("Chrome companion sent an unsupported handshake.".to_owned()),
        };
        if value
            .as_object()
            .is_none_or(|object| object.len() != expected_fields.len() || expected_fields.iter().any(|field| !object.contains_key(*field)))
        {
            return Err("Chrome companion sent an invalid handshake.".to_owned());
        }
        match message_type {
            Some("hello") => {
                let _session = lock(&state.session_gate);
                if generation != state.session_generation.load(Ordering::Acquire) {
                    return Err("Chrome pairing was reset. Reconnect the extension and use the new code in OpenDive Settings.".to_owned());
                }
                let offered = value.get("token").and_then(Value::as_str);
                let expected = lock(&state.session_token).clone();
                if expected.as_deref().is_some_and(|expected| offered == Some(expected)) {
                    state.paired.store(true, Ordering::Release);
                    *lock(&state.pairing_code) = None;
                    send_json(socket, &json!({ "version": 1, "type": "welcome", "authenticated": true }))?;
                    return Ok(true);
                }
                if lock(&state.pairing_code).is_some() {
                    send_json(socket, &json!({ "version": 1, "type": "pair_required" }))?;
                    continue;
                }
                send_json(socket, &json!({ "version": 1, "type": "auth_failed" }))?;
                return Err("Chrome companion authentication failed.".to_owned());
            }
            Some("pair") => {
                let token = {
                    let _session = lock(&state.session_gate);
                    if generation != state.session_generation.load(Ordering::Acquire) {
                        return Err(
                            "Chrome pairing was reset. Reconnect the extension and use the new code in OpenDive Settings.".to_owned(),
                        );
                    }
                    if state.failed_pair_attempts.load(Ordering::Acquire) >= PAIR_ATTEMPT_LIMIT {
                        send_json(socket, &json!({ "version": 1, "type": "pair_locked" }))?;
                        return Err(
                            "Chrome companion pairing is locked after repeated invalid codes. Reset pairing in OpenDive Settings to try again.".to_owned(),
                        );
                    }
                    let offered = value.get("code").and_then(Value::as_str).unwrap_or_default();
                    let expected = lock(&state.pairing_code).clone().unwrap_or_default();
                    if offered != expected {
                        state.failed_pair_attempts.fetch_add(1, Ordering::AcqRel);
                        send_json(socket, &json!({ "version": 1, "type": "pair_rejected" }))?;
                        continue;
                    }
                    match lock(&state.session_token).clone() {
                        Some(token) => token,
                        None => {
                            let token = random_token().map_err(|error| format!("Chrome companion pairing failed: {error}"))?;
                            persist_token(&token)?;
                            *lock(&state.session_token) = Some(token.clone());
                            token
                        }
                    }
                };
                send_json(socket, &json!({ "version": 1, "type": "paired_pending", "token": token }))?;
                let Some(confirmation) = read_message(socket, Duration::from_secs(8), state, generation)? else {
                    return Err("Chrome companion pairing confirmation timed out. Retry with the code in OpenDive Settings.".to_owned());
                };
                let confirmation = confirmation
                    .into_text()
                    .map_err(|_| "Chrome companion pairing confirmation was invalid.".to_owned())?;
                let confirmation: Value = serde_json::from_str(confirmation.as_str())
                    .map_err(|_| "Chrome companion pairing confirmation was invalid.".to_owned())?;
                let is_confirm = confirmation.as_object().is_some_and(|object| {
                    object.len() == 3
                        && object.get("version").and_then(Value::as_u64) == Some(1)
                        && object.get("type").and_then(Value::as_str) == Some("pair_confirm")
                        && object.get("token").and_then(Value::as_str) == Some(token.as_str())
                });
                if !is_confirm {
                    send_json(socket, &json!({ "version": 1, "type": "pair_rejected" }))?;
                    continue;
                }
                let _session = lock(&state.session_gate);
                if generation != state.session_generation.load(Ordering::Acquire)
                    || lock(&state.session_token).as_deref() != Some(token.as_str())
                {
                    send_json(socket, &json!({ "version": 1, "type": "pair_rejected" }))?;
                    return Err("Chrome pairing was reset before the new session was confirmed.".to_owned());
                }
                state.paired.store(true, Ordering::Release);
                *lock(&state.pairing_code) = None;
                send_json(socket, &json!({ "version": 1, "type": "pair_ready" }))?;
                return Ok(false);
            }
            _ => return Err("Chrome companion sent an unsupported handshake.".to_owned()),
        }
    }
}

fn serve_authenticated(socket: &mut WebSocket<TcpStream>, requests: &Receiver<Dispatch>, state: &State, generation: u64) {
    let mut pending: Option<(String, SyncSender<Result<BrowserReply, String>>, Instant, u64)> = None;
    loop {
        if generation != state.session_generation.load(Ordering::Acquire) || !state.paired.load(Ordering::Acquire) {
            break;
        }
        if pending.is_none() {
            if let Ok(dispatch) = requests.try_recv() {
                let _session = lock(&state.session_gate);
                if dispatch.generation != generation
                    || generation != state.session_generation.load(Ordering::Acquire)
                    || !state.paired.load(Ordering::Acquire)
                {
                    let _ = dispatch.reply.send(Err(
                        "Chrome pairing changed before the browser request was sent. Inspect again after reconnecting.".to_owned(),
                    ));
                    break;
                }
                let request_id = dispatch.request.request_id.clone();
                match serde_json::to_string(&dispatch.request) {
                    Ok(text) if text.len() <= MAX_MESSAGE_BYTES => {
                        if let Err(error) = socket.send(Message::Text(text.into())) {
                            let _ = dispatch.reply.send(Err(format!("Chrome companion disconnected: {error}")));
                            break;
                        }
                        pending = Some((request_id, dispatch.reply, Instant::now() + REQUEST_TIMEOUT, dispatch.generation));
                    }
                    Ok(_) => {
                        let _ = dispatch
                            .reply
                            .send(Err("Chrome request exceeded the local message-size limit.".to_owned()));
                    }
                    Err(error) => {
                        let _ = dispatch.reply.send(Err(format!("Chrome request could not be encoded: {error}")));
                    }
                }
            }
        }

        match socket.read() {
            Ok(Message::Text(text)) => {
                if text.as_str() == "keepalive" {
                    continue;
                }
                if text.len() > MAX_MESSAGE_BYTES {
                    set_problem(state, Some("Chrome companion sent an oversized message.".to_owned()));
                    break;
                }
                let value: Value = match serde_json::from_str(text.as_str()) {
                    Ok(value) => value,
                    Err(_) => {
                        set_problem(state, Some("Chrome companion sent an invalid response.".to_owned()));
                        break;
                    }
                };
                let Some((request_id, reply, _deadline, pending_generation)) = pending.take() else {
                    continue;
                };
                let _session = lock(&state.session_gate);
                if pending_generation != state.session_generation.load(Ordering::Acquire) || !state.paired.load(Ordering::Acquire) {
                    let _ = reply.send(Err(
                        "Chrome pairing changed before the browser result was verified. Inspect again after reconnecting.".to_owned(),
                    ));
                    break;
                }
                match serde_json::from_value::<BrowserReply>(value) {
                    Ok(response) if response.request_id == request_id && response.version == 1 => {
                        let _ = reply.send(Ok(response));
                    }
                    Ok(_) => {
                        let _ = reply.send(Err("Chrome companion response did not match the active request.".to_owned()));
                        break;
                    }
                    Err(_) => {
                        let _ = reply.send(Err("Chrome companion response did not match the supported protocol.".to_owned()));
                        break;
                    }
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(WebSocketError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
            Err(WebSocketError::Io(error)) if error.kind() == ErrorKind::TimedOut => {}
            Err(WebSocketError::ConnectionClosed | WebSocketError::AlreadyClosed) => break,
            Err(error) => {
                set_problem(state, Some(format!("Chrome companion connection failed: {error}")));
                break;
            }
        }

        if let Some((_, _, deadline, _)) = &pending
            && Instant::now() >= *deadline
        {
            let (_, reply, _, _) = pending.take().expect("the request is still pending");
            let _ = reply.send(Err(
                "Chrome did not verify the requested change in time. Inspect the browser before retrying.".to_owned(),
            ));
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if let Some((_, reply, _, _)) = pending.take() {
        let _ = reply.send(Err("Chrome companion disconnected before verifying the request.".to_owned()));
    }
}

fn read_message(socket: &mut WebSocket<TcpStream>, timeout: Duration, state: &State, generation: u64) -> Result<Option<Message>, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if generation != state.session_generation.load(Ordering::Acquire) {
            return Err("Chrome pairing was reset. Reconnect the extension and use the new code in OpenDive Settings.".to_owned());
        }
        match socket.read() {
            Ok(message) => return Ok(Some(message)),
            Err(WebSocketError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
            Err(WebSocketError::ConnectionClosed | WebSocketError::AlreadyClosed) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn send_json(socket: &mut WebSocket<TcpStream>, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err("Chrome companion handshake exceeded the message-size limit.".to_owned());
    }
    socket.send(Message::Text(text.into())).map_err(|error| error.to_string())
}

fn load_or_create_pairing() -> Result<(Option<String>, Option<String>), String> {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let token = load_keyring_token()?;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let token = load_file_token()?;

    // Once a token exists, a new code would let a second extension replace the active pairing.
    let code = if token.is_none() { Some(pairing_code()?) } else { None };
    Ok((token, code))
}

fn persist_token(token: &str) -> Result<(), String> {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let entry = keyring::Entry::new("com.opendive.app", "chrome-companion")
            .map_err(|error| format!("Chrome companion credential store is unavailable: {error}"))?;
        entry
            .set_password(token)
            .map_err(|error| format!("Chrome companion pairing could not be saved securely: {error}"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        persist_file_token(token)
    }
}

fn delete_persisted_token() -> Result<(), String> {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let entry = keyring::Entry::new("com.opendive.app", "chrome-companion")
            .map_err(|error| format!("Chrome companion credential store is unavailable: {error}"))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("The old Chrome companion session could not be revoked: {error}")),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let path = fallback_token_path()?;
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("The old Chrome companion session could not be revoked: {error}")),
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn load_keyring_token() -> Result<Option<String>, String> {
    let entry = keyring::Entry::new("com.opendive.app", "chrome-companion")
        .map_err(|error| format!("Chrome companion credential store is unavailable: {error}"))?;
    match entry.get_password() {
        Ok(token) if valid_token(token.trim()) => Ok(Some(token.trim().to_owned())),
        Ok(_) => {
            entry
                .delete_credential()
                .map_err(|error| format!("The invalid Chrome companion credential could not be replaced: {error}"))?;
            Ok(None)
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("Chrome companion credential store could not be read: {error}")),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn load_file_token() -> Result<Option<String>, String> {
    let path = fallback_token_path()?;
    match std::fs::read_to_string(&path) {
        Ok(token) if valid_token(token.trim()) => Ok(Some(token.trim().to_owned())),
        Ok(_) => {
            std::fs::remove_file(&path).map_err(|error| format!("Invalid Chrome companion credential could not be replaced: {error}"))?;
            Ok(None)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Chrome companion credential could not be read: {error}")),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn persist_file_token(token: &str) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    let path = fallback_token_path()?;
    let parent = path
        .parent()
        .ok_or_else(|| "Chrome companion token path has no parent folder.".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|error| format!("Chrome companion pairing could not be saved: {error}"))?;
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(&temporary)
        .map_err(|error| format!("Chrome companion pairing could not be saved: {error}"))?;
    file.write_all(token.as_bytes())
        .map_err(|error| format!("Chrome companion pairing could not be saved: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("Chrome companion pairing could not be saved: {error}"))?;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("Old Chrome companion credential could not be replaced: {error}"))?;
    }
    std::fs::rename(&temporary, path).map_err(|error| format!("Chrome companion pairing could not be saved: {error}"))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn fallback_token_path() -> Result<PathBuf, String> {
    dirs::data_local_dir()
        .map(|path| path.join("com.opendive.app").join("chrome_companion.token"))
        .ok_or_else(|| "No local application data folder is available for the Chrome companion credential.".to_owned())
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(hex(&bytes))
}

fn pairing_code() -> Result<String, String> {
    let mut bytes = [0_u8; 4];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(format!("{:08}", u32::from_le_bytes(bytes) % 100_000_000))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(char::from(DIGITS[usize::from(byte >> 4)]));
        result.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    result
}

fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn set_problem(state: &State, problem: impl Into<Option<String>>) {
    *lock(&state.problem) = problem.into();
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{hex, pairing_code, valid_token};

    #[test]
    fn session_tokens_are_fixed_length_hex() {
        let token = hex(&[0, 1, 0xfe, 0xff]);
        assert_eq!(token, "0001feff");
    }

    #[test]
    fn pairing_codes_are_eight_digits() {
        let code = pairing_code().unwrap();
        assert_eq!(code.len(), 8);
        assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
    }

    #[test]
    fn persisted_session_tokens_have_a_strict_shape() {
        assert!(valid_token(&"a5".repeat(32)));
        assert!(!valid_token(&"a5".repeat(31)));
        assert!(!valid_token(&"g5".repeat(32)));
    }
}
