//! Bounded on-disk messages shared by the desktop and its local MCP server.

use serde::{Deserialize, Serialize};

pub const ROUNDTABLE_VERSION: u8 = 2;
pub const ROUNDTABLE_MAX_MESSAGES: u16 = 24;
pub const ROUNDTABLE_MAX_TEXT_CHARS: usize = 600;
pub const ROUNDTABLE_TTL_MS: u64 = 20 * 60 * 1000;
pub const ROUNDTABLE_DEFAULT_AGENT_TURNS: u8 = 2;
pub const ROUNDTABLE_MAX_AGENT_TURNS: u8 = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundtableSession {
    pub version: u8,
    pub id: String,
    pub topic: String,
    pub started_at_ms: u64,
    pub expires_at_ms: u64,
    pub max_messages: u16,
    /// Maximum public replies each MCP client may post in this user-started room.
    #[serde(default = "default_agent_turns")]
    pub max_agent_turns: u8,
}

const fn default_agent_turns() -> u8 {
    ROUNDTABLE_DEFAULT_AGENT_TURNS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundtableMessage {
    pub version: u8,
    pub id: String,
    pub session_id: String,
    /// Name reported by the MCP client during initialization.
    pub client: String,
    /// Canonical OpenDive fleet node name assigned by the authenticated transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_node: Option<String>,
    /// Optional caller-declared subagent or role label.
    pub speaker: Option<String>,
    pub text: String,
    pub created_at_ms: u64,
}

impl RoundtableMessage {
    /// The visible identity keeps the MCP client and optional role distinct.
    pub fn identity(&self) -> String {
        let client = match self.source_node.as_deref().filter(|node| !node.trim().is_empty()) {
            Some(node) => format!("{node} · {}", self.client),
            None => self.client.clone(),
        };
        match self.speaker.as_deref().filter(|speaker| !speaker.trim().is_empty()) {
            Some(speaker) => format!("{client} / {speaker}"),
            None => client,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_identity_keeps_authenticated_node_and_client_label_separate() {
        let message = RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: "0123456789abcdef".to_owned(),
            session_id: "fedcba9876543210".to_owned(),
            client: "Codex".to_owned(),
            source_node: Some("rjs-air".to_owned()),
            speaker: Some("Reviewer".to_owned()),
            text: "Keep the room bounded.".to_owned(),
            created_at_ms: 1,
        };

        assert_eq!(message.identity(), "rjs-air · Codex / Reviewer");
    }

    #[test]
    fn local_message_serialization_stays_compatible_with_older_roundtable_files() {
        let message = RoundtableMessage {
            version: ROUNDTABLE_VERSION,
            id: "0123456789abcdef".to_owned(),
            session_id: "fedcba9876543210".to_owned(),
            client: "Codex".to_owned(),
            source_node: None,
            speaker: None,
            text: "Keep the room bounded.".to_owned(),
            created_at_ms: 1,
        };
        let bytes = serde_json::to_vec(&message).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert!(value.get("source_node").is_none());
        assert_eq!(serde_json::from_value::<RoundtableMessage>(value).unwrap(), message);
    }
}
