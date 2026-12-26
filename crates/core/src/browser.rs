//! A small, typed contract for an optional local Chrome companion.
//!
//! The contract contains only browser state needed for bookmark and tab organization. It does not
//! depend on Chrome, the network, or a native messaging transport.

use std::collections::HashSet;
use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

pub const BROWSER_PROTOCOL_VERSION: u8 = 1;
pub const MAX_QUERY_LIMIT: u32 = 50;
pub const MAX_QUERY_OFFSET: u32 = 10_000;
pub const MAX_GROUP_TABS: usize = 50;
pub const MAX_BROWSER_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_BROWSER_RESULT_BYTES: usize = MAX_BROWSER_FRAME_BYTES;
pub const MAX_BROWSER_COMMAND_BYTES: usize = 64 * 1024;
const MAX_REQUEST_ID_LENGTH: usize = 128;
const MAX_QUERY_LENGTH: usize = 256;
const MAX_FIELD_LENGTH: usize = 8_192;
const MAX_GROUP_TITLE_LENGTH: usize = 80;

/// A request sent to the local browser companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserRequest {
    pub version: u8,
    pub request_id: String,
    pub command: BrowserCommand,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserRequestWire {
    version: u8,
    request_id: String,
    command: BrowserCommand,
}

impl<'de> Deserialize<'de> for BrowserRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = BrowserRequestWire::deserialize(deserializer)?;
        let request = Self {
            version: wire.version,
            request_id: wire.request_id,
            command: wire.command,
        };
        request.validate().map_err(D::Error::custom)?;
        Ok(request)
    }
}

impl BrowserRequest {
    pub fn validate(&self) -> Result<(), BrowserError> {
        validate_envelope(self.version, &self.request_id)?;
        self.command.validate()?;
        if serde_json::to_vec(self).map_or(true, |encoded| encoded.len() > MAX_BROWSER_FRAME_BYTES) {
            return Err(BrowserError::new(
                "frame_too_large",
                "The Chrome companion request exceeds 65536 bytes.",
            ));
        }
        Ok(())
    }
}

/// The allowed browser operations. Unknown operations and fields fail serde deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserCommand {
    Inspect {
        query: BrowserQuery,
    },
    MoveBookmark {
        bookmark: BookmarkExpectation,
        destination: FolderExpectation,
    },
    MoveBookmarks {
        bookmarks: Vec<BookmarkExpectation>,
        destination: FolderExpectation,
    },
    CreateFolder {
        parent: FolderExpectation,
        title: String,
    },
    RenameFolder {
        folder: FolderExpectation,
        title: String,
    },
    SetPinned {
        tab: TabExpectation,
        pinned: bool,
    },
    SetPinnedBatch {
        tabs: Vec<TabExpectation>,
        pinned: bool,
    },
    SetGroup {
        tabs: Vec<TabExpectation>,
        target: GroupTarget,
    },
}

impl BrowserCommand {
    pub fn validate(&self) -> Result<(), BrowserError> {
        match self {
            Self::Inspect { query } => query.validate(),
            Self::MoveBookmark { bookmark, destination } => {
                bookmark.validate()?;
                destination.validate()
            }
            Self::MoveBookmarks { bookmarks, destination } => {
                if bookmarks.is_empty() || bookmarks.len() > MAX_GROUP_TABS {
                    return Err(BrowserError::new(
                        "invalid_bookmarks",
                        format!("A batch move needs 1 to {MAX_GROUP_TABS} bookmark expectations."),
                    ));
                }
                ensure_unique_ids(bookmarks.iter().map(|bookmark| bookmark.id.as_str()), "bookmark")?;
                for bookmark in bookmarks {
                    bookmark.validate()?;
                }
                destination.validate()
            }
            Self::CreateFolder { parent, title } => {
                parent.validate()?;
                validate_text(title, MAX_FIELD_LENGTH, "folder title", true)
            }
            Self::RenameFolder { folder, title } => {
                folder.validate()?;
                validate_text(title, MAX_FIELD_LENGTH, "folder title", true)
            }
            Self::SetPinned { tab, pinned } => {
                tab.validate()?;
                validate_pin_target(tab, *pinned)
            }
            Self::SetPinnedBatch { tabs, pinned } => {
                if tabs.is_empty() || tabs.len() > MAX_GROUP_TABS {
                    return Err(BrowserError::new(
                        "invalid_tabs",
                        format!("A batch pin operation needs 1 to {MAX_GROUP_TABS} tab expectations."),
                    ));
                }
                ensure_unique_ids(tabs.iter().map(|tab| tab.id.as_str()), "tab")?;
                for tab in tabs {
                    tab.validate()?;
                    validate_pin_target(tab, *pinned)?;
                }
                Ok(())
            }
            Self::SetGroup { tabs, target } => {
                if tabs.is_empty() || tabs.len() > MAX_GROUP_TABS {
                    return Err(BrowserError::new(
                        "invalid_tabs",
                        format!("A group operation needs 1 to {MAX_GROUP_TABS} tab expectations."),
                    ));
                }
                let mut ids = HashSet::with_capacity(tabs.len());
                for tab in tabs {
                    tab.validate()?;
                    if !ids.insert(tab.id.as_str()) {
                        return Err(BrowserError::new("duplicate_tab", "Tab IDs in a group operation must be unique."));
                    }
                }
                target.validate()?;
                let expected_window = match target {
                    GroupTarget::Existing { window_id, .. } => *window_id,
                    GroupTarget::Create { .. } | GroupTarget::Ungroup => tabs[0].window_id,
                };
                if tabs.iter().any(|tab| tab.window_id != expected_window) {
                    return Err(BrowserError::new(
                        "incompatible_windows",
                        "A group operation can only include tabs from its target window.",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Synchronous boundary implemented by the native Chrome companion adapter.
///
/// Authentication, process discovery, and the native messaging handshake belong in the adapter.
pub trait BrowserTransport: Send {
    fn send(&mut self, request: BrowserRequest) -> Result<BrowserReply, String>;
}

/// Selects browser records for an inspection. Match values are exact title or URL strings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bookmarks: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tabs: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

impl BrowserQuery {
    fn validate(&self) -> Result<(), BrowserError> {
        if self.bookmarks.is_none()
            && self.folders.is_none()
            && self.tabs.as_deref().is_none_or(|value| value.trim().is_empty())
            && self.groups.as_deref().is_none_or(|value| value.trim().is_empty())
        {
            return Err(BrowserError::new(
                "missing_selector",
                "An inspection query needs at least one selector field; bookmarks and folders may be empty to request all entries.",
            ));
        }
        for (name, value, allow_empty) in [
            ("bookmarks", &self.bookmarks, true),
            ("folders", &self.folders, true),
            ("tabs", &self.tabs, false),
            ("groups", &self.groups, false),
        ] {
            if let Some(value) = value {
                validate_text(value, MAX_QUERY_LENGTH, name, !allow_empty)?;
                if allow_empty && !value.is_empty() && value.trim().is_empty() {
                    return Err(BrowserError::new(
                        "invalid_field",
                        format!("The {name} selector must be empty or contain non-whitespace text."),
                    ));
                }
            }
        }
        if self.window_id.is_some_and(|window_id| window_id < 0) {
            return Err(BrowserError::new("invalid_window_id", "Inspection window_id must not be negative."));
        }
        if let Some(limit) = self.limit
            && !(1..=MAX_QUERY_LIMIT).contains(&limit)
        {
            return Err(BrowserError::new(
                "invalid_limit",
                format!("Inspection limit must be from 1 to {MAX_QUERY_LIMIT}."),
            ));
        }
        if self.offset.is_some_and(|offset| offset > MAX_QUERY_OFFSET) {
            return Err(BrowserError::new(
                "invalid_offset",
                format!("Inspection offset must not exceed {MAX_QUERY_OFFSET}."),
            ));
        }
        Ok(())
    }
}

/// Exact bookmark state required immediately before moving a bookmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkExpectation {
    pub id: String,
    pub title: String,
    pub url: String,
    pub parent_id: String,
}

/// A bookmark returned by inspection, including its visible folder path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkRecord {
    pub id: String,
    pub title: String,
    pub url: String,
    pub parent_id: String,
    pub path: String,
}

impl BookmarkRecord {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.id, MAX_FIELD_LENGTH, "bookmark id", true)?;
        validate_text(&self.title, MAX_FIELD_LENGTH, "bookmark title", false)?;
        validate_text(&self.url, MAX_FIELD_LENGTH, "bookmark URL", true)?;
        validate_text(&self.parent_id, MAX_FIELD_LENGTH, "bookmark parent id", true)?;
        // A bookmark path is the slash-separated path of its containing folder; it excludes the bookmark title.
        validate_text(&self.path, MAX_FIELD_LENGTH, "bookmark path", true)
    }
}

impl BookmarkExpectation {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.id, MAX_FIELD_LENGTH, "bookmark id", true)?;
        validate_text(&self.title, MAX_FIELD_LENGTH, "bookmark title", false)?;
        validate_text(&self.url, MAX_FIELD_LENGTH, "bookmark URL", true)?;
        validate_text(&self.parent_id, MAX_FIELD_LENGTH, "bookmark parent id", true)
    }
}

/// Exact folder state used as a move destination or returned in an inspection. `path` is a
/// slash-separated full title path from the bookmark root and includes this folder's title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderExpectation {
    pub id: String,
    pub title: String,
    pub parent_id: Option<String>,
    pub path: String,
}

impl FolderExpectation {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.id, MAX_FIELD_LENGTH, "folder id", true)?;
        validate_text(&self.title, MAX_FIELD_LENGTH, "folder title", false)?;
        validate_text(&self.path, MAX_FIELD_LENGTH, "folder path", true)?;
        if let Some(parent_id) = &self.parent_id {
            validate_text(parent_id, MAX_FIELD_LENGTH, "folder parent id", true)?;
        }
        Ok(())
    }
}

/// A folder returned by inspection or after a create/rename readback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderRecord {
    pub id: String,
    pub title: String,
    pub parent_id: Option<String>,
    pub path: String,
}

impl FolderRecord {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.id, MAX_FIELD_LENGTH, "folder id", true)?;
        validate_text(&self.title, MAX_FIELD_LENGTH, "folder title", false)?;
        validate_text(&self.path, MAX_FIELD_LENGTH, "folder path", true)?;
        if let Some(parent_id) = &self.parent_id {
            validate_text(parent_id, MAX_FIELD_LENGTH, "folder parent id", true)?;
        }
        Ok(())
    }
}

/// Exact tab state used as a pin/group precondition or returned in an inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabExpectation {
    pub id: String,
    pub title: String,
    pub url: String,
    pub window_id: i64,
    pub pinned: bool,
    /// Chrome uses `-1` for a tab outside a group.
    pub group_id: i64,
}

impl TabExpectation {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.id, MAX_FIELD_LENGTH, "tab id", true)?;
        validate_text(&self.title, MAX_FIELD_LENGTH, "tab title", false)?;
        validate_text(&self.url, MAX_FIELD_LENGTH, "tab URL", true)
    }
}

/// A tab group returned by a mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupExpectation {
    pub id: i64,
    pub title: String,
    pub window_id: i64,
    pub color: String,
}

impl GroupExpectation {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.title, MAX_GROUP_TITLE_LENGTH, "group title", false)?;
        validate_group_color(&self.color)
    }
}

/// A group returned by inspection, including its member tabs and collapsed state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupRecord {
    pub id: i64,
    pub title: String,
    pub window_id: i64,
    pub color: String,
    pub collapsed: bool,
    pub members: Vec<TabExpectation>,
}

impl GroupRecord {
    fn validate(&self) -> Result<(), BrowserError> {
        validate_text(&self.title, MAX_GROUP_TITLE_LENGTH, "group title", false)?;
        validate_group_color(&self.color)?;
        if self.members.len() > MAX_GROUP_TABS {
            return Err(BrowserError::new("invalid_reply", "A Chrome group has too many returned members."));
        }
        ensure_unique_ids(self.members.iter().map(|member| member.id.as_str()), "group member")?;
        for member in &self.members {
            member.validate()?;
            if member.window_id != self.window_id || member.group_id != self.id {
                return Err(BrowserError::new(
                    "invalid_reply",
                    "Group members must match their containing group's window and ID.",
                ));
            }
        }
        Ok(())
    }
}

/// The target of a tab-group operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupTarget {
    Existing {
        id: i64,
        title: String,
        window_id: i64,
        color: String,
    },
    Create {
        title: String,
        color: String,
    },
    Ungroup,
}

impl GroupTarget {
    fn validate(&self) -> Result<(), BrowserError> {
        match self {
            Self::Existing { title, color, .. } => {
                validate_text(title, MAX_GROUP_TITLE_LENGTH, "group title", false)?;
                validate_group_color(color)
            }
            Self::Create { title, color } => {
                validate_text(title, MAX_GROUP_TITLE_LENGTH, "group title", true)?;
                validate_group_color(color)
            }
            Self::Ungroup => Ok(()),
        }
    }
}

/// A complete inspection result scoped to one Chrome window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserSnapshot {
    #[serde(default)]
    pub window_id: Option<i64>,
    pub tabs: Vec<TabExpectation>,
    pub groups: Vec<GroupRecord>,
    pub bookmarks: Vec<BookmarkRecord>,
    pub folders: Vec<FolderRecord>,
    pub truncated: bool,
}

/// The entity returned after a mutation, read back from Chrome after the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserEntity {
    Bookmark { bookmark: BookmarkExpectation },
    Bookmarks { bookmarks: Vec<BookmarkExpectation> },
    Folder { folder: FolderRecord },
    Tab { tab: TabExpectation },
    Group { group: GroupExpectation },
    Tabs { tabs: Vec<TabExpectation> },
}

/// Successful data from the companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserData {
    Inspection { snapshot: BrowserSnapshot },
    Mutation { entity: BrowserEntity },
}

impl BrowserData {
    fn validate(&self) -> Result<(), BrowserError> {
        match self {
            Self::Inspection { snapshot } => {
                let total_records = snapshot.tabs.len()
                    + snapshot.groups.len()
                    + snapshot.bookmarks.len()
                    + snapshot.folders.len()
                    + snapshot.groups.iter().map(|group| group.members.len()).sum::<usize>();
                if total_records > MAX_QUERY_LIMIT as usize {
                    return Err(BrowserError::new(
                        "invalid_reply",
                        "Inspection reply exceeds the 50-record aggregate limit.",
                    ));
                }
                ensure_unique_ids(snapshot.tabs.iter().map(|tab| tab.id.as_str()), "tab")?;
                ensure_unique_ids(snapshot.bookmarks.iter().map(|bookmark| bookmark.id.as_str()), "bookmark")?;
                ensure_unique_ids(snapshot.folders.iter().map(|folder| folder.id.as_str()), "folder")?;
                let mut group_ids = HashSet::with_capacity(snapshot.groups.len());
                for tab in &snapshot.tabs {
                    tab.validate()?;
                }
                for group in &snapshot.groups {
                    if !group_ids.insert(group.id) {
                        return Err(BrowserError::new("duplicate_group", "Group IDs in an inspection must be unique."));
                    }
                    group.validate()?;
                }
                for bookmark in &snapshot.bookmarks {
                    bookmark.validate()?;
                }
                for folder in &snapshot.folders {
                    folder.validate()?;
                }
                Ok(())
            }
            Self::Mutation { entity } => match entity {
                BrowserEntity::Bookmark { bookmark } => bookmark.validate(),
                BrowserEntity::Bookmarks { bookmarks } => {
                    if bookmarks.is_empty() || bookmarks.len() > MAX_GROUP_TABS {
                        return Err(BrowserError::new(
                            "invalid_reply",
                            "Batch bookmark move returned an invalid record count.",
                        ));
                    }
                    ensure_unique_ids(bookmarks.iter().map(|bookmark| bookmark.id.as_str()), "bookmark")?;
                    for bookmark in bookmarks {
                        bookmark.validate()?;
                    }
                    Ok(())
                }
                BrowserEntity::Folder { folder } => folder.validate(),
                BrowserEntity::Tab { tab } => tab.validate(),
                BrowserEntity::Group { group } => group.validate(),
                BrowserEntity::Tabs { tabs } => {
                    if tabs.len() > MAX_GROUP_TABS {
                        return Err(BrowserError::new("invalid_reply", "Batch tab mutation returned too many tabs."));
                    }
                    for tab in tabs {
                        tab.validate()?;
                    }
                    ensure_unique_ids(tabs.iter().map(|tab| tab.id.as_str()), "tab")
                }
            },
        }
    }
}

/// A reply from the local browser companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserReply {
    pub version: u8,
    pub request_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<BrowserData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BrowserError>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserReplyWire {
    version: u8,
    request_id: String,
    ok: bool,
    #[serde(default)]
    data: Option<BrowserData>,
    #[serde(default)]
    error: Option<BrowserError>,
}

impl<'de> Deserialize<'de> for BrowserReply {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = BrowserReplyWire::deserialize(deserializer)?;
        let reply = Self {
            version: wire.version,
            request_id: wire.request_id,
            ok: wire.ok,
            data: wire.data,
            error: wire.error,
        };
        reply.validate().map_err(D::Error::custom)?;
        Ok(reply)
    }
}

impl BrowserReply {
    pub fn validate(&self) -> Result<(), BrowserError> {
        validate_envelope(self.version, &self.request_id)?;
        if serde_json::to_vec(self).map_or(true, |encoded| encoded.len() > MAX_BROWSER_FRAME_BYTES) {
            return Err(BrowserError::new(
                "frame_too_large",
                "The Chrome companion reply exceeds 65536 bytes.",
            ));
        }
        if matches!(&self.data, Some(BrowserData::Inspection { snapshot }) if snapshot.window_id.is_some_and(|window_id| window_id < 0)) {
            return Err(BrowserError::new("invalid_reply", "Inspection window_id must not be negative."));
        }
        match (self.ok, &self.data, &self.error) {
            (true, Some(data), None) => data.validate(),
            (false, None, Some(error)) => {
                validate_text(&error.code, 128, "error code", true)?;
                validate_text(&error.message, MAX_FIELD_LENGTH, "error message", true)
            }
            _ => Err(BrowserError::new(
                "invalid_reply",
                "A successful reply needs data only; a failed reply needs an error only.",
            )),
        }
    }
}

/// A protocol error. Codes are stable for the adapter; messages are for logs or the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(deny_unknown_fields)]
#[error("{code}: {message}")]
pub struct BrowserError {
    pub code: String,
    pub message: String,
}

impl BrowserError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

fn validate_envelope(version: u8, request_id: &str) -> Result<(), BrowserError> {
    if version != BROWSER_PROTOCOL_VERSION {
        return Err(BrowserError::new(
            "unsupported_version",
            format!("Expected browser protocol version {BROWSER_PROTOCOL_VERSION}, got {version}."),
        ));
    }
    validate_text(request_id, MAX_REQUEST_ID_LENGTH, "request id", true)
}

fn validate_group_color(color: &str) -> Result<(), BrowserError> {
    if !matches!(
        color,
        "grey" | "blue" | "red" | "yellow" | "green" | "pink" | "purple" | "cyan" | "orange"
    ) {
        return Err(BrowserError::new(
            "invalid_group_color",
            "The group color is not supported by Chrome.",
        ));
    }
    Ok(())
}

fn validate_pin_target(tab: &TabExpectation, pinned: bool) -> Result<(), BrowserError> {
    if pinned && tab.group_id != -1 {
        return Err(BrowserError::new(
            "grouped_tab_pin_conflict",
            "Pinning a live grouped tab would remove it from its group; inspect and ask before changing the requested state.",
        ));
    }
    if !pinned && (!tab.pinned || tab.group_id != -1) {
        return Err(BrowserError::new(
            "unpin_target_conflict",
            "Unpinning requires an exact currently pinned, ungrouped live tab. Saved tab-group chips use a separate visual flow.",
        ));
    }
    Ok(())
}

fn ensure_unique_ids<'a>(ids: impl IntoIterator<Item = &'a str>, kind: &str) -> Result<(), BrowserError> {
    let mut unique = HashSet::new();
    for id in ids {
        if !unique.insert(id) {
            return Err(BrowserError::new(
                format!("duplicate_{kind}"),
                format!("{kind} IDs in a response must be unique."),
            ));
        }
    }
    Ok(())
}

fn validate_text(value: &str, maximum: usize, name: &str, required: bool) -> Result<(), BrowserError> {
    let length = value.chars().count();
    if (required && value.trim().is_empty()) || length > maximum || value.chars().any(char::is_control) {
        return Err(BrowserError::new(
            "invalid_field",
            format!("The {name} is empty, too long, or contains control characters."),
        ));
    }
    Ok(())
}

impl fmt::Display for BrowserCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = serde_json::to_string(self).map_err(|_| fmt::Error)?;
        f.write_str(&json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(command: BrowserCommand) -> BrowserRequest {
        BrowserRequest {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            command,
        }
    }

    fn inspection(snapshot: BrowserSnapshot) -> BrowserReply {
        BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: true,
            data: Some(BrowserData::Inspection { snapshot }),
            error: None,
        }
    }

    #[test]
    fn request_and_reply_round_trip_on_the_wire() {
        let expected_bookmark = BookmarkExpectation {
            id: "4".into(),
            title: "Guide".into(),
            url: "https://example.test/guide".into(),
            parent_id: "1".into(),
        };
        let encoded_expectation = serde_json::to_string(&expected_bookmark).unwrap();
        assert!(!encoded_expectation.contains("path"));

        let request = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                tabs: Some("docs".into()),
                limit: Some(20),
                ..BrowserQuery::default()
            },
        });
        let encoded_request = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<BrowserRequest>(&encoded_request).unwrap(), request);

        let reply = BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: true,
            data: Some(BrowserData::Inspection {
                snapshot: BrowserSnapshot {
                    window_id: Some(7),
                    tabs: vec![TabExpectation {
                        id: "3".into(),
                        title: "Docs".into(),
                        url: "https://example.test/docs".into(),
                        window_id: 7,
                        pinned: false,
                        group_id: -1,
                    }],
                    groups: vec![GroupRecord {
                        id: 2,
                        title: "Work".into(),
                        window_id: 7,
                        color: "blue".into(),
                        collapsed: false,
                        members: vec![TabExpectation {
                            id: "3".into(),
                            title: "Docs".into(),
                            url: "https://example.test/docs".into(),
                            window_id: 7,
                            pinned: false,
                            group_id: 2,
                        }],
                    }],
                    bookmarks: vec![BookmarkRecord {
                        id: "4".into(),
                        title: "Guide".into(),
                        url: "https://example.test/guide".into(),
                        parent_id: "1".into(),
                        path: "Bookmarks bar/Work".into(),
                    }],
                    folders: vec![FolderRecord {
                        id: "5".into(),
                        title: "Work".into(),
                        parent_id: Some("1".into()),
                        path: "Bookmarks bar/Work".into(),
                    }],
                    truncated: false,
                },
            }),
            error: None,
        };
        let encoded_reply = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<BrowserReply>(&encoded_reply).unwrap(), reply);

        let no_window_filter = BrowserSnapshot {
            window_id: None,
            tabs: vec![],
            groups: vec![],
            bookmarks: vec![],
            folders: vec![],
            truncated: false,
        };
        let encoded_snapshot = serde_json::to_string(&no_window_filter).unwrap();
        assert!(encoded_snapshot.contains("\"window_id\":null"));
        assert_eq!(
            serde_json::from_str::<BrowserSnapshot>(&encoded_snapshot).unwrap(),
            no_window_filter
        );

        let ungrouped = BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: true,
            data: Some(BrowserData::Mutation {
                entity: BrowserEntity::Tabs { tabs: vec![] },
            }),
            error: None,
        };
        assert_eq!(
            serde_json::from_str::<BrowserReply>(&serde_json::to_string(&ungrouped).unwrap()).unwrap(),
            ungrouped
        );

        let failure = BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: false,
            data: None,
            error: Some(BrowserError::new("stale_tab", "The tab changed since inspection.")),
        };
        assert_eq!(
            serde_json::from_str::<BrowserReply>(&serde_json::to_string(&failure).unwrap()).unwrap(),
            failure
        );
    }

    #[test]
    fn invalid_envelopes_and_operations_are_rejected() {
        let valid = r#"{"version":1,"request_id":"r","command":{"op":"inspect","query":{"tabs":"docs"}}}"#;
        let invalid_version = valid.replace("\"version\":1", "\"version\":2");
        assert!(serde_json::from_str::<BrowserRequest>(&invalid_version).is_err());
        let empty_request_id = valid.replace("\"request_id\":\"r\"", "\"request_id\":\" \"");
        assert!(serde_json::from_str::<BrowserRequest>(&empty_request_id).is_err());
        let invalid_operation = valid.replace("inspect", "delete_everything");
        assert!(serde_json::from_str::<BrowserRequest>(&invalid_operation).is_err());
    }

    #[test]
    fn reply_requires_exactly_data_or_error_consistent_with_ok() {
        let invalid = r#"{"version":1,"request_id":"r","ok":true,"error":{"code":"oops","message":"bad"}}"#;
        assert!(serde_json::from_str::<BrowserReply>(invalid).is_err());
    }

    #[test]
    fn inspection_queries_require_a_selector_and_enforce_extension_limits() {
        let no_selector = request(BrowserCommand::Inspect {
            query: BrowserQuery::default(),
        });
        let no_selector_error = no_selector.validate().unwrap_err();
        assert_eq!(no_selector_error.code, "missing_selector");
        assert!(no_selector_error.message.contains("bookmarks and folders may be empty"));

        let all_bookmarks = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                bookmarks: Some(String::new()),
                limit: Some(50),
                ..BrowserQuery::default()
            },
        });
        assert!(all_bookmarks.validate().is_ok());

        let all_folders = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                folders: Some(String::new()),
                limit: Some(50),
                ..BrowserQuery::default()
            },
        });
        assert!(all_folders.validate().is_ok());

        let blank_folder_search = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                folders: Some("   ".into()),
                ..BrowserQuery::default()
            },
        });
        assert_eq!(blank_folder_search.validate().unwrap_err().code, "invalid_field");

        let negative_window = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                tabs: Some("docs".into()),
                window_id: Some(-1),
                ..BrowserQuery::default()
            },
        });
        assert_eq!(negative_window.validate().unwrap_err().code, "invalid_window_id");

        let too_many = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                tabs: Some("docs".into()),
                limit: Some(51),
                ..BrowserQuery::default()
            },
        });
        assert_eq!(too_many.validate().unwrap_err().code, "invalid_limit");

        let too_far = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                bookmarks: Some("guide".into()),
                offset: Some(10_001),
                ..BrowserQuery::default()
            },
        });
        assert_eq!(too_far.validate().unwrap_err().code, "invalid_offset");

        let too_long = request(BrowserCommand::Inspect {
            query: BrowserQuery {
                groups: Some("x".repeat(257)),
                ..BrowserQuery::default()
            },
        });
        assert_eq!(too_long.validate().unwrap_err().code, "invalid_field");
    }

    #[test]
    fn folder_create_and_rename_use_exact_expectations_and_return_readback_records() {
        let current = FolderExpectation {
            id: "1".into(),
            title: "Bookmarks bar".into(),
            parent_id: None,
            path: "Bookmarks bar".into(),
        };
        let create = request(BrowserCommand::CreateFolder {
            parent: current.clone(),
            title: "Work".into(),
        });
        assert!(create.validate().is_ok());
        assert!(
            request(BrowserCommand::CreateFolder {
                parent: current.clone(),
                title: "  ".into(),
            })
            .validate()
            .is_err()
        );
        assert!(
            request(BrowserCommand::RenameFolder {
                folder: current,
                title: "Projects".into(),
            })
            .validate()
            .is_ok()
        );

        let reply = BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: true,
            data: Some(BrowserData::Mutation {
                entity: BrowserEntity::Folder {
                    folder: FolderRecord {
                        id: "9".into(),
                        title: "Work".into(),
                        parent_id: Some("1".into()),
                        path: "Bookmarks bar/Work".into(),
                    },
                },
            }),
            error: None,
        };
        let encoded = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<BrowserReply>(&encoded).unwrap(), reply);
    }

    #[test]
    fn batch_bookmark_moves_require_one_to_fifty_distinct_exact_expectations() {
        let destination = FolderExpectation {
            id: "1".into(),
            title: "Work".into(),
            parent_id: None,
            path: "Work".into(),
        };
        let bookmark = |id: &str| BookmarkExpectation {
            id: id.into(),
            title: "Guide".into(),
            url: "https://example.test/guide".into(),
            parent_id: "2".into(),
        };
        let valid = request(BrowserCommand::MoveBookmarks {
            bookmarks: vec![bookmark("3"), bookmark("4")],
            destination: destination.clone(),
        });
        assert!(valid.validate().is_ok());

        let empty = request(BrowserCommand::MoveBookmarks {
            bookmarks: vec![],
            destination: destination.clone(),
        });
        assert_eq!(empty.validate().unwrap_err().code, "invalid_bookmarks");
        let duplicate = request(BrowserCommand::MoveBookmarks {
            bookmarks: vec![bookmark("3"), bookmark("3")],
            destination: destination.clone(),
        });
        assert_eq!(duplicate.validate().unwrap_err().code, "duplicate_bookmark");
        let too_many = request(BrowserCommand::MoveBookmarks {
            bookmarks: (0..=MAX_GROUP_TABS).map(|id| bookmark(&id.to_string())).collect(),
            destination,
        });
        assert_eq!(too_many.validate().unwrap_err().code, "invalid_bookmarks");

        let reply = BrowserReply {
            version: BROWSER_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            ok: true,
            data: Some(BrowserData::Mutation {
                entity: BrowserEntity::Bookmarks {
                    bookmarks: vec![bookmark("3"), bookmark("4")],
                },
            }),
            error: None,
        };
        assert_eq!(
            serde_json::from_str::<BrowserReply>(&serde_json::to_string(&reply).unwrap()).unwrap(),
            reply
        );
    }

    #[test]
    fn batch_pin_operations_require_one_to_fifty_distinct_exact_tabs() {
        let tab = |id: &str| TabExpectation {
            id: id.into(),
            title: "Docs".into(),
            url: "https://example.test/docs".into(),
            window_id: 1,
            pinned: true,
            group_id: -1,
        };
        let grouped_tab = |id: &str| TabExpectation { group_id: 2, ..tab(id) };
        let unpinned_tab = |id: &str| TabExpectation { pinned: false, ..tab(id) };
        let valid = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![tab("3"), tab("4")],
            pinned: false,
        });
        assert!(valid.validate().is_ok());
        let valid_single_unpin = request(BrowserCommand::SetPinned {
            tab: tab("3"),
            pinned: false,
        });
        assert!(valid_single_unpin.validate().is_ok());
        let grouped_single_pin = request(BrowserCommand::SetPinned {
            tab: grouped_tab("3"),
            pinned: true,
        });
        assert_eq!(grouped_single_pin.validate().unwrap_err().code, "grouped_tab_pin_conflict");
        let grouped_batch_pin = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![grouped_tab("3"), tab("4")],
            pinned: true,
        });
        assert_eq!(grouped_batch_pin.validate().unwrap_err().code, "grouped_tab_pin_conflict");
        let already_unpinned = request(BrowserCommand::SetPinned {
            tab: unpinned_tab("3"),
            pinned: false,
        });
        assert_eq!(already_unpinned.validate().unwrap_err().code, "unpin_target_conflict");
        let grouped_unpin = request(BrowserCommand::SetPinned {
            tab: grouped_tab("3"),
            pinned: false,
        });
        assert_eq!(grouped_unpin.validate().unwrap_err().code, "unpin_target_conflict");
        let already_unpinned_batch = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![tab("3"), unpinned_tab("4")],
            pinned: false,
        });
        assert_eq!(already_unpinned_batch.validate().unwrap_err().code, "unpin_target_conflict");
        let grouped_unpin_batch = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![tab("3"), grouped_tab("4")],
            pinned: false,
        });
        assert_eq!(grouped_unpin_batch.validate().unwrap_err().code, "unpin_target_conflict");
        let empty = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![],
            pinned: true,
        });
        assert_eq!(empty.validate().unwrap_err().code, "invalid_tabs");
        let duplicate = request(BrowserCommand::SetPinnedBatch {
            tabs: vec![tab("3"), tab("3")],
            pinned: false,
        });
        assert_eq!(duplicate.validate().unwrap_err().code, "duplicate_tab");
        let too_many = request(BrowserCommand::SetPinnedBatch {
            tabs: (0..=MAX_GROUP_TABS).map(|id| tab(&id.to_string())).collect(),
            pinned: false,
        });
        assert_eq!(too_many.validate().unwrap_err().code, "invalid_tabs");
    }

    #[test]
    fn group_operations_reject_tabs_from_incompatible_windows_before_transport() {
        let tabs = vec![
            TabExpectation {
                id: "3".into(),
                title: "Docs".into(),
                url: "https://example.test/docs".into(),
                window_id: 1,
                pinned: false,
                group_id: -1,
            },
            TabExpectation {
                id: "4".into(),
                title: "Guide".into(),
                url: "https://example.test/guide".into(),
                window_id: 2,
                pinned: false,
                group_id: -1,
            },
        ];
        let create = request(BrowserCommand::SetGroup {
            tabs: tabs.clone(),
            target: GroupTarget::Create {
                title: "Work".into(),
                color: "blue".into(),
            },
        });
        assert_eq!(create.validate().unwrap_err().code, "incompatible_windows");
        let ungroup = request(BrowserCommand::SetGroup {
            tabs: tabs.clone(),
            target: GroupTarget::Ungroup,
        });
        assert_eq!(ungroup.validate().unwrap_err().code, "incompatible_windows");
        let existing = request(BrowserCommand::SetGroup {
            tabs,
            target: GroupTarget::Existing {
                id: 7,
                title: "Work".into(),
                window_id: 1,
                color: "blue".into(),
            },
        });
        assert_eq!(existing.validate().unwrap_err().code, "incompatible_windows");
    }

    #[test]
    fn inspection_replies_enforce_aggregate_limit_and_unique_entity_ids() {
        let over_limit = inspection(BrowserSnapshot {
            window_id: None,
            tabs: vec![],
            groups: vec![],
            bookmarks: vec![],
            folders: (0..=MAX_QUERY_LIMIT)
                .map(|id| FolderRecord {
                    id: id.to_string(),
                    title: "Folder".into(),
                    parent_id: None,
                    path: "Folder".into(),
                })
                .collect(),
            truncated: false,
        });
        assert_eq!(over_limit.validate().unwrap_err().code, "invalid_reply");

        let duplicate_tab = inspection(BrowserSnapshot {
            window_id: Some(1),
            tabs: vec![
                TabExpectation {
                    id: "4".into(),
                    title: "Docs".into(),
                    url: "https://example.test/docs".into(),
                    window_id: 1,
                    pinned: false,
                    group_id: -1,
                },
                TabExpectation {
                    id: "4".into(),
                    title: "Docs copy".into(),
                    url: "https://example.test/docs".into(),
                    window_id: 1,
                    pinned: false,
                    group_id: -1,
                },
            ],
            groups: vec![],
            bookmarks: vec![],
            folders: vec![],
            truncated: false,
        });
        assert_eq!(duplicate_tab.validate().unwrap_err().code, "duplicate_tab");
    }

    #[test]
    fn command_frame_and_group_title_limits_are_enforced() {
        let long = "x".repeat(7_500);
        let tabs = (0..3)
            .map(|index| TabExpectation {
                id: format!("{index}{long}"),
                title: long.clone(),
                url: format!("https://example.test/{long}"),
                window_id: 1,
                pinned: false,
                group_id: -1,
            })
            .collect();
        let large_request = request(BrowserCommand::SetGroup {
            tabs,
            target: GroupTarget::Ungroup,
        });
        assert_eq!(large_request.validate().unwrap_err().code, "frame_too_large");

        let too_long_title = request(BrowserCommand::SetGroup {
            tabs: vec![TabExpectation {
                id: "1".into(),
                title: "Docs".into(),
                url: "https://example.test".into(),
                window_id: 1,
                pinned: false,
                group_id: -1,
            }],
            target: GroupTarget::Create {
                title: "x".repeat(MAX_GROUP_TITLE_LENGTH + 1),
                color: "blue".into(),
            },
        });
        assert_eq!(too_long_title.validate().unwrap_err().code, "invalid_field");

        let existing = request(BrowserCommand::SetGroup {
            tabs: vec![TabExpectation {
                id: "3".into(),
                title: "Docs".into(),
                url: "https://example.test/docs".into(),
                window_id: 1,
                pinned: false,
                group_id: 2,
            }],
            target: GroupTarget::Existing {
                id: 2,
                title: "Work".into(),
                window_id: 1,
                color: "purple".into(),
            },
        });
        assert!(existing.validate().is_ok());
        let wrong_color = request(BrowserCommand::SetGroup {
            tabs: vec![TabExpectation {
                id: "3".into(),
                title: "Docs".into(),
                url: "https://example.test/docs".into(),
                window_id: 1,
                pinned: false,
                group_id: 2,
            }],
            target: GroupTarget::Existing {
                id: 2,
                title: "Work".into(),
                window_id: 1,
                color: "not-a-chrome-color".into(),
            },
        });
        assert_eq!(wrong_color.validate().unwrap_err().code, "invalid_group_color");
    }
}
