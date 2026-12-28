//! A local, bounded room for visible messages from connected MCP agents.

use std::collections::{HashMap, HashSet};
use std::fs;
#[cfg(test)]
use std::fs::FileTimes;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;

#[cfg(test)]
use opendive_core::roundtable::ROUNDTABLE_DEFAULT_AGENT_TURNS;
use opendive_core::roundtable::{
    ROUNDTABLE_MAX_AGENT_TURNS, ROUNDTABLE_MAX_MESSAGES, ROUNDTABLE_MAX_TEXT_CHARS, ROUNDTABLE_VERSION, RoundtableMessage,
    RoundtableSession,
};
use serde_json::{Value, json};

const APP_FOLDER: &str = "com.opendive.app";
const MAX_SESSION_BYTES: u64 = 16 * 1024;
const MAX_MESSAGE_BYTES: u64 = 8 * 1024;
const MAX_CLIENT_CHARS: usize = 80;
const MAX_SPEAKER_CHARS: usize = 80;
const MAX_CAMERA_CAPABILITY_BYTES: u64 = 1024;
const MAX_CAMERA_FRAME_BYTES: usize = 512 * 1024;
const CAMERA_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const CAMERA_REQUEST_STATE_MAX: usize = 64;
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
const PRESENCE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(test)]
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_PRESENCE_ID: AtomicU64 = AtomicU64::new(1);
static CAMERA_REQUESTS: OnceLock<Mutex<HashMap<(String, String), std::time::Instant>>> = OnceLock::new();

enum PresenceCommand {
    SetClientName(String),
    Stop,
}

/// Keeps one self-reported MCP process visible while its stdio connection is alive.
pub struct PresenceReporter {
    connection_id: String,
    sender: Sender<PresenceCommand>,
    worker: Option<JoinHandle<()>>,
}

impl PresenceReporter {
    pub fn start(client_name: String) -> Option<Self> {
        Self::start_at(root(), client_name, PRESENCE_HEARTBEAT_INTERVAL)
    }

    fn start_at(root: PathBuf, client_name: String, interval: Duration) -> Option<Self> {
        let connection_id = presence_id();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("opendive-mcp-presence".to_owned())
            .spawn({
                let worker_connection_id = connection_id.clone();
                move || presence_loop(root, worker_connection_id, client_name, interval, receiver)
            })
            .ok()?;
        Some(Self {
            connection_id,
            sender,
            worker: Some(worker),
        })
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn set_client_name(&self, client_name: String) {
        let _ = self.sender.send(PresenceCommand::SetClientName(client_name));
    }
}

impl Drop for PresenceReporter {
    fn drop(&mut self) {
        let _ = self.sender.send(PresenceCommand::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn presence_loop(root: PathBuf, connection_id: String, mut client_name: String, interval: Duration, receiver: Receiver<PresenceCommand>) {
    let store = opendive_roundtable_store::RoomStore::new(&root);
    let mut current_session: Option<String> = None;
    loop {
        match active_session_at(&root) {
            Ok(Some(session)) => {
                if current_session.as_deref() != Some(session.id.as_str()) {
                    if let Some(previous_session) = current_session.replace(session.id.clone()) {
                        store.remove_presence(&previous_session, &connection_id);
                    }
                }
                let _ = store.heartbeat_presence(&session.id, &connection_id, &client_name);
            }
            _ => {
                if let Some(previous_session) = current_session.take() {
                    store.remove_presence(&previous_session, &connection_id);
                }
            }
        }
        match receiver.recv_timeout(interval) {
            Ok(PresenceCommand::SetClientName(next_name)) => {
                if next_name != client_name {
                    if let Some(session_id) = current_session.take() {
                        store.remove_presence(&session_id, &connection_id);
                    }
                    client_name = next_name;
                }
            }
            Ok(PresenceCommand::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    if let Some(session_id) = current_session {
        store.remove_presence(&session_id, &connection_id);
    }
}

pub fn status() -> Result<Value, String> {
    status_at(&root())
}

fn status_at(root: &Path) -> Result<Value, String> {
    let Some(session) = active_session_at(root)? else {
        return Ok(json!({ "active": false }));
    };
    let messages = read_messages_at(root, &session)?;
    let store = opendive_roundtable_store::RoomStore::new(root);
    let connected_mcp_clients_local = store
        .connected_clients(&session.id)?
        .into_iter()
        .map(|client| {
            json!({
                "mcp_client_name": client.name,
                "connections": client.connections,
                "identity_source": "self-reported",
                "last_seen_at_ms": client.last_seen_at_ms,
            })
        })
        .collect::<Vec<_>>();
    let connected_mcp_clients_remote = store
        .connected_remote_clients(&session.id)?
        .into_iter()
        .map(|client| {
            json!({
                "node": client.source_node,
                "node_identity_authenticated": true,
                "mcp_client_name": client.name,
                "connections": client.connections,
                "identity_source": "self-reported",
                "last_seen_at_ms": client.last_seen_at_ms,
            })
        })
        .collect::<Vec<_>>();
    let mut seen = HashSet::new();
    let participants_observed = messages
        .iter()
        .filter_map(|message| {
            let identity = message.identity();
            if !seen.insert(identity.clone()) {
                return None;
            }
            let turns_used = messages.iter().filter(|candidate| same_participant(candidate, message)).count();
            Some(json!({
                "identity": identity,
                "authenticated_node": message.source_node.as_deref(),
                "node_identity_authenticated": message.source_node.is_some(),
                "mcp_client_name": message.client.as_str(),
                "speaker_label": message.speaker.as_deref(),
                "turns_used": turns_used,
                "turns_remaining": usize::from(session.max_agent_turns).saturating_sub(turns_used),
            }))
        })
        .collect::<Vec<_>>();
    let camera_sharing_enabled = camera_capability_matches(root, &session.id);
    Ok(json!({
        "active": true,
        "version": session.version,
        "session_id": session.id,
        "topic": session.topic,
        "started_at_ms": session.started_at_ms,
        "expires_at_ms": session.expires_at_ms,
        "messages": messages.len(),
        "message_limit": session.max_messages,
        "max_agent_turns": session.max_agent_turns,
        "camera_sharing_enabled": camera_sharing_enabled,
        "camera_share_scope": if camera_sharing_enabled { "local host only; remote Fleet camera delivery is unavailable" } else { "off" },
        "connected_mcp_clients_local": connected_mcp_clients_local,
        "connected_mcp_clients_remote": connected_mcp_clients_remote,
        "participants_observed": participants_observed,
    }))
}

/// Returns one current still only to the active local MCP caller after room camera consent.
pub fn camera_frame(session_id: &str, client_name: &str, connection_id: &str) -> Result<Value, String> {
    camera_frame_at(&root(), session_id, client_name, connection_id)
}

fn camera_frame_at(root: &Path, session_id: &str, client_name: &str, connection_id: &str) -> Result<Value, String> {
    let session = require_session_at(root, session_id)?;
    if !camera_capability_matches(root, &session.id) {
        return Err("Listen In camera sharing is off. The user must explicitly start a room with camera sharing enabled.".to_owned());
    }
    let store = opendive_roundtable_store::RoomStore::new(root);
    if !store.has_connected_client(&session.id, connection_id, client_name)? {
        return Err("This MCP client is not a currently connected local Listen In participant.".to_owned());
    }
    check_camera_request_rate(&session.id, connection_id)?;
    let path = root.join("camera-capability.json");
    let metadata = fs::metadata(&path).map_err(|_| "The local camera preview is not available.".to_owned())?;
    if metadata.len() > MAX_CAMERA_CAPABILITY_BYTES {
        return Err("The local camera room capability exceeds its size limit.".to_owned());
    }
    let bytes = fs::read(&path).map_err(|_| "The local camera preview is not available.".to_owned())?;
    let capability: Value = serde_json::from_slice(&bytes).map_err(|_| "The local camera room capability is invalid.".to_owned())?;
    let capability_session_id = capability.get("session_id").and_then(Value::as_str);
    let port = capability
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok());
    let token = capability.get("token").and_then(Value::as_str);
    if capability.as_object().is_none_or(|object| object.len() != 3)
        || capability_session_id != Some(session.id.as_str())
        || port.is_none_or(|port| port == 0)
        || token.is_none_or(|token| token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("The local camera room capability is invalid or expired.".to_owned());
    }
    let address = SocketAddr::from(([127, 0, 0, 1], port.expect("validated camera port")));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500))
        .map_err(|_| "The local camera preview is not responding.".to_owned())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| "The local camera preview is not responding.".to_owned())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| "The local camera preview is not responding.".to_owned())?;
    let request = serde_json::to_vec(&serde_json::json!({ "session_id": session.id, "token": token.expect("validated camera token") }))
        .map_err(|_| "The local camera request could not be created.".to_owned())?;
    let request_length = u16::try_from(request.len()).map_err(|_| "The local camera request is too large.".to_owned())?;
    stream
        .write_all(&request_length.to_be_bytes())
        .and_then(|()| stream.write_all(&request))
        .map_err(|_| "The local camera preview is not responding.".to_owned())?;
    let mut length = [0u8; 4];
    stream
        .read_exact(&mut length)
        .map_err(|_| "The local camera preview did not return a still.".to_owned())?;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length < 4 || length > MAX_CAMERA_FRAME_BYTES {
        return Err("The local camera preview did not return a valid still.".to_owned());
    }
    let mut jpeg = vec![0u8; length];
    stream
        .read_exact(&mut jpeg)
        .map_err(|_| "The local camera still could not be read.".to_owned())?;
    if !jpeg.starts_with(&[0xff, 0xd8]) || !jpeg.ends_with(&[0xff, 0xd9]) {
        return Err("The local camera preview returned an invalid image.".to_owned());
    }
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
    Ok(serde_json::json!({
        "content": [
            { "type": "text", "text": "One current camera still from this computer's explicitly shared Listen In room." },
            { "type": "image", "data": data, "mimeType": "image/jpeg" },
        ],
        "structuredContent": { "session_id": session.id, "frame": "latest still", "scope": "local MCP caller" },
        "isError": false,
    }))
}

fn check_camera_request_rate(session_id: &str, connection_id: &str) -> Result<(), String> {
    let requests = CAMERA_REQUESTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut requests = requests.lock().unwrap_or_else(|error| error.into_inner());
    requests.retain(|_, at| at.elapsed() <= Duration::from_secs(30));
    let key = (session_id.to_owned(), connection_id.to_owned());
    if requests.get(&key).is_some_and(|last| last.elapsed() < CAMERA_REQUEST_INTERVAL) {
        return Err("Wait one second before requesting another Listen In camera still.".to_owned());
    }
    if !requests.contains_key(&key) && requests.len() >= CAMERA_REQUEST_STATE_MAX {
        return Err("The local camera request limit is full. Try again after an active room ends.".to_owned());
    }
    requests.insert(key, std::time::Instant::now());
    Ok(())
}

fn camera_capability_matches(root: &Path, session_id: &str) -> bool {
    let path = root.join("camera-capability.json");
    let Ok(metadata) = fs::metadata(&path) else { return false };
    if metadata.len() > MAX_CAMERA_CAPABILITY_BYTES {
        return false;
    }
    let Ok(bytes) = fs::read(path) else { return false };
    let Ok(capability) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(object) = capability.as_object() else { return false };
    let port = capability.get("port").and_then(Value::as_u64);
    let token = capability.get("token").and_then(Value::as_str);
    object.len() == 3
        && capability.get("session_id").and_then(Value::as_str) == Some(session_id)
        && port.is_some_and(|port| (1..=u64::from(u16::MAX)).contains(&port))
        && token.is_some_and(|token| token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub fn read(
    session_id: &str,
    limit: usize,
    after_message_id: Option<&str>,
    after_stream_cursor: Option<u64>,
    wait_ms: u64,
) -> Result<Value, String> {
    let root = root();
    read_at(&root, session_id, limit, after_message_id, after_stream_cursor, wait_ms)
}

fn read_at(
    root: &Path,
    session_id: &str,
    limit: usize,
    after_message_id: Option<&str>,
    after_stream_cursor: Option<u64>,
    wait_ms: u64,
) -> Result<Value, String> {
    if wait_ms > 5_000 {
        return Err("wait_ms must be between 0 and 5000.".to_owned());
    }
    if after_message_id.is_some_and(|id| !valid_id(id)) {
        return Err("after_message_id must be a roundtable message id.".to_owned());
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(wait_ms);
    let mut cursor = after_message_id.map(str::to_owned);
    let mut stream_cursor = after_stream_cursor;
    let mut establish_wait_baseline = wait_ms > 0;
    loop {
        let session = require_session_at(root, session_id)?;
        let messages = read_messages_at(root, &session)?;
        let store = opendive_roundtable_store::RoomStore::new(root);
        let mut stream_page = store.read_stream_after(&session.id, stream_cursor)?;
        if establish_wait_baseline {
            if cursor.is_none() {
                cursor = messages.last().map(|message| message.id.clone());
            }
            if stream_cursor.is_none() {
                stream_cursor = Some(stream_page.cursor);
            }
            establish_wait_baseline = false;
            stream_page = store.read_stream_after(&session.id, stream_cursor)?;
        }
        let cursor_index = match cursor.as_deref() {
            Some(id) => Some(
                messages
                    .iter()
                    .position(|message| message.id == id)
                    .ok_or_else(|| "The roundtable cursor is not in the active room.".to_owned())?,
            ),
            None => None,
        };
        let start = cursor_index.map_or(0, |index| index + 1);
        let mut pending = messages.into_iter().skip(start).collect::<Vec<_>>();
        let limit = limit.clamp(1, usize::from(session.max_messages));
        if pending.len() > limit {
            pending.drain(..pending.len() - limit);
        }
        if !pending.is_empty() || !stream_page.updates.is_empty() || wait_ms == 0 || std::time::Instant::now() >= deadline {
            let next_cursor = pending.last().map(|message| message.id.clone()).or(cursor);
            let next_stream_cursor = stream_page
                .updates
                .iter()
                .take(limit)
                .last()
                .map_or(stream_page.cursor, |stream| stream.cursor);
            let messages = pending
                .into_iter()
                .map(|message| {
                    let mut value = serde_json::to_value(&message).map_err(|_| "The agent messages could not be read.".to_owned())?;
                    if let Some(fields) = value.as_object_mut() {
                        fields.insert("identity".to_owned(), json!(message.identity()));
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            let stream_updates = stream_page
                .updates
                .into_iter()
                .take(limit)
                .map(|stream| {
                    let identity = format!(
                        "{}OpenDive model / {}",
                        stream.source_node.as_deref().map_or_else(String::new, |node| format!("{node} · ")),
                        stream.model_label
                    );
                    let mut value =
                        serde_json::to_value(&stream).map_err(|_| "The transient agent streams could not be read.".to_owned())?;
                    if let Some(fields) = value.as_object_mut() {
                        fields.remove("owner_relayed");
                        fields.insert("identity".to_owned(), json!(identity));
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(json!({
                "session_id": session.id,
                "messages": messages,
                "cursor": next_cursor,
                "stream_updates": stream_updates,
                "stream_cursor": next_stream_cursor,
            }));
        }
        thread::sleep(Duration::from_millis(100).min(deadline.saturating_duration_since(std::time::Instant::now())));
    }
}

pub fn post(session_id: &str, client: &str, speaker: Option<&str>, text: &str) -> Result<Value, String> {
    post_at(&root(), session_id, client, speaker, text)
}

fn post_at(root: &Path, session_id: &str, client: &str, speaker: Option<&str>, text: &str) -> Result<Value, String> {
    let store = opendive_roundtable_store::RoomStore::new(root);
    let message = store.post(session_id, client, None, speaker, text)?;
    let session = require_session_at(root, session_id)?;
    let turns_used = read_messages_at(root, &session)?
        .iter()
        .filter(|candidate| same_participant(candidate, &message))
        .count();

    Ok(json!({
        "session_id": message.session_id,
        "message_id": message.id,
        "identity": message.identity(),
        "accepted": true,
        "message_count": read_messages_at(root, &session)?.len(),
        "message_limit": session.max_messages,
        "turns_used": turns_used,
        "turns_remaining": usize::from(session.max_agent_turns).saturating_sub(turns_used),
    }))
}

fn same_participant(candidate: &RoundtableMessage, participant: &RoundtableMessage) -> bool {
    candidate.source_node.as_deref() == participant.source_node.as_deref()
        && candidate.client == participant.client
        && candidate.speaker == participant.speaker
}

pub fn client_identity(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "Unknown MCP client".to_owned();
    };
    bounded_name(value, MAX_CLIENT_CHARS, "Unknown MCP client").unwrap_or_else(|_| "Unknown MCP client".to_owned())
}

fn bounded_name(value: &str, maximum: usize, fallback: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        if fallback.is_empty() {
            return Ok(String::new());
        }
        return Ok(fallback.to_owned());
    }
    if value.len() > maximum.saturating_mul(4) || value.chars().any(char::is_control) || value.chars().count() > maximum {
        return Err("The agent identity must be plain text and fit the configured length limit.".to_owned());
    }
    Ok(value.to_owned())
}

fn active_session_at(root: &Path) -> Result<Option<RoundtableSession>, String> {
    let path = root.join("active.json");
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("The OpenDive agent room status could not be read.".to_owned()),
    };
    if metadata.len() > MAX_SESSION_BYTES {
        return Err("The OpenDive agent room status exceeds its size limit.".to_owned());
    }
    let bytes = fs::read(&path).map_err(|_| "The OpenDive agent room status could not be read.".to_owned())?;
    let session: RoundtableSession =
        serde_json::from_slice(&bytes).map_err(|_| "The OpenDive agent room uses an unsupported format.".to_owned())?;
    if session.version != ROUNDTABLE_VERSION
        || !valid_id(&session.id)
        || session.topic.chars().count() > 256
        || session.max_messages == 0
        || session.max_messages > ROUNDTABLE_MAX_MESSAGES
        || !(1..=ROUNDTABLE_MAX_AGENT_TURNS).contains(&session.max_agent_turns)
    {
        return Err("The OpenDive agent room status is invalid.".to_owned());
    }
    if session.expires_at_ms <= now_ms() {
        return Ok(None);
    }
    let heartbeat = root.join("sessions").join(&session.id).join("heartbeat");
    let heartbeat_fresh = fs::metadata(heartbeat)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age <= HEARTBEAT_TIMEOUT);
    if !heartbeat_fresh {
        return Ok(None);
    }
    Ok(Some(session))
}

fn require_session_at(root: &Path, session_id: &str) -> Result<RoundtableSession, String> {
    if !valid_id(session_id) {
        return Err("The OpenDive agent room id is invalid.".to_owned());
    }
    match active_session_at(root)? {
        Some(session) if session.id == session_id => Ok(session),
        _ => Err("There is no active OpenDive agent room with that id. Start Listen In in OpenDive first.".to_owned()),
    }
}

fn read_messages_at(root: &Path, session: &RoundtableSession) -> Result<Vec<RoundtableMessage>, String> {
    let folder = message_folder_at(root, &session.id);
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Messages in the OpenDive agent room could not be listed.".to_owned()),
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "json") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut messages = Vec::new();
    for path in paths.into_iter().take(usize::from(session.max_messages)) {
        if !fs::metadata(&path).is_ok_and(|metadata| metadata.len() <= MAX_MESSAGE_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(path) else { continue };
        let Ok(message) = serde_json::from_slice::<RoundtableMessage>(&bytes) else {
            continue;
        };
        if valid_message(&message, session) {
            messages.push(message);
        }
    }
    messages.sort_by(|left, right| (left.created_at_ms, &left.id).cmp(&(right.created_at_ms, &right.id)));
    Ok(messages)
}

fn valid_message(message: &RoundtableMessage, session: &RoundtableSession) -> bool {
    message.version == ROUNDTABLE_VERSION
        && message.session_id == session.id
        && valid_id(&message.id)
        && !message.client.trim().is_empty()
        && message.client.chars().count() <= MAX_CLIENT_CHARS
        && message
            .speaker
            .as_ref()
            .is_none_or(|speaker| speaker.chars().count() <= MAX_SPEAKER_CHARS)
        && !message.text.trim().is_empty()
        && message.text.chars().count() <= ROUNDTABLE_MAX_TEXT_CHARS
        && !message.text.chars().any(char::is_control)
}

fn valid_id(value: &str) -> bool {
    (16..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn root() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_FOLDER)
        .join("roundtable")
}

fn message_folder_at(root: &Path, session_id: &str) -> PathBuf {
    root.join("sessions").join(session_id).join("messages")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX.into()) as u64
}

fn presence_id() -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!(
        "{time:032x}{:08x}{:016x}",
        std::process::id(),
        NEXT_PRESENCE_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
fn unique_id() -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!(
        "{time:032x}{:08x}{:016x}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    fn test_root() -> PathBuf {
        let path = std::env::temp_dir().join(format!("opendive-mcp-room-{}", unique_id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_session(root: &Path, max_messages: u16, expires_at_ms: u64) -> RoundtableSession {
        let session = RoundtableSession {
            version: ROUNDTABLE_VERSION,
            id: "0123456789abcdef0123456789abcdef".to_owned(),
            topic: "agent coordination".to_owned(),
            started_at_ms: now_ms(),
            expires_at_ms,
            max_messages,
            max_agent_turns: ROUNDTABLE_DEFAULT_AGENT_TURNS,
        };
        fs::write(root.join("active.json"), serde_json::to_vec(&session).unwrap()).unwrap();
        fs::create_dir_all(root.join("sessions").join(&session.id)).unwrap();
        fs::write(root.join("sessions").join(&session.id).join("heartbeat"), b".").unwrap();
        session
    }

    #[test]
    fn public_posts_are_readable_with_the_mcp_client_and_claimed_speaker_identity() {
        let root = test_root();
        let session = write_session(&root, 2, now_ms() + 60_000);

        let posted = post_at(&root, &session.id, "Muse Code", Some("Reviewer"), "Use the shorter playback queue.").unwrap();
        let messages = read_messages_at(&root, &session).unwrap();
        let response = read_at(&root, &session.id, 24, None, None, 0).unwrap();

        assert_eq!(posted["accepted"], true);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].identity(), "Muse Code / Reviewer");
        assert_eq!(response["messages"][0]["identity"], "Muse Code / Reviewer");
        assert_eq!(messages[0].text, "Use the shorter playback queue.");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn read_exposes_transient_streams_with_a_separate_cursor() {
        let root = test_root();
        let session = write_session(&root, 4, now_ms() + 60_000);
        let store = opendive_roundtable_store::RoomStore::new(&root);
        let stream = opendive_core::roundtable::RoundtableStreamUpdate {
            session_id: session.id.clone(),
            turn_id: "fedcba9876543210fedcba9876543210".to_owned(),
            source_node: None,
            model_label: "Qwen local".to_owned(),
            sequence: 0,
            delta: "Draft answer".to_owned(),
            replace_text: false,
            state: opendive_core::roundtable::RoundtableStreamState::Open,
            final_text: None,
            message_id: None,
        };
        store.append_stream_update(&stream, Some("rjs-air"), false).unwrap();

        let first = read_at(&root, &session.id, 24, None, None, 0).unwrap();
        assert_eq!(first["messages"].as_array().unwrap().len(), 0);
        assert_eq!(first["stream_updates"][0]["text"], "Draft answer");
        assert_eq!(first["stream_updates"][0]["identity"], "rjs-air · OpenDive model / Qwen local");
        assert!(first["stream_cursor"].as_u64().unwrap() > 0);

        let next = read_at(&root, &session.id, 24, None, first["stream_cursor"].as_u64(), 0).unwrap();
        assert!(next["stream_updates"].as_array().unwrap().is_empty());
        assert_eq!(next["stream_cursor"], first["stream_cursor"]);

        let next_update = opendive_core::roundtable::RoundtableStreamUpdate {
            sequence: 1,
            delta: " is complete.".to_owned(),
            ..stream
        };
        let writer_store = store.clone();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            writer_store.append_stream_update(&next_update, Some("rjs-air"), false).unwrap();
        });
        let waited = read_at(&root, &session.id, 24, None, first["stream_cursor"].as_u64(), 1_000).unwrap();
        writer.join().unwrap();
        assert_eq!(waited["stream_updates"][0]["text"], "Draft answer is complete.");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn participant_turn_counts_are_scoped_to_the_authenticated_node() {
        let root = test_root();
        let session = write_session(&root, 8, now_ms() + 60_000);
        let store = opendive_roundtable_store::RoomStore::new(&root);
        store
            .post(
                &session.id,
                "OpenDive model",
                Some("rjs-air"),
                Some("Qwen · qwen3.5"),
                "Air model reply.",
            )
            .unwrap();
        store
            .post(
                &session.id,
                "OpenDive model",
                Some("rjs-tower"),
                Some("Qwen · qwen3.5"),
                "Tower model reply.",
            )
            .unwrap();

        let local_post = post_at(&root, &session.id, "OpenDive model", Some("Qwen · qwen3.5"), "Local model reply.").unwrap();
        assert_eq!(local_post["turns_used"], 1);
        assert_eq!(local_post["turns_remaining"], 1);

        let status = status_at(&root).unwrap();
        let observed = status["participants_observed"].as_array().unwrap();
        assert_eq!(observed.len(), 3);
        for participant in observed {
            assert_eq!(participant["turns_used"], 1);
            assert_eq!(participant["turns_remaining"], 1);
        }
        let nodes = observed
            .iter()
            .filter_map(|participant| participant["authenticated_node"].as_str())
            .collect::<HashSet<_>>();
        assert_eq!(nodes, HashSet::from(["rjs-air", "rjs-tower"]));
        assert!(observed.iter().any(|participant| participant["authenticated_node"].is_null()));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn status_separates_live_local_mcp_connections_from_observed_speakers() {
        let root = test_root();
        let session = write_session(&root, 2, now_ms() + 60_000);
        let store = opendive_roundtable_store::RoomStore::new(&root);
        store
            .heartbeat_presence(&session.id, "00000000000000000000000000000001", "Muse Code")
            .unwrap();
        store
            .replace_remote_presence(
                &session.id,
                "rjs-air",
                &[opendive_roundtable_store::McpClientSummary {
                    name: "Claude Code".to_owned(),
                    connections: 1,
                }],
            )
            .unwrap();
        post_at(&root, &session.id, "Codex", None, "A public answer.").unwrap();

        let status = status_at(&root).unwrap();
        assert_eq!(status["camera_sharing_enabled"], false);
        assert_eq!(status["camera_share_scope"], "off");
        assert_eq!(status["connected_mcp_clients_local"][0]["mcp_client_name"], "Muse Code");
        assert_eq!(status["connected_mcp_clients_local"][0]["identity_source"], "self-reported");
        assert_eq!(status["connected_mcp_clients_remote"][0]["node"], "rjs-air");
        assert_eq!(status["connected_mcp_clients_remote"][0]["node_identity_authenticated"], true);
        assert_eq!(status["connected_mcp_clients_remote"][0]["mcp_client_name"], "Claude Code");
        assert_eq!(status["participants_observed"][0]["mcp_client_name"], "Codex");
        assert_eq!(status["connected_mcp_clients_local"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn camera_still_is_returned_once_only_for_an_enabled_local_room() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let root = test_root();
        let session = write_session(&root, 2, now_ms() + 60_000);
        let store = opendive_roundtable_store::RoomStore::new(&root);
        store
            .heartbeat_presence(&session.id, "00000000000000000000000000000003", "Muse Code")
            .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = "a".repeat(64);
        fs::write(
            root.join("camera-capability.json"),
            serde_json::to_vec(&serde_json::json!({
                "session_id": session.id,
                "port": port,
                "token": token,
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            camera_frame_at(&root, &session.id, "Muse Code", "00000000000000000000000000000004")
                .unwrap_err()
                .contains("not a currently connected local")
        );
        let expected_session_id = session.id.clone();
        let expected_token = "a".repeat(64);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request_length = [0u8; 2];
            stream.read_exact(&mut request_length).unwrap();
            let mut request = vec![0u8; usize::from(u16::from_be_bytes(request_length))];
            stream.read_exact(&mut request).unwrap();
            let request: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["session_id"], expected_session_id);
            assert_eq!(request["token"], expected_token);
            let jpeg = [0xff, 0xd8, 0x01, 0x02, 0xff, 0xd9];
            stream.write_all(&(jpeg.len() as u32).to_be_bytes()).unwrap();
            stream.write_all(&jpeg).unwrap();
        });

        let result = camera_frame_at(&root, &session.id, "Muse Code", "00000000000000000000000000000003").unwrap();
        server.join().unwrap();
        assert_eq!(result["content"][1]["type"], "image");
        assert_eq!(result["content"][1]["mimeType"], "image/jpeg");
        assert!(result["content"][1]["data"].as_str().is_some());
        assert_eq!(result["structuredContent"]["scope"], "local MCP caller");
        let status = status_at(&root).unwrap();
        assert_eq!(status["camera_sharing_enabled"], true);
        assert_eq!(
            status["camera_share_scope"],
            "local host only; remote Fleet camera delivery is unavailable"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn local_camera_requests_are_rate_limited_per_room_and_client() {
        let session_id = unique_id();
        let connection_id = format!("rate-{session_id}");
        check_camera_request_rate(&session_id, &connection_id).unwrap();
        assert!(
            check_camera_request_rate(&session_id, &connection_id)
                .unwrap_err()
                .contains("Wait one second")
        );
    }

    #[test]
    fn camera_still_is_unavailable_when_room_camera_sharing_is_off() {
        let root = test_root();
        let session = write_session(&root, 2, now_ms() + 60_000);
        assert!(
            camera_frame_at(&root, &session.id, "Muse Code", "00000000000000000000000000000003")
                .unwrap_err()
                .contains("camera sharing is off")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn presence_reporter_discovers_rooms_started_later_and_removes_lease_on_drop() {
        let root = test_root();
        let reporter = PresenceReporter::start_at(root.clone(), "Codex".to_owned(), Duration::from_millis(10)).unwrap();
        thread::sleep(Duration::from_millis(25));
        let session = write_session(&root, 2, now_ms() + 60_000);

        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while status_at(&root).unwrap()["connected_mcp_clients_local"]
            .as_array()
            .unwrap()
            .is_empty()
            && std::time::Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        let status = status_at(&root).unwrap();
        assert_eq!(status["connected_mcp_clients_local"][0]["mcp_client_name"], "Codex");

        drop(reporter);
        assert!(
            opendive_roundtable_store::RoomStore::new(&root)
                .connected_clients(&session.id)
                .unwrap()
                .is_empty()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn room_message_cap_and_session_expiry_are_enforced() {
        let root = test_root();
        let session = write_session(&root, 1, now_ms() + 60_000);
        post_at(&root, &session.id, "Codex", None, "First message.").unwrap();

        assert!(post_at(&root, &session.id, "Claude Code", None, "Second message.").is_err());

        let expired = write_session(&root, 1, 0);
        assert!(active_session_at(&root).unwrap().is_none());
        assert!(root.join("active.json").exists());
        assert!(root.join("sessions").join(expired.id).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn client_name_is_bounded_and_never_defaults_to_a_fabricated_agent() {
        assert_eq!(client_identity(Some("Muse Code")), "Muse Code");
        assert_eq!(client_identity(None), "Unknown MCP client");
        assert_eq!(client_identity(Some("bad\nidentity")), "Unknown MCP client");
    }

    #[test]
    fn stale_app_heartbeat_makes_room_inactive_without_cross_process_cleanup() {
        let root = test_root();
        let session = write_session(&root, 2, now_ms() + 60_000);
        let folder = message_folder_at(&root, &session.id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("stale.json"), "{}").unwrap();
        let stale = OpenOptions::new()
            .write(true)
            .open(root.join("sessions").join(&session.id).join("heartbeat"))
            .unwrap();
        stale.set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH)).unwrap();

        assert!(active_session_at(&root).unwrap().is_none());
        assert!(root.join("active.json").exists());
        assert!(root.join("sessions").join(session.id).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_bounded_wait_returns_only_messages_after_the_cursor() {
        let root = test_root();
        let session = write_session(&root, 3, now_ms() + 60_000);
        let first = post_at(&root, &session.id, "Codex", None, "First thought.").unwrap();
        let root_for_writer = root.clone();
        let session_id = session.id.clone();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            post_at(&root_for_writer, &session_id, "Muse Code", Some("Reviewer"), "Second thought.").unwrap();
        });

        let received = read_at(&root, &session.id, 24, first["message_id"].as_str(), None, 1_000).unwrap();
        writer.join().unwrap();

        assert_eq!(received["messages"].as_array().unwrap().len(), 1);
        assert_eq!(received["messages"][0]["client"], "Muse Code");
        assert_eq!(received["messages"][0]["text"], "Second thought.");
        assert_eq!(received["cursor"], received["messages"][0]["id"]);
        let _ = fs::remove_dir_all(root);
    }
}
