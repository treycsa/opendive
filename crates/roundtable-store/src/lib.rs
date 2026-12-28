//! Shared, bounded storage for the desktop and local MCP room writers.

use std::collections::BTreeMap;
use std::fs::{self, FileTimes, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opendive_core::roundtable::{
    ROUNDTABLE_MAX_AGENT_TURNS, ROUNDTABLE_MAX_MESSAGES, ROUNDTABLE_MAX_STREAMS, ROUNDTABLE_MAX_TEXT_CHARS, ROUNDTABLE_STREAM_IDLE_MS,
    ROUNDTABLE_STREAM_RETENTION_MS, ROUNDTABLE_VERSION, RoundtableMessage, RoundtableSession, RoundtableStreamPage,
    RoundtableStreamSnapshot, RoundtableStreamState, RoundtableStreamUpdate,
};
use serde::{Deserialize, Serialize};

const MAX_SESSION_BYTES: u64 = 16 * 1024;
const MAX_MESSAGE_BYTES: u64 = 8 * 1024;
const MAX_PAGE_BYTES: usize = 12 * 1024;
const MAX_STREAM_INDEX_BYTES: u64 = 256 * 1024;
const MAX_STREAM_DELTA_BYTES: usize = ROUNDTABLE_MAX_TEXT_CHARS * 4;
const MAX_IDENTITY_CHARS: usize = 80;
const MAX_PRESENCE_BYTES: u64 = 2 * 1024;
const MAX_REMOTE_PRESENCE_BYTES: u64 = 12 * 1024;
const MAX_CONNECTED_CLIENTS: usize = 64;
const MAX_REMOTE_CLIENTS: usize = 24;
const MAX_REMOTE_NODES: usize = 12;
const LOCK_WAIT: Duration = Duration::from_secs(2);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
const PRESENCE_TIMEOUT: Duration = Duration::from_secs(15);
const REMOTE_PRESENCE_TIMEOUT: Duration = Duration::from_secs(6);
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedClient {
    pub name: String,
    pub connections: usize,
    pub last_seen_at_ms: u64,
    pub source_node: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpClientSummary {
    pub name: String,
    pub connections: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceLease {
    client_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemotePresenceSnapshot {
    node_name: String,
    clients: Vec<McpClientSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamIndex {
    cursor: u64,
    streams: Vec<RoundtableStreamSnapshot>,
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
            .filter(|message| same_participant(message, source_node.as_deref(), &client, speaker.as_deref()))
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

    /// Appends a locally generated or owner-relayed stream update. Partials are stored only in
    /// the bounded transient stream index and never enter the durable message/turn counters.
    pub fn append_stream_update(
        &self,
        update: &RoundtableStreamUpdate,
        authenticated_node: Option<&str>,
        preserve_source_attribution: bool,
    ) -> Result<Option<RoundtableStreamSnapshot>, String> {
        let session = self.require_session(&update.session_id)?;
        if !valid_stream_update(update, &session) {
            return Err("The transient Listen In stream update is invalid.".to_owned());
        }
        let authenticated_node = authenticated_node.map(|name| bounded_identity(name, "")).transpose()?;
        let source_node = if preserve_source_attribution {
            update.source_node.clone().or(authenticated_node)
        } else if let Some(authenticated) = authenticated_node {
            if update
                .source_node
                .as_deref()
                .is_some_and(|supplied| supplied != authenticated.as_str())
            {
                return Err("The transient stream source does not match its authenticated Fleet peer.".to_owned());
            }
            Some(authenticated)
        } else {
            update.source_node.clone()
        };
        let folder = stream_folder(&self.root, &session.id);
        fs::create_dir_all(&folder).map_err(|_| "The transient Listen In stream could not be opened.".to_owned())?;
        protect_directory(&self.root);
        protect_directory(&self.root.join("sessions"));
        protect_directory(&self.root.join("sessions").join(&session.id));
        protect_directory(&folder);
        let _lock = RoomLock::acquire(&folder)?;
        if self.require_session(&session.id)? != session {
            return Err("The OpenDive room changed before the transient stream update was stored.".to_owned());
        }
        let mut index = read_stream_index(&folder)?;
        if index.streams.iter().any(|stream| stream.session_id != session.id) {
            return Err("The transient Listen In stream state is invalid for this room.".to_owned());
        }
        prune_streams(&mut index, now_ms());
        let matching = index.streams.iter().position(|stream| {
            stream.session_id == update.session_id && stream.turn_id == update.turn_id && stream.source_node == source_node
        });
        if let Some(position) = matching {
            let current = &index.streams[position];
            if update.sequence <= current.sequence || current.state != RoundtableStreamState::Open {
                return Ok(None);
            }
        } else if update.sequence > 0 && !update.replace_text {
            // A delta without a base can arrive after a reconnect or after an expired stream.
            // Wait for a cumulative resync instead of exposing a truncated draft.
            return Ok(None);
        } else if index.streams.len() >= ROUNDTABLE_MAX_STREAMS {
            if let Some(position) = index
                .streams
                .iter()
                .enumerate()
                .filter(|(_, stream)| stream.state != RoundtableStreamState::Open)
                .min_by_key(|(_, stream)| stream.updated_at_ms)
                .map(|(position, _)| position)
            {
                index.streams.remove(position);
            } else {
                return Err("This Listen In room reached its active stream limit.".to_owned());
            }
        }
        let current_text = matching.map(|position| index.streams[position].text.clone()).unwrap_or_default();
        let text = if let Some(final_text) = update.final_text.as_ref() {
            final_text.clone()
        } else if update.replace_text {
            update.delta.clone()
        } else {
            format!("{current_text}{}", update.delta)
        };
        if text.chars().count() > ROUNDTABLE_MAX_TEXT_CHARS || text.len() > MAX_STREAM_DELTA_BYTES {
            return Err("The transient Listen In stream exceeded its text limit.".to_owned());
        }
        index.cursor = index.cursor.saturating_add(1);
        let snapshot = RoundtableStreamSnapshot {
            cursor: index.cursor,
            session_id: update.session_id.clone(),
            turn_id: update.turn_id.clone(),
            source_node,
            model_label: update.model_label.clone(),
            sequence: update.sequence,
            text,
            state: update.state,
            message_id: update.message_id.clone(),
            owner_relayed: preserve_source_attribution,
            updated_at_ms: now_ms(),
        };
        if let Some(position) = matching {
            index.streams[position] = snapshot.clone();
        } else {
            index.streams.push(snapshot.clone());
        }
        write_stream_index(&folder, &index)?;
        Ok(Some(snapshot))
    }

    /// Returns latest cumulative transient state after a separate stream cursor.
    pub fn read_stream_after(&self, session_id: &str, after_cursor: Option<u64>) -> Result<RoundtableStreamPage, String> {
        let session = self.require_session(session_id)?;
        let folder = stream_folder(&self.root, &session.id);
        if !folder.exists() {
            if after_cursor.is_some_and(|cursor| cursor > 0) {
                return Err("The transient stream cursor is not in the active room.".to_owned());
            }
            return Ok(RoundtableStreamPage {
                updates: Vec::new(),
                cursor: 0,
            });
        }
        let _lock = RoomLock::acquire(&folder)?;
        if self.require_session(&session.id)? != session {
            return Err("The OpenDive room changed before its transient streams were read.".to_owned());
        }
        let mut index = read_stream_index(&folder)?;
        if index.streams.iter().any(|stream| stream.session_id != session.id) {
            return Err("The transient Listen In stream state is invalid for this room.".to_owned());
        }
        let changed = prune_streams(&mut index, now_ms());
        if changed {
            write_stream_index(&folder, &index)?;
        }
        if after_cursor.is_some_and(|cursor| cursor > index.cursor) {
            return Err("The transient stream cursor is not in the active room.".to_owned());
        }
        let mut updates = index
            .streams
            .into_iter()
            .filter(|stream| after_cursor.is_none_or(|cursor| stream.cursor > cursor))
            .collect::<Vec<_>>();
        updates.sort_by_key(|stream| stream.cursor);
        Ok(RoundtableStreamPage {
            updates,
            cursor: index.cursor,
        })
    }

    /// Closes streams sourced by a peer after its authenticated bridge disconnects.
    pub fn abort_streams_from_node(&self, session_id: &str, source_node: &str) -> Result<usize, String> {
        let session = self.require_session(session_id)?;
        let source_node = bounded_identity(source_node, "")?;
        let folder = stream_folder(&self.root, &session.id);
        if !folder.exists() {
            return Ok(0);
        }
        let _lock = RoomLock::acquire(&folder)?;
        if self.require_session(&session.id)? != session {
            return Err("The OpenDive room changed before its peer streams were closed.".to_owned());
        }
        let mut index = read_stream_index(&folder)?;
        let now = now_ms();
        let mut closed = 0;
        for stream in &mut index.streams {
            if stream.source_node.as_deref() == Some(source_node.as_str()) && stream.state == RoundtableStreamState::Open {
                index.cursor = index.cursor.saturating_add(1);
                stream.cursor = index.cursor;
                stream.sequence = stream.sequence.saturating_add(1);
                stream.state = RoundtableStreamState::Aborted;
                stream.updated_at_ms = now;
                closed += 1;
            }
        }
        if closed > 0 {
            write_stream_index(&folder, &index)?;
        }
        Ok(closed)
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

    /// Refreshes a short-lived lease for one connected MCP process in the active room.
    /// The client name is self-reported and is not an authenticated agent identity.
    pub fn heartbeat_presence(&self, session_id: &str, connection_id: &str, client_name: &str) -> Result<(), String> {
        let session = self.require_session(session_id)?;
        if !valid_id(connection_id) {
            return Err("The MCP connection id is invalid.".to_owned());
        }
        let client_name = bounded_identity(client_name, "Unknown MCP client")?;
        let folder = presence_folder(&self.root, session_id);
        fs::create_dir_all(&folder).map_err(|_| "The local agent room presence could not be opened.".to_owned())?;
        protect_directory(&self.root);
        protect_directory(&self.root.join("sessions"));
        protect_directory(&self.root.join("sessions").join(session_id));
        protect_directory(&folder);
        let lock = RoomLock::acquire(&folder)?;
        prune_presence(&folder);

        let path = presence_path(&self.root, session_id, connection_id);
        if !path.exists() {
            if fresh_presence_count(&folder) >= MAX_CONNECTED_CLIENTS {
                return Err("This OpenDive room reached its connected MCP client limit.".to_owned());
            }
            let bytes = serde_json::to_vec(&PresenceLease {
                client_name: client_name.clone(),
            })
            .map_err(|_| "The MCP connection lease could not be encoded.".to_owned())?;
            if bytes.len() as u64 > MAX_PRESENCE_BYTES {
                return Err("The MCP connection lease exceeds its size limit.".to_owned());
            }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&path)
                .map_err(|_| "The MCP connection lease could not be stored.".to_owned())?;
            file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(|_| {
                let _ = fs::remove_file(&path);
                "The MCP connection lease could not be stored.".to_owned()
            })?;
        } else {
            let metadata = fs::metadata(&path).map_err(|_| "The MCP connection lease could not be read.".to_owned())?;
            if metadata.len() > MAX_PRESENCE_BYTES {
                let _ = fs::remove_file(&path);
                return Err("The MCP connection lease exceeds its size limit.".to_owned());
            }
            let bytes = fs::read(&path).map_err(|_| "The MCP connection lease could not be read.".to_owned())?;
            let existing: PresenceLease =
                serde_json::from_slice(&bytes).map_err(|_| "The MCP connection lease uses an unsupported format.".to_owned())?;
            if existing.client_name != client_name {
                return Err("The MCP connection lease identity changed unexpectedly.".to_owned());
            }
        }

        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|_| "The MCP connection lease could not be refreshed.".to_owned())?;
        file.set_times(FileTimes::new().set_modified(SystemTime::now()))
            .map_err(|_| "The MCP connection lease could not be refreshed.".to_owned())?;
        drop(lock);
        if self.require_session(session_id)? != session {
            let _ = fs::remove_file(path);
            return Err("The OpenDive agent room changed while MCP presence was refreshed.".to_owned());
        }
        Ok(())
    }

    /// Returns bounded, fresh MCP process leases for an active room, grouped by self-reported name.
    pub fn connected_clients(&self, session_id: &str) -> Result<Vec<ConnectedClient>, String> {
        self.require_session(session_id)?;
        let folder = presence_folder(&self.root, session_id);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err("The connected MCP clients could not be listed.".to_owned()),
        };
        let mut connected = BTreeMap::<String, (usize, u64)>::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let Ok(metadata) = fs::metadata(&path) else { continue };
            if metadata.len() > MAX_PRESENCE_BYTES || !presence_is_fresh(&metadata) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(lease) = serde_json::from_slice::<PresenceLease>(&bytes) else {
                continue;
            };
            if bounded_identity(&lease.client_name, "").is_err() {
                continue;
            }
            let last_seen_at_ms = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or_else(now_ms, |duration| duration.as_millis().min(u64::MAX.into()) as u64);
            let entry = connected.entry(lease.client_name).or_default();
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.max(last_seen_at_ms);
        }
        Ok(connected
            .into_iter()
            .take(MAX_CONNECTED_CLIENTS)
            .map(|(name, (connections, last_seen_at_ms))| ConnectedClient {
                name,
                connections,
                last_seen_at_ms,
                source_node: None,
            })
            .collect())
    }

    /// Confirms that one exact local MCP stdio connection still owns a fresh room lease.
    pub fn has_connected_client(&self, session_id: &str, connection_id: &str, client_name: &str) -> Result<bool, String> {
        let session = self.require_session(session_id)?;
        if !valid_id(connection_id) {
            return Ok(false);
        }
        let path = presence_path(&self.root, session_id, connection_id);
        let Ok(metadata) = fs::metadata(&path) else { return Ok(false) };
        if metadata.len() > MAX_PRESENCE_BYTES || !presence_is_fresh(&metadata) {
            return Ok(false);
        }
        let Ok(bytes) = fs::read(path) else { return Ok(false) };
        let Ok(lease) = serde_json::from_slice::<PresenceLease>(&bytes) else {
            return Ok(false);
        };
        if self.require_session(session_id)? != session {
            return Ok(false);
        }
        Ok(lease.client_name == client_name)
    }

    /// Returns bounded summaries suitable for a grant-authenticated Fleet roster reply.
    pub fn connected_client_summaries(&self, session_id: &str) -> Result<Vec<McpClientSummary>, String> {
        Ok(self
            .connected_clients(session_id)?
            .into_iter()
            .map(|client| McpClientSummary {
                name: client.name,
                connections: client.connections,
            })
            .take(MAX_REMOTE_CLIENTS)
            .collect())
    }

    /// Replaces one node's roster snapshot after the caller authenticates that Fleet peer.
    pub fn replace_remote_presence(&self, session_id: &str, authenticated_node: &str, clients: &[McpClientSummary]) -> Result<(), String> {
        let session = self.require_session(session_id)?;
        let node_name = bounded_identity(authenticated_node, "")?;
        if node_name.is_empty() || !node_name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') {
            return Err("The authenticated Fleet node name is invalid.".to_owned());
        }
        if clients.len() > MAX_REMOTE_CLIENTS
            || clients.iter().any(|client| {
                client.name.trim().is_empty()
                    || bounded_identity(&client.name, "").is_err()
                    || client.connections == 0
                    || client.connections > MAX_CONNECTED_CLIENTS
            })
            || clients.iter().map(|client| client.connections).sum::<usize>() > MAX_CONNECTED_CLIENTS
        {
            return Err("The remote MCP connection roster exceeds its limits.".to_owned());
        }
        let snapshot = RemotePresenceSnapshot {
            node_name: node_name.clone(),
            clients: clients.to_vec(),
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|_| "The remote MCP connection roster could not be encoded.".to_owned())?;
        if bytes.len() as u64 > MAX_REMOTE_PRESENCE_BYTES {
            return Err("The remote MCP connection roster exceeds its size limit.".to_owned());
        }
        let folder = remote_presence_folder(&self.root, session_id);
        fs::create_dir_all(&folder).map_err(|_| "The remote MCP connection roster could not be stored.".to_owned())?;
        protect_directory(&self.root);
        protect_directory(&self.root.join("sessions"));
        protect_directory(&self.root.join("sessions").join(session_id));
        protect_directory(&folder);
        let _lock = RoomLock::acquire(&folder)?;
        prune_remote_presence(&folder);
        let path = folder.join(format!("{node_name}.json"));
        if !path.exists() && remote_presence_count(&folder) >= MAX_REMOTE_NODES {
            return Err("This OpenDive room reached its enrolled node roster limit.".to_owned());
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|_| "The remote MCP connection roster could not be stored.".to_owned())?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| "The remote MCP connection roster could not be stored.".to_owned())?;
        let _ = file.set_times(FileTimes::new().set_modified(SystemTime::now()));
        drop(file);
        if self.require_session(session_id)? != session {
            let _ = fs::remove_file(path);
            return Err("The OpenDive agent room changed while the remote roster was updated.".to_owned());
        }
        Ok(())
    }

    /// Reads unexpired snapshots. Node names in the returned rows came from the authenticated Fleet transport.
    pub fn connected_remote_clients(&self, session_id: &str) -> Result<Vec<ConnectedClient>, String> {
        self.require_session(session_id)?;
        let folder = remote_presence_folder(&self.root, session_id);
        match fs::metadata(&folder) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err("Remote connected MCP clients could not be listed.".to_owned()),
        }
        let _lock = RoomLock::acquire(&folder)?;
        prune_remote_presence(&folder);
        let entries = fs::read_dir(&folder).map_err(|_| "Remote connected MCP clients could not be listed.".to_owned())?;
        let mut clients = Vec::new();
        for entry in entries.flatten().take(MAX_REMOTE_NODES) {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let Ok(metadata) = fs::metadata(&path) else { continue };
            if metadata.len() > MAX_REMOTE_PRESENCE_BYTES
                || !metadata
                    .modified()
                    .ok()
                    .is_some_and(|modified| SystemTime::now().duration_since(modified).unwrap_or_default() <= REMOTE_PRESENCE_TIMEOUT)
            {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(snapshot) = serde_json::from_slice::<RemotePresenceSnapshot>(&bytes) else {
                continue;
            };
            if path.file_stem().and_then(|value| value.to_str()) != Some(snapshot.node_name.as_str())
                || snapshot.clients.len() > MAX_REMOTE_CLIENTS
                || snapshot.node_name.is_empty()
                || !snapshot.node_name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                || snapshot.clients.iter().any(|client| {
                    client.name.trim().is_empty()
                        || bounded_identity(&client.name, "").is_err()
                        || client.connections == 0
                        || client.connections > MAX_CONNECTED_CLIENTS
                })
                || snapshot.clients.iter().map(|client| client.connections).sum::<usize>() > MAX_CONNECTED_CLIENTS
            {
                continue;
            }
            let last_seen_at_ms = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or_else(now_ms, |duration| duration.as_millis().min(u64::MAX.into()) as u64);
            clients.extend(snapshot.clients.into_iter().map(|client| ConnectedClient {
                name: client.name,
                connections: client.connections,
                last_seen_at_ms,
                source_node: Some(snapshot.node_name.clone()),
            }));
        }
        clients.sort_by(|left, right| left.source_node.cmp(&right.source_node).then_with(|| left.name.cmp(&right.name)));
        Ok(clients)
    }

    /// Clears one previously authenticated node's snapshot after the Fleet lease ends.
    pub fn remove_remote_presence(&self, session_id: &str, authenticated_node: &str) {
        if valid_id(session_id)
            && !authenticated_node.is_empty()
            && authenticated_node.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            let path = remote_presence_folder(&self.root, session_id).join(format!("{authenticated_node}.json"));
            let _ = fs::remove_file(path);
        }
    }

    /// Removes a process lease when its MCP stdio connection closes.
    pub fn remove_presence(&self, session_id: &str, connection_id: &str) {
        if valid_id(session_id) && valid_id(connection_id) {
            let _ = fs::remove_file(presence_path(&self.root, session_id, connection_id));
        }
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
        if !preserve_owner_attribution || canonical.source_node.is_none() {
            canonical.source_node = Some(authenticated_node);
        }
        let participant_turns = existing
            .iter()
            .filter(|existing| {
                same_participant(
                    existing,
                    canonical.source_node.as_deref(),
                    &canonical.client,
                    canonical.speaker.as_deref(),
                )
            })
            .count();
        if participant_turns >= usize::from(session.max_agent_turns) {
            return Err("This participant reached the reply limit for the active Listen In roundtable.".to_owned());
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

fn presence_folder(root: &Path, session_id: &str) -> PathBuf {
    root.join("sessions").join(session_id).join("participants")
}

fn presence_path(root: &Path, session_id: &str, connection_id: &str) -> PathBuf {
    presence_folder(root, session_id).join(format!("{connection_id}.json"))
}

fn remote_presence_folder(root: &Path, session_id: &str) -> PathBuf {
    root.join("sessions").join(session_id).join("remote_presence")
}

fn prune_remote_presence(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let valid = fs::metadata(&path).is_ok_and(|metadata| {
            metadata.len() <= MAX_REMOTE_PRESENCE_BYTES
                && metadata
                    .modified()
                    .ok()
                    .is_some_and(|modified| SystemTime::now().duration_since(modified).unwrap_or_default() <= REMOTE_PRESENCE_TIMEOUT)
        }) && fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RemotePresenceSnapshot>(&bytes).ok())
            .is_some_and(|snapshot| {
                path.file_stem().and_then(|value| value.to_str()) == Some(snapshot.node_name.as_str())
                    && !snapshot.node_name.is_empty()
                    && snapshot.node_name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    && snapshot.clients.len() <= MAX_REMOTE_CLIENTS
                    && snapshot.clients.iter().all(|client| {
                        !client.name.trim().is_empty()
                            && bounded_identity(&client.name, "").is_ok()
                            && client.connections > 0
                            && client.connections <= MAX_CONNECTED_CLIENTS
                    })
                    && snapshot.clients.iter().map(|client| client.connections).sum::<usize>() <= MAX_CONNECTED_CLIENTS
            });
        if !valid {
            let _ = fs::remove_file(path);
        }
    }
}

fn remote_presence_count(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else { return 0 };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .count()
}

fn presence_is_fresh(metadata: &fs::Metadata) -> bool {
    metadata
        .modified()
        .ok()
        .is_some_and(|modified| SystemTime::now().duration_since(modified).unwrap_or_default() <= PRESENCE_TIMEOUT)
}

fn prune_presence(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let fresh = fs::metadata(&path).is_ok_and(|metadata| metadata.len() <= MAX_PRESENCE_BYTES && presence_is_fresh(&metadata));
        if !fresh {
            let _ = fs::remove_file(path);
        }
    }
}

fn fresh_presence_count(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else { return 0 };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .filter(|path| fs::metadata(path).is_ok_and(|metadata| metadata.len() <= MAX_PRESENCE_BYTES && presence_is_fresh(&metadata)))
        .count()
}

fn same_participant(message: &RoundtableMessage, source_node: Option<&str>, client: &str, speaker: Option<&str>) -> bool {
    message.source_node.as_deref() == source_node && message.client == client && message.speaker.as_deref() == speaker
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

fn valid_stream_update(update: &RoundtableStreamUpdate, session: &RoundtableSession) -> bool {
    update.session_id == session.id
        && valid_id(&update.turn_id)
        && !update.model_label.trim().is_empty()
        && update.model_label.chars().count() <= MAX_IDENTITY_CHARS
        && !update.model_label.chars().any(char::is_control)
        && update.source_node.as_ref().is_none_or(|source| {
            !source.is_empty() && source.chars().count() <= MAX_IDENTITY_CHARS && !source.chars().any(char::is_control)
        })
        && update.delta.len() <= MAX_STREAM_DELTA_BYTES
        && update.delta.chars().count() <= ROUNDTABLE_MAX_TEXT_CHARS
        && !update
            .delta
            .chars()
            .any(|character| character.is_control() && character != '\n' && character != '\t')
        && update.final_text.as_ref().is_none_or(|text| {
            !text.trim().is_empty()
                && text.len() <= MAX_STREAM_DELTA_BYTES
                && text.chars().count() <= ROUNDTABLE_MAX_TEXT_CHARS
                && !text
                    .chars()
                    .any(|character| character.is_control() && character != '\n' && character != '\t')
        })
        && update.message_id.as_ref().is_none_or(|id| valid_id(id))
        && match update.state {
            RoundtableStreamState::Open => update.final_text.is_none() && update.message_id.is_none(),
            RoundtableStreamState::Complete => update.message_id.is_some() && update.final_text.is_some(),
            RoundtableStreamState::Aborted => update.message_id.is_none() && update.final_text.is_none(),
        }
}

fn read_stream_index(folder: &Path) -> Result<StreamIndex, String> {
    let path = folder.join("index.json");
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(StreamIndex::default()),
        Err(_) => return Err("The transient Listen In stream state could not be read.".to_owned()),
    };
    if metadata.len() > MAX_STREAM_INDEX_BYTES {
        return Err("The transient Listen In stream state exceeded its storage limit.".to_owned());
    }
    let bytes = fs::read(path).map_err(|_| "The transient Listen In stream state could not be read.".to_owned())?;
    let index: StreamIndex =
        serde_json::from_slice(&bytes).map_err(|_| "The transient Listen In stream state could not be decoded.".to_owned())?;
    if index.streams.len() > ROUNDTABLE_MAX_STREAMS
        || index.streams.iter().any(|stream| {
            !valid_id(&stream.turn_id)
                || stream.session_id.is_empty()
                || stream.model_label.chars().count() > MAX_IDENTITY_CHARS
                || stream.text.chars().count() > ROUNDTABLE_MAX_TEXT_CHARS
        })
    {
        return Err("The transient Listen In stream state is invalid.".to_owned());
    }
    Ok(index)
}

fn write_stream_index(folder: &Path, index: &StreamIndex) -> Result<(), String> {
    let bytes = serde_json::to_vec(index).map_err(|_| "The transient Listen In stream state could not be encoded.".to_owned())?;
    if bytes.len() as u64 > MAX_STREAM_INDEX_BYTES {
        return Err("The transient Listen In stream state exceeded its storage limit.".to_owned());
    }
    let temporary = folder.join(format!(".index-{}-{}.tmp", std::process::id(), index.cursor));
    let destination = folder.join("index.json");
    fs::write(&temporary, bytes).map_err(|_| "The transient Listen In stream state could not be stored.".to_owned())?;
    if destination.exists() {
        fs::remove_file(&destination).map_err(|_| {
            let _ = fs::remove_file(&temporary);
            "The previous transient Listen In stream state could not be replaced.".to_owned()
        })?;
    }
    fs::rename(&temporary, destination).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        "The transient Listen In stream state could not be published.".to_owned()
    })
}

fn prune_streams(index: &mut StreamIndex, now: u64) -> bool {
    let mut changed = false;
    for stream in &mut index.streams {
        if stream.state == RoundtableStreamState::Open && now.saturating_sub(stream.updated_at_ms) > ROUNDTABLE_STREAM_IDLE_MS {
            index.cursor = index.cursor.saturating_add(1);
            stream.cursor = index.cursor;
            stream.sequence = stream.sequence.saturating_add(1);
            stream.state = RoundtableStreamState::Aborted;
            stream.updated_at_ms = now;
            changed = true;
        }
    }
    let before = index.streams.len();
    index
        .streams
        .retain(|stream| now.saturating_sub(stream.updated_at_ms) <= ROUNDTABLE_STREAM_RETENTION_MS);
    changed || before != index.streams.len()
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

fn stream_folder(root: &Path, session_id: &str) -> PathBuf {
    root.join("sessions").join(session_id).join("streams")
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
    fn connected_clients_group_same_name_processes_and_remove_closed_leases() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms() + 60_000);
        let store = RoomStore::new(&root);

        store
            .heartbeat_presence(&session.id, "00000000000000000000000000000001", "Codex")
            .unwrap();
        store
            .heartbeat_presence(&session.id, "00000000000000000000000000000002", "Codex")
            .unwrap();
        store
            .heartbeat_presence(&session.id, "00000000000000000000000000000003", "Muse Code")
            .unwrap();

        let clients = store.connected_clients(&session.id).unwrap();
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].name, "Codex");
        assert_eq!(clients[0].connections, 2);
        assert!(clients[0].last_seen_at_ms <= now_ms());
        assert_eq!(clients[1].name, "Muse Code");
        assert_eq!(clients[1].connections, 1);
        assert!(
            store
                .has_connected_client(&session.id, "00000000000000000000000000000003", "Muse Code")
                .unwrap()
        );
        assert!(
            !store
                .has_connected_client(&session.id, "00000000000000000000000000000004", "Muse Code")
                .unwrap()
        );

        store.remove_presence(&session.id, "00000000000000000000000000000001");
        assert_eq!(store.connected_clients(&session.id).unwrap()[0].connections, 1);
        assert!(
            !store
                .has_connected_client(&session.id, "00000000000000000000000000000001", "Codex")
                .unwrap()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn connected_clients_ignore_crashed_process_leases_after_the_ttl() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let connection_id = "00000000000000000000000000000001";
        store.heartbeat_presence(&session.id, connection_id, "Claude Code").unwrap();

        let path = presence_path(&root, &session.id, connection_id);
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(SystemTime::now() - PRESENCE_TIMEOUT - Duration::from_secs(1)))
            .unwrap();

        assert!(store.connected_clients(&session.id).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn connected_client_leases_are_only_accepted_for_the_active_room() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms().saturating_sub(1));
        let store = RoomStore::new(&root);

        assert!(
            store
                .heartbeat_presence(&session.id, "00000000000000000000000000000001", "Codex")
                .is_err()
        );
        assert!(store.connected_clients(&session.id).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remote_presence_is_attributed_to_the_authenticated_fleet_node_and_expires() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let remote_clients = vec![McpClientSummary {
            name: "Muse Code".to_owned(),
            connections: 2,
        }];

        store.replace_remote_presence(&session.id, "rjs-air", &remote_clients).unwrap();
        let connected = store.connected_remote_clients(&session.id).unwrap();
        assert_eq!(connected.len(), 1);
        assert_eq!(connected[0].name, "Muse Code");
        assert_eq!(connected[0].connections, 2);
        assert_eq!(connected[0].source_node.as_deref(), Some("rjs-air"));

        let path = remote_presence_folder(&root, &session.id).join("rjs-air.json");
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(SystemTime::now() - REMOTE_PRESENCE_TIMEOUT - Duration::from_secs(1)))
            .unwrap();
        assert!(store.connected_remote_clients(&session.id).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remote_presence_prunes_stale_nodes_before_applying_the_fleet_limit() {
        let root = temp_root();
        let session = active_room(&root, 4, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        store
            .replace_remote_presence(
                &session.id,
                "rjs-air",
                &[McpClientSummary {
                    name: "Muse Code".to_owned(),
                    connections: 1,
                }],
            )
            .unwrap();
        let folder = remote_presence_folder(&root, &session.id);
        for index in 0..MAX_REMOTE_NODES + 1 {
            let node_name = format!("stale-{index}");
            let path = folder.join(format!("{node_name}.json"));
            fs::write(
                &path,
                serde_json::to_vec(&RemotePresenceSnapshot {
                    node_name,
                    clients: vec![McpClientSummary {
                        name: "Old MCP client".to_owned(),
                        connections: 1,
                    }],
                })
                .unwrap(),
            )
            .unwrap();
            OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(SystemTime::now() - REMOTE_PRESENCE_TIMEOUT - Duration::from_secs(1)))
                .unwrap();
        }

        let connected = store.connected_remote_clients(&session.id).unwrap();
        assert_eq!(connected.len(), 1);
        assert_eq!(connected[0].source_node.as_deref(), Some("rjs-air"));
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
    fn transient_model_streams_are_bounded_and_do_not_count_as_messages() {
        let root = temp_root();
        let session = active_room(&root, 1, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let turn_id = unique_id();
        let open = RoundtableStreamUpdate {
            session_id: session.id.clone(),
            turn_id: turn_id.clone(),
            source_node: None,
            model_label: "Qwen local".to_owned(),
            sequence: 0,
            delta: "The first part".to_owned(),
            replace_text: false,
            state: RoundtableStreamState::Open,
            final_text: None,
            message_id: None,
        };
        let first = store.append_stream_update(&open, Some("rjs-air"), false).unwrap().unwrap();
        assert_eq!(first.source_node.as_deref(), Some("rjs-air"));
        assert!(store.append_stream_update(&open, Some("rjs-air"), false).unwrap().is_none());
        assert!(store.append_stream_update(&open, Some("spoofed-node"), false).is_err());

        let second_update = RoundtableStreamUpdate {
            sequence: 1,
            delta: " arrives quickly.".to_owned(),
            ..open.clone()
        };
        let second = store.append_stream_update(&second_update, Some("rjs-air"), false).unwrap().unwrap();
        assert_eq!(second.text, "The first part arrives quickly.");
        assert!(store.read_after(&session.id, None, 1).unwrap().messages.is_empty());

        let message = store
            .post(
                &session.id,
                "OpenDive model",
                Some("rjs-air"),
                Some("Qwen local"),
                "The first part arrives quickly.",
            )
            .unwrap();
        let complete = RoundtableStreamUpdate {
            sequence: 2,
            delta: String::new(),
            state: RoundtableStreamState::Complete,
            final_text: Some(message.text.clone()),
            message_id: Some(message.id.clone()),
            ..open
        };
        let final_stream = store.append_stream_update(&complete, Some("rjs-air"), false).unwrap().unwrap();
        assert_eq!(final_stream.state, RoundtableStreamState::Complete);
        assert_eq!(final_stream.message_id.as_deref(), Some(message.id.as_str()));
        assert!(serde_json::to_value(&message).unwrap().get("stream_turn_id").is_none());
        assert_eq!(store.read_after(&session.id, None, 1).unwrap().messages.len(), 1);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn disconnected_peer_streams_close_without_a_durable_partial() {
        let root = temp_root();
        let session = active_room(&root, 2, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let update = RoundtableStreamUpdate {
            session_id: session.id.clone(),
            turn_id: unique_id(),
            source_node: None,
            model_label: "Remote Qwen".to_owned(),
            sequence: 0,
            delta: "Partial reply".to_owned(),
            replace_text: false,
            state: RoundtableStreamState::Open,
            final_text: None,
            message_id: None,
        };
        store.append_stream_update(&update, Some("teespc"), false).unwrap();

        assert_eq!(store.abort_streams_from_node(&session.id, "teespc").unwrap(), 1);
        let page = store.read_stream_after(&session.id, None).unwrap();
        assert_eq!(page.updates[0].state, RoundtableStreamState::Aborted);
        assert!(store.read_after(&session.id, None, 2).unwrap().messages.is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_delta_without_a_stream_base_waits_for_a_cumulative_resync() {
        let root = temp_root();
        let session = active_room(&root, 3, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let update = RoundtableStreamUpdate {
            session_id: session.id.clone(),
            turn_id: unique_id(),
            source_node: None,
            model_label: "Remote Qwen".to_owned(),
            sequence: 4,
            delta: "only a suffix".to_owned(),
            replace_text: false,
            state: RoundtableStreamState::Open,
            final_text: None,
            message_id: None,
        };
        assert!(store.append_stream_update(&update, Some("teespc"), false).unwrap().is_none());
        assert!(store.read_stream_after(&session.id, None).unwrap().updates.is_empty());

        let resync = RoundtableStreamUpdate {
            delta: "the full cumulative draft".to_owned(),
            replace_text: true,
            ..update
        };
        let snapshot = store.append_stream_update(&resync, Some("teespc"), false).unwrap().unwrap();
        assert_eq!(snapshot.text, "the full cumulative draft");

        let final_message = store
            .post(
                &session.id,
                "OpenDive model",
                Some("teespc"),
                Some("Remote Qwen"),
                "Recovered final answer.",
            )
            .unwrap();
        let complete = RoundtableStreamUpdate {
            session_id: session.id.clone(),
            turn_id: unique_id(),
            source_node: None,
            model_label: "Remote Qwen".to_owned(),
            sequence: 7,
            delta: String::new(),
            replace_text: true,
            state: RoundtableStreamState::Complete,
            final_text: Some(final_message.text.clone()),
            message_id: Some(final_message.id.clone()),
        };
        let recovered = store.append_stream_update(&complete, Some("teespc"), false).unwrap().unwrap();
        assert_eq!(recovered.state, RoundtableStreamState::Complete);
        assert_eq!(recovered.message_id.as_deref(), Some(final_message.id.as_str()));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reply_limits_are_scoped_to_the_authenticated_node_and_model_identity() {
        let root = temp_root();
        let session = active_room(&root, 12, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        let message = |id: u8| RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: format!("0000000000000000000000000000000{id:x}"),
            session_id: session.id.clone(),
            client: "OpenDive model".to_owned(),
            source_node: None,
            speaker: Some("openai/gpt-test".to_owned()),
            text: "A bounded public answer.".to_owned(),
            created_at_ms: now_ms(),
        };

        assert!(store.ingest_authenticated(&session.id, "rjs-air", &message(1)).unwrap());
        assert!(store.ingest_authenticated(&session.id, "rjs-air", &message(2)).unwrap());
        assert!(store.ingest_authenticated(&session.id, "rjs-tower", &message(3)).unwrap());
        assert!(store.ingest_authenticated(&session.id, "rjs-air", &message(4)).is_err());

        let messages = store.read_after(&session.id, None, 12).unwrap().messages;
        assert_eq!(messages[0].source_node.as_deref(), Some("rjs-air"));
        assert_eq!(messages[2].source_node.as_deref(), Some("rjs-tower"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sync_pages_stay_under_the_transport_byte_limit_for_maximum_utf8_messages() {
        let root = temp_root();
        let session = active_room(&root, 12, now_ms() + 60_000);
        let store = RoomStore::new(&root);
        for index in 0..8 {
            let speaker = format!("Subagent {index}");
            store
                .post(
                    &session.id,
                    "Muse Code",
                    None,
                    Some(&speaker),
                    &"🙂".repeat(ROUNDTABLE_MAX_TEXT_CHARS),
                )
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
