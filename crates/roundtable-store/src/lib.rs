//! Shared, bounded storage for the desktop and local MCP room writers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opendive_core::roundtable::{
    ROUNDTABLE_MAX_AGENT_TURNS, ROUNDTABLE_MAX_MESSAGES, ROUNDTABLE_MAX_TEXT_CHARS, ROUNDTABLE_VERSION, RoundtableMessage,
    RoundtableSession,
};

const MAX_SESSION_BYTES: u64 = 16 * 1024;
const MAX_MESSAGE_BYTES: u64 = 8 * 1024;
const MAX_PAGE_BYTES: usize = 12 * 1024;
const MAX_IDENTITY_CHARS: usize = 80;
const LOCK_WAIT: Duration = Duration::from_secs(2);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct RoomStore {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagePage {
    pub messages: Vec<RoundtableMessage>,
    pub cursor: Option<String>,
}

impl RoomStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Appends a bounded message while sharing the same writer lock used by all room clients.
    /// `source_node` must be supplied only by a caller that has authenticated a Fleet peer.
    pub fn post(
        &self,
        session_id: &str,
        client: &str,
        source_node: Option<&str>,
        speaker: Option<&str>,
        text: &str,
    ) -> Result<RoundtableMessage, String> {
        let session = self.require_session(session_id)?;
        let client = bounded_identity(client, "Unknown MCP client")?;
        let source_node = source_node.map(|value| bounded_identity(value, "")).transpose()?;
        let speaker = speaker.map(|value| bounded_identity(value, "")).transpose()?;
        let text = bounded_text(text)?;
        let folder = message_folder(&self.root, &session.id);
        fs::create_dir_all(&folder).map_err(|_| "The local agent room could not be opened.".to_owned())?;
        protect_directory(&self.root);
        protect_directory(&self.root.join("sessions"));
        protect_directory(&self.root.join("sessions").join(&session.id));
        protect_directory(&folder);
        let lock = RoomLock::acquire(&folder)?;

        let active = match self.require_session(session_id) {
            Ok(active) => active,
            Err(error) => {
                drop(lock);
                let _ = fs::remove_dir_all(self.root.join("sessions").join(session_id));
                return Err(error);
            }
        };
        if active != session {
            return Err("The OpenDive agent room changed before the message was posted.".to_owned());
        }
        let existing = read_messages(&self.root, &session)?;
        if existing.len() >= usize::from(session.max_messages) {
            return Err("This OpenDive agent room reached its message limit. Start a new Listen In room to continue.".to_owned());
        }
        let participant_turns = existing
            .iter()
            .filter(|message| same_participant(message, &client, speaker.as_deref()))
            .count();
        if participant_turns >= usize::from(session.max_agent_turns) {
            return Err("Your participant reached the reply limit for this Listen In roundtable.".to_owned());
        }

        let message = RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: unique_id(),
            session_id: session.id.clone(),
            client,
            source_node,
            speaker,
            text,
            created_at_ms: next_timestamp(&existing),
        };
        write_message(&folder, &message)?;

        if !self.active_session()?.is_some_and(|current| current.id == session.id) {
            drop(lock);
            let _ = fs::remove_dir_all(self.root.join("sessions").join(&session.id));
            return Err("The OpenDive agent room closed before the message was delivered.".to_owned());
        }
        Ok(message)
    }

    /// Returns a bounded page in timestamp order. The cursor must belong to this active room.
    pub fn read_after(&self, session_id: &str, after_id: Option<&str>, limit: usize) -> Result<MessagePage, String> {
        let session = self.require_session(session_id)?;
        let messages = read_messages(&self.root, &session)?;
        let start = match after_id {
            Some(id) => messages
                .iter()
                .position(|message| message.id == id)
                .map(|index| index + 1)
                .ok_or_else(|| "The roundtable cursor is not in the active room.".to_owned())?,
            None => 0,
        };
        let limit = limit.clamp(1, usize::from(session.max_messages));
        let mut page = Vec::new();
        for message in messages.into_iter().skip(start).take(limit) {
            let mut candidate = page.clone();
            candidate.push(message.clone());
            let encoded = serde_json::to_vec(&candidate).map_err(|_| "The agent messages could not be encoded.".to_owned())?;
            if encoded.len() > MAX_PAGE_BYTES {
                if page.is_empty() {
                    return Err("A message could not fit in a bounded OpenDive room sync page.".to_owned());
                }
                break;
            }
            page.push(message);
        }
        let cursor = page
            .last()
            .map(|message| message.id.clone())
            .or_else(|| after_id.map(str::to_owned));
        Ok(MessagePage { messages: page, cursor })
    }

    /// Imports a message through an authenticated transport, replacing any supplied node label
    /// with the transport-authenticated node name. Duplicate ids are idempotent.
    pub fn ingest_authenticated(&self, session_id: &str, authenticated_node: &str, message: &RoundtableMessage) -> Result<bool, String> {
        self.ingest(session_id, authenticated_node, message, false)
    }

    /// Imports owner-attributed messages over the authenticated owner's Fleet connection.
    pub fn ingest_owner_relay(&self, session_id: &str, authenticated_owner: &str, message: &RoundtableMessage) -> Result<bool, String> {
        self.ingest(session_id, authenticated_owner, message, true)
    }

    fn ingest(
        &self,
        session_id: &str,
        authenticated_node: &str,
        message: &RoundtableMessage,
        preserve_owner_attribution: bool,
    ) -> Result<bool, String> {
        let session = self.require_session(session_id)?;
        if message.session_id != session_id || !valid_message(message, &session) {
            return Err("The remote agent message is invalid for this OpenDive room.".to_owned());
        }
        let authenticated_node = bounded_identity(authenticated_node, "")?;
        let folder = message_folder(&self.root, session_id);
        fs::create_dir_all(&folder).map_err(|_| "The local agent room could not be opened.".to_owned())?;
        protect_directory(&self.root);
        protect_directory(&self.root.join("sessions"));
        protect_directory(&self.root.join("sessions").join(session_id));
        protect_directory(&folder);
        let lock = RoomLock::acquire(&folder)?;
        let active = self.require_session(session_id)?;
        if active != session {
            return Err("The OpenDive agent room changed before the remote message was posted.".to_owned());
        }
        let path = folder.join(format!("{}.json", message.id));
        if path.exists() {
            return Ok(false);
        }
        let existing = read_messages(&self.root, &session)?;
        if existing.len() >= usize::from(session.max_messages) {
            return Err("This OpenDive agent room reached its message limit. Start a new Listen In room to continue.".to_owned());
        }
        let mut canonical = message.clone();
        let participant_turns = existing
            .iter()
            .filter(|existing| same_participant(existing, &canonical.client, canonical.speaker.as_deref()))
            .count();
        if participant_turns >= usize::from(session.max_agent_turns) {
            return Err("This participant reached the reply limit for the active Listen In roundtable.".to_owned());
        }
        if !preserve_owner_attribution || canonical.source_node.is_none() {
            canonical.source_node = Some(authenticated_node);
        }
        canonical.created_at_ms = next_timestamp(&existing);
        write_message(&folder, &canonical)?;
        if !self.active_session()?.is_some_and(|current| current.id == session.id) {
            drop(lock);
            let _ = fs::remove_dir_all(self.root.join("sessions").join(&session.id));
            return Err("The OpenDive agent room closed before the remote message was delivered.".to_owned());
        }
        Ok(true)
    }

    fn require_session(&self, session_id: &str) -> Result<RoundtableSession, String> {
        if !valid_id(session_id) {
            return Err("The OpenDive agent room id is invalid.".to_owned());
        }
        match self.active_session()? {
            Some(session) if session.id == session_id => Ok(session),
            _ => Err("There is no active OpenDive agent room with that id. Start Listen In in OpenDive first.".to_owned()),
        }
    }

    fn active_session(&self) -> Result<Option<RoundtableSession>, String> {
        let path = self.root.join("active.json");
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("The OpenDive agent room status could not be read.".to_owned()),
        };
        if metadata.len() > MAX_SESSION_BYTES {
            return Err("The OpenDive agent room status exceeds its size limit.".to_owned());
        }
        let bytes = fs::read(path).map_err(|_| "The OpenDive agent room status could not be read.".to_owned())?;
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
        let heartbeat = self.root.join("sessions").join(&session.id).join("heartbeat");
        let fresh = fs::metadata(heartbeat)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age <= HEARTBEAT_TIMEOUT);
        Ok(fresh.then_some(session))
    }
}

fn same_participant(message: &RoundtableMessage, client: &str, speaker: Option<&str>) -> bool {
    message.client == client && message.speaker.as_deref() == speaker
}

fn next_timestamp(messages: &[RoundtableMessage]) -> u64 {
    messages
        .last()
        .map_or_else(now_ms, |message| now_ms().max(message.created_at_ms.saturating_add(1)))
}

fn read_messages(root: &Path, session: &RoundtableSession) -> Result<Vec<RoundtableMessage>, String> {
    let folder = message_folder(root, &session.id);
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Messages in the OpenDive agent room could not be listed.".to_owned()),
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .collect::<Vec<_>>();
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
        && bounded_identity(&message.client, "").is_ok()
        && message.source_node.as_ref().is_none_or(|node| bounded_identity(node, "").is_ok())
        && message.speaker.as_ref().is_none_or(|speaker| bounded_identity(speaker, "").is_ok())
        && !message.text.trim().is_empty()
        && message.text.chars().count() <= ROUNDTABLE_MAX_TEXT_CHARS
        && !message.text.chars().any(char::is_control)
}

fn bounded_identity(value: &str, fallback: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        if fallback.is_empty() {
            return Ok(String::new());
        }
        return Ok(fallback.to_owned());
    }
    if value.len() > MAX_IDENTITY_CHARS * 4 || value.chars().count() > MAX_IDENTITY_CHARS || value.chars().any(char::is_control) {
        return Err("The agent identity must be plain text and fit the configured length limit.".to_owned());
    }
    Ok(value.to_owned())
}

fn bounded_text(value: &str) -> Result<String, String> {
    if value.len() > ROUNDTABLE_MAX_TEXT_CHARS * 4 {
        return Err(format!("Agent messages are limited to {ROUNDTABLE_MAX_TEXT_CHARS} characters."));
    }
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() || value.chars().count() > ROUNDTABLE_MAX_TEXT_CHARS || value.chars().any(char::is_control) {
        return Err(format!(
            "Agent messages must be plain text and limited to {ROUNDTABLE_MAX_TEXT_CHARS} characters."
        ));
    }
    Ok(value)
}

fn write_message(folder: &Path, message: &RoundtableMessage) -> Result<(), String> {
    let bytes = serde_json::to_vec(message).map_err(|_| "The agent message could not be encoded.".to_owned())?;
    let temporary = folder.join(format!(".{}.tmp", message.id));
    let destination = folder.join(format!("{}.json", message.id));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| "The agent message could not be stored locally.".to_owned())?;
    if file.write_all(&bytes).and_then(|()| file.sync_all()).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("The agent message could not be stored locally.".to_owned());
    }
    drop(file);
    fs::rename(&temporary, destination).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        "The agent message could not be published to the local room.".to_owned()
    })
}

fn message_folder(root: &Path, session_id: &str) -> PathBuf {
    root.join("sessions").join(session_id).join("messages")
}

fn protect_directory(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn valid_id(value: &str) -> bool {
    (16..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX.into()) as u64
}

fn unique_id() -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!(
        "{time:032x}{:08x}{:016x}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

struct RoomLock {
    path: PathBuf,
}

impl RoomLock {
    fn acquire(folder: &Path) -> Result<Self, String> {
        let path = folder.join(".writer.lock");
        let started = std::time::Instant::now();
        loop {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(30));
                    if stale {
                        let _ = fs::remove_file(&path);
                    }
                    if started.elapsed() >= LOCK_WAIT {
                        return Err("The OpenDive agent room is busy; try posting again in a moment.".to_owned());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return Err("The OpenDive agent room is unavailable for posting.".to_owned()),
            }
        }
    }
}

impl Drop for RoomLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let path = std::env::temp_dir().join(format!("opendive-room-store-{}", unique_id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn active_room(root: &Path, max_messages: u16, expires_at_ms: u64) -> RoundtableSession {
        let session = RoundtableSession {
            version: ROUNDTABLE_VERSION,
            id: "0123456789abcdef0123456789abcdef".to_owned(),
            topic: "mesh review".to_owned(),
            started_at_ms: now_ms(),
            expires_at_ms,
            max_messages,
            max_agent_turns: 2,
        };
        fs::write(root.join("active.json"), serde_json::to_vec(&session).unwrap()).unwrap();
        let folder = root.join("sessions").join(&session.id);
        fs::create_dir_all(folder.join("messages")).unwrap();
        fs::write(folder.join("heartbeat"), b".").unwrap();
        session
    }

    #[test]
    fn post_uses_authenticated_node_identity_and_enforces_the_shared_room_cap() {
        let root = temp_root();
        let session = active_room(&root, 1, now_ms() + 60_000);
        let store = RoomStore::new(&root);

        let posted = store
            .post(&session.id, "Codex", Some("rjs-air"), Some("Reviewer"), "Bound it to the node.")
            .unwrap();
        assert_eq!(posted.identity(), "rjs-air · Codex / Reviewer");
        assert!(store.post(&session.id, "Muse Code", None, None, "A second message.").is_err());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn expired_room_rejects_posts() {
        let root = temp_root();
        let session = active_room(&root, 2, now_ms().saturating_sub(1));
        let store = RoomStore::new(&root);

        assert!(store.post(&session.id, "Codex", None, None, "Too late.").is_err());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remote_imports_are_node_attributed_idempotent_and_readable_in_pages() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let message = RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: "00000000000000000000000000000001".to_owned(),
            session_id: session.id.clone(),
            client: "Muse Code".to_owned(),
            source_node: Some("spoofed-node".to_owned()),
            speaker: Some("Reviewer".to_owned()),
            text: "Keep each voice visibly identified.".to_owned(),
            created_at_ms: now_ms(),
        };
        assert!(store.ingest_authenticated(&session.id, "rjs-air", &message).unwrap());
        assert!(!store.ingest_authenticated(&session.id, "rjs-air", &message).unwrap());
        let first = store.read_after(&session.id, None, 1).unwrap();
        assert_eq!(first.messages.len(), 1);
        assert_eq!(first.messages[0].identity(), "rjs-air · Muse Code / Reviewer");
        assert_eq!(first.cursor.as_deref(), Some(message.id.as_str()));
        assert!(store.read_after(&session.id, Some("not-a-room-message"), 1).is_err());

        let relayed = RoundtableMessage {
            id: "00000000000000000000000000000002".to_owned(),
            source_node: Some("origin-node".to_owned()),
            text: "Relay keeps the original node attribution.".to_owned(),
            ..message
        };
        assert!(store.ingest_owner_relay(&session.id, "room-owner", &relayed).unwrap());
        let second = store.read_after(&session.id, first.cursor.as_deref(), 1).unwrap();
        assert_eq!(second.messages[0].identity(), "origin-node · Muse Code / Reviewer");
        assert_eq!(second.cursor.as_deref(), Some(relayed.id.as_str()));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sync_pages_stay_under_the_transport_byte_limit_for_maximum_utf8_messages() {
        let root = temp_root();
        let session = active_room(&root, 12, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        for _ in 0..8 {
            store
                .post(&session.id, "Muse Code", None, None, &"🙂".repeat(ROUNDTABLE_MAX_TEXT_CHARS))
                .unwrap();
        }

        let first = store.read_after(&session.id, None, 8).unwrap();
        let encoded = serde_json::to_vec(&first.messages).unwrap();
        assert!(!first.messages.is_empty());
        assert!(encoded.len() <= MAX_PAGE_BYTES);
        let second = store.read_after(&session.id, first.cursor.as_deref(), 8).unwrap();
        assert_eq!(first.messages.len() + second.messages.len(), 8);

        let _ = fs::remove_dir_all(root);
    }
}
