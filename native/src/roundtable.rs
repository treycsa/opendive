//! The user-started local room shared with OpenDive's stdio MCP clients.

use std::collections::HashSet;
use std::fs::{self, FileTimes, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use opendive_core::roundtable::{
    ROUNDTABLE_MAX_MESSAGES, ROUNDTABLE_MAX_TEXT_CHARS, ROUNDTABLE_TTL_MS, ROUNDTABLE_VERSION, RoundtableMessage, RoundtableSession,
};

const MAX_SESSION_BYTES: u64 = 16 * 1024;
const MAX_MESSAGE_BYTES: u64 = 8 * 1024;
const MAX_TOPIC_CHARS: usize = 256;
const MAX_IDENTITY_CHARS: usize = 80;
const HEARTBEAT_INTERVAL_MS: u64 = 1_000;
const HEARTBEAT_TIMEOUT_MS: u64 = 5_000;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct AgentRoundtable {
    root: PathBuf,
    lifecycle: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    active_id: Option<String>,
    seen: HashSet<String>,
    heartbeat_at_ms: u64,
}

impl AgentRoundtable {
    pub fn new(local_folder: &Path) -> Self {
        Self {
            root: local_folder.join("roundtable"),
            lifecycle: Mutex::default(),
            state: Mutex::new(State::default()),
        }
    }

    pub fn start(&self, topic: &str) -> Result<RoundtableSession, String> {
        let _lifecycle = locked(&self.lifecycle);
        let topic = bounded_topic(topic);
        fs::create_dir_all(&self.root).map_err(|_| "The local agent room could not be opened.".to_owned())?;
        protect_directory(&self.root);
        fs::create_dir_all(self.root.join("sessions")).map_err(|_| "The local agent room could not be opened.".to_owned())?;
        protect_directory(&self.root.join("sessions"));
        match self.read_active() {
            Ok(Some(active)) if active.expires_at_ms > now_ms() && self.heartbeat_is_fresh(&active) => {
                return Err("An OpenDive agent room is already open. Stop Listen In on the running instance first.".to_owned());
            }
            Ok(Some(active)) => {
                self.remove_if_current(&active.id);
            }
            Ok(None) => {}
            Err(_) => {
                let _ = fs::remove_file(self.root.join("active.json"));
            }
        }
        self.cleanup_orphan_sessions();
        let id = unique_id();
        let started_at_ms = now_ms();
        let session = RoundtableSession {
            version: ROUNDTABLE_VERSION,
            id: id.clone(),
            topic,
            started_at_ms,
            expires_at_ms: started_at_ms.saturating_add(ROUNDTABLE_TTL_MS),
            max_messages: ROUNDTABLE_MAX_MESSAGES,
        };
        let messages = self.message_folder(&id);
        fs::create_dir_all(&messages).map_err(|_| "The local agent room could not be opened.".to_owned())?;
        protect_directory(&self.root.join("sessions").join(&id));
        protect_directory(&messages);
        self.write_heartbeat(&id)?;
        let bytes = serde_json::to_vec(&session).map_err(|_| "The local agent room could not be written.".to_owned())?;
        atomic_write(&self.root, "active.json", &id, &bytes)?;
        {
            let mut state = locked(&self.state);
            state.active_id = Some(id);
            state.seen.clear();
            state.heartbeat_at_ms = started_at_ms;
        }
        Ok(session)
    }

    pub fn stop(&self) {
        let _lifecycle = locked(&self.lifecycle);
        let active_id = locked(&self.state).active_id.take();
        if let Ok(Some(active)) = self.read_active() {
            if active_id.as_deref() == Some(active.id.as_str()) {
                self.remove_if_current(&active.id);
            }
        }
        locked(&self.state).seen.clear();
    }

    pub fn poll(&self) -> Vec<RoundtableMessage> {
        let _lifecycle = locked(&self.lifecycle);
        let Ok(Some(session)) = self.read_active() else {
            let mut state = locked(&self.state);
            state.active_id = None;
            state.seen.clear();
            return Vec::new();
        };
        let now = now_ms();
        if session.expires_at_ms <= now || !self.heartbeat_is_fresh(&session) {
            self.remove_if_current(&session.id);
            let mut state = locked(&self.state);
            state.active_id = None;
            state.seen.clear();
            return Vec::new();
        }

        let mut state = locked(&self.state);
        if state.active_id.as_deref() != Some(&session.id) {
            state.active_id = Some(session.id.clone());
            state.seen.clear();
            state.heartbeat_at_ms = now_ms();
        }
        let now = now_ms();
        if now.saturating_sub(state.heartbeat_at_ms) >= HEARTBEAT_INTERVAL_MS {
            if let Err(error) = self.write_heartbeat(&session.id) {
                crate::log::write(&format!("OpenDive room heartbeat failed: {error}"));
            } else {
                state.heartbeat_at_ms = now;
            }
        }
        let mut messages = self.read_messages(&session);
        messages.retain(|message| state.seen.insert(message.id.clone()));
        messages
    }

    fn read_active(&self) -> Result<Option<RoundtableSession>, String> {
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
            || session.topic.chars().count() > MAX_TOPIC_CHARS
            || session.max_messages == 0
            || session.max_messages > ROUNDTABLE_MAX_MESSAGES
        {
            return Err("The OpenDive agent room status is invalid.".to_owned());
        }
        Ok(Some(session))
    }

    fn read_messages(&self, session: &RoundtableSession) -> Vec<RoundtableMessage> {
        let folder = self.message_folder(&session.id);
        let Ok(entries) = fs::read_dir(folder) else {
            return Vec::new();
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
            let Ok(metadata) = fs::metadata(&path) else { continue };
            if metadata.len() > MAX_MESSAGE_BYTES {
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
        messages
    }

    fn message_folder(&self, session_id: &str) -> PathBuf {
        self.root.join("sessions").join(session_id).join("messages")
    }

    fn heartbeat_is_fresh(&self, session: &RoundtableSession) -> bool {
        let path = self.root.join("sessions").join(&session.id).join("heartbeat");
        fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age.as_millis() <= u128::from(HEARTBEAT_TIMEOUT_MS))
    }

    fn write_heartbeat(&self, session_id: &str) -> Result<(), String> {
        let path = self.root.join("sessions").join(session_id).join("heartbeat");
        if !path.exists() {
            fs::write(&path, b".").map_err(|_| "The local agent room heartbeat could not be written.".to_owned())?;
        }
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|_| "The local agent room heartbeat could not be written.".to_owned())?;
        let times = FileTimes::new().set_modified(std::time::SystemTime::now());
        file.set_times(times)
            .map_err(|_| "The local agent room heartbeat could not be written.".to_owned())
    }

    fn remove_if_current(&self, session_id: &str) {
        if self.read_active().ok().flatten().is_some_and(|active| active.id == session_id) {
            let _ = fs::remove_file(self.root.join("active.json"));
            self.schedule_session_cleanup(session_id);
        }
    }

    fn cleanup_orphan_sessions(&self) {
        let sessions = self.root.join("sessions");
        let Ok(entries) = fs::read_dir(sessions) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(session_id) = name.to_str().filter(|id| valid_id(id)) {
                self.schedule_session_cleanup(session_id);
            }
        }
    }

    fn schedule_session_cleanup(&self, session_id: &str) {
        let folder = self.root.join("sessions").join(session_id);
        let lock = folder.join("messages").join(".writer.lock");
        if !lock.exists() {
            let _ = fs::remove_dir_all(folder);
            return;
        }

        let started = std::thread::Builder::new()
            .name("opendive-roundtable-cleanup".to_owned())
            .spawn(move || {
                let lock = folder.join("messages").join(".writer.lock");
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                loop {
                    match fs::metadata(&lock) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                        Err(_) => {
                            if std::time::Instant::now() >= deadline {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Ok(metadata) => {
                            let stale = metadata
                                .modified()
                                .ok()
                                .and_then(|modified| modified.elapsed().ok())
                                .is_some_and(|age| age > std::time::Duration::from_secs(30));
                            if stale {
                                let _ = fs::remove_file(&lock);
                                break;
                            }
                            if std::time::Instant::now() >= deadline {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                    }
                }
                let _ = fs::remove_dir_all(folder);
            });
        if started.is_err() {
            crate::log::write("OpenDive room cleanup could not start");
        }
    }
}

fn valid_message(message: &RoundtableMessage, session: &RoundtableSession) -> bool {
    message.version == ROUNDTABLE_VERSION
        && message.session_id == session.id
        && valid_id(&message.id)
        && valid_identity(&message.client)
        && message.source_node.as_ref().is_none_or(|node| valid_identity(node))
        && message
            .speaker
            .as_ref()
            .is_none_or(|speaker| speaker.is_empty() || valid_identity(speaker))
        && !message.text.trim().is_empty()
        && message.text.chars().count() <= ROUNDTABLE_MAX_TEXT_CHARS
}

fn valid_identity(value: &str) -> bool {
    !value.trim().is_empty() && value.trim() == value && value.chars().count() <= MAX_IDENTITY_CHARS && !value.chars().any(char::is_control)
}

fn valid_id(value: &str) -> bool {
    (16..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn bounded_topic(topic: &str) -> String {
    let topic = topic.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = topic.chars();
    let bounded: String = chars.by_ref().take(MAX_TOPIC_CHARS).collect();
    if chars.next().is_some() {
        bounded
    } else if bounded.is_empty() {
        "OpenDive agent roundtable".to_owned()
    } else {
        bounded
    }
}

fn atomic_write(root: &Path, filename: &str, id: &str, bytes: &[u8]) -> Result<(), String> {
    let temporary = root.join(format!(".{filename}.{id}.tmp"));
    let destination = root.join(filename);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| "The local agent room could not be written.".to_owned())?;
    if file.write_all(bytes).and_then(|()| file.sync_all()).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("The local agent room could not be written.".to_owned());
    }
    drop(file);
    fs::rename(&temporary, destination).map_err(|_| {
        let _ = fs::remove_file(temporary);
        "The local agent room could not be published.".to_owned()
    })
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

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let path = std::env::temp_dir().join(format!("opendive-roundtable-{}", unique_id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn roundtable_messages_are_delivered_once_in_timestamp_order_and_removed_on_stop() {
        let local = temp_root();
        let room = AgentRoundtable::new(&local);
        let session = room.start("Voice and mesh improvements").unwrap();
        let folder = room.message_folder(&session.id);
        fs::create_dir_all(&folder).unwrap();
        for (id, timestamp, client, speaker, text) in [
            (
                "00000000000000000000000000000002",
                2,
                "Muse Code",
                Some("Reviewer"),
                "Latency is model dominated.",
            ),
            (
                "00000000000000000000000000000001",
                1,
                "Codex",
                None,
                "The transcript should stay public.",
            ),
        ] {
            let message = RoundtableMessage {
                version: ROUNDTABLE_VERSION,
                id: id.to_owned(),
                session_id: session.id.clone(),
                client: client.to_owned(),
                source_node: None,
                speaker: speaker.map(str::to_owned),
                text: text.to_owned(),
                created_at_ms: timestamp,
            };
            fs::write(folder.join(format!("{id}.json")), serde_json::to_vec(&message).unwrap()).unwrap();
        }

        let messages = room.poll();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].client, "Codex");
        assert_eq!(messages[1].identity(), "Muse Code / Reviewer");
        assert!(room.poll().is_empty());

        room.stop();

        assert!(room.poll().is_empty());
        assert!(!local.join("roundtable").join("active.json").exists());
        assert!(!folder.exists());
        let _ = fs::remove_dir_all(local);
    }

    #[test]
    fn invalid_or_oversized_agent_messages_are_not_delivered() {
        let local = temp_root();
        let room = AgentRoundtable::new(&local);
        let session = room.start("").unwrap();
        let folder = room.message_folder(&session.id);
        fs::create_dir_all(&folder).unwrap();
        let invalid = RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: "00000000000000000000000000000003".to_owned(),
            session_id: session.id.clone(),
            client: "Muse".to_owned(),
            source_node: None,
            speaker: None,
            text: "x".repeat(ROUNDTABLE_MAX_TEXT_CHARS + 1),
            created_at_ms: now_ms(),
        };
        fs::write(folder.join(format!("{}.json", invalid.id)), serde_json::to_vec(&invalid).unwrap()).unwrap();

        assert!(room.poll().is_empty());
        room.stop();
        let _ = fs::remove_dir_all(local);
    }
}
