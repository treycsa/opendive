//! Bounded on-disk messages shared by the desktop and its local MCP server.

use serde::{Deserialize, Serialize};

pub const ROUNDTABLE_VERSION: u8 = 1;
pub const ROUNDTABLE_MAX_MESSAGES: u16 = 24;
pub const ROUNDTABLE_MAX_TEXT_CHARS: usize = 600;
pub const ROUNDTABLE_TTL_MS: u64 = 20 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundtableSession {
    pub version: u8,
    pub id: String,
    pub topic: String,
    pub started_at_ms: u64,
    pub expires_at_ms: u64,
    pub max_messages: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundtableMessage {
    pub version: u8,
    pub id: String,
    pub session_id: String,
    /// Name reported by the MCP client during initialization.
    pub client: String,
    /// Optional caller-declared subagent or role label.
    pub speaker: Option<String>,
    pub text: String,
    pub created_at_ms: u64,
}

impl RoundtableMessage {
    /// The visible identity keeps the MCP client and optional role distinct.
    pub fn identity(&self) -> String {
        match self.speaker.as_deref().filter(|speaker| !speaker.trim().is_empty()) {
            Some(speaker) => format!("{} / {}", self.client, speaker),
            None => self.client.clone(),
        }
    }
}
