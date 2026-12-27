//! A local, bounded room for visible messages from connected MCP agents.

use std::collections::HashSet;
use std::fs;
#[cfg(test)]
use std::fs::FileTimes;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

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
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn status() -> Result<Value, String> {
    let root = root();
    let Some(session) = active_session_at(&root)? else {
        return Ok(json!({ "active": false }));
    };
    let messages = read_messages_at(&root, &session)?;
    let mut seen = HashSet::new();
    let participants_observed = messages
        .iter()
        .filter_map(|message| {
            let identity = message.identity();
            if !seen.insert(identity.clone()) {
                return None;
            }
            let turns_used = messages
                .iter()
                .filter(|candidate| candidate.client == message.client && candidate.speaker == message.speaker)
                .count();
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
        "participants_observed": participants_observed,
    }))
}

pub fn read(session_id: &str, limit: usize, after_message_id: Option<&str>, wait_ms: u64) -> Result<Value, String> {
    let root = root();
    read_at(&root, session_id, limit, after_message_id, wait_ms)
}

fn read_at(root: &Path, session_id: &str, limit: usize, after_message_id: Option<&str>, wait_ms: u64) -> Result<Value, String> {
    if wait_ms > 5_000 {
        return Err("wait_ms must be between 0 and 5000.".to_owned());
    }
    if after_message_id.is_some_and(|id| !valid_id(id)) {
        return Err("after_message_id must be a roundtable message id.".to_owned());
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(wait_ms);
    let mut cursor = after_message_id.map(str::to_owned);
    let mut wait_for_next = after_message_id.is_none() && wait_ms > 0;
    loop {
        let session = require_session_at(root, session_id)?;
        let messages = read_messages_at(root, &session)?;
        if wait_for_next {
            cursor = messages.last().map(|message| message.id.clone());
            wait_for_next = false;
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
        if !pending.is_empty() || wait_ms == 0 || std::time::Instant::now() >= deadline {
            let next_cursor = pending.last().map(|message| message.id.clone()).or(cursor);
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
            return Ok(json!({ "session_id": session.id, "messages": messages, "cursor": next_cursor }));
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
        .filter(|candidate| candidate.client == message.client && candidate.speaker == message.speaker)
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
        let response = read_at(&root, &session.id, 24, None, 0).unwrap();

        assert_eq!(posted["accepted"], true);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].identity(), "Muse Code / Reviewer");
        assert_eq!(response["messages"][0]["identity"], "Muse Code / Reviewer");
        assert_eq!(messages[0].text, "Use the shorter playback queue.");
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

        let received = read_at(&root, &session.id, 24, first["message_id"].as_str(), 1_000).unwrap();
        writer.join().unwrap();

        assert_eq!(received["messages"].as_array().unwrap().len(), 1);
        assert_eq!(received["messages"][0]["client"], "Muse Code");
        assert_eq!(received["messages"][0]["text"], "Second thought.");
        assert_eq!(received["cursor"], received["messages"][0]["id"]);
        let _ = fs::remove_dir_all(root);
    }
}
