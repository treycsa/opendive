# OpenDive Chrome companion

This Manifest V3 extension is the client for OpenDive's loopback WebSocket endpoint at `ws://127.0.0.1:47621/`. It reads or changes browser state only after receiving a version 1 request from OpenDive. It never reads page DOM, navigates or closes tabs, deletes bookmarks, or sends a snapshot without an inspect request.

The extension ID is `fkglnkdakcapojlmlmckppkbgilbgjma`. The fixed manifest public key keeps unpacked installs stable. A Chrome Web Store release needs a retained signing key that matches this manifest key.

## Install for local development

1. Open `chrome://extensions` in a separate test profile.
2. Enable Developer mode and choose **Load unpacked**.
3. Select this directory.

The extension connects on service-worker start, install, and browser startup. It reconnects after a disconnect with a capped backoff and sends a state-free `keepalive` text frame every 20 seconds while connected so Chrome keeps the MV3 worker active. The OpenDive server must ignore `keepalive` frames and send only request frames. The loopback host permission is limited to `127.0.0.1`; CSP further restricts WebSocket connections to port 47621.

Before browser commands are accepted, the worker sends `{version:1,type:'hello',token}` using the token held in `chrome.storage.local`, or `null` when not paired. OpenDive must reply with `{version:1,type:'welcome',authenticated:true}` only for an exact token match; otherwise it sends `{version:1,type:'pair_required'}`. The options page sends a one-time `{version:1,type:'pair',code}` request only after `pair_required`. After the code matches, OpenDive sends `{version:1,type:'paired_pending',token}`. The extension stores this as a pending token and echoes `{version:1,type:'pair_confirm',token}`. OpenDive persists the session only after that confirmation, then replies `{version:1,type:'pair_ready'}`. The extension promotes the pending token to the session token and reconnects to verify it with `welcome`. A strict pair rejection or 10-second timeout discards the pending token. Browser commands received before `welcome` are rejected and close the connection. Pair codes and session tokens are never logged.

## Request and response contract

OpenDive sends one JSON text frame per request:

```json
{"version":1,"request_id":"req-123","command":{"op":"inspect","query":{"tabs":"docs","limit":20}}}
```

Each authenticated request gets one correlated JSON reply. Successful replies use `data.kind` `inspection` or `mutation`; errors return a bounded `code` and `message`. Incoming text frames are limited to 64 KiB and strictly validated before any Chrome API call. Result pages contain no more than 50 items total, counting returned group members. Bookmark results include folder paths; returned groups include as many members as fit the cap and set `truncated` when more are present. Group mutation replies confirm group metadata after tab and group state has been re-read.

Tab IDs are decimal strings on the wire. Bookmark inspection records include the slash-separated path of their containing folders; folder records include their full path and parent ID. Group inspection records include Chrome's `collapsed` state and nested tab members. Group mutation replies carry the four group identity fields without inspection-only members.

Bookmark moves, folder creation and renaming, pin changes, and group changes require exact current IDs and expected properties. `move_bookmarks` accepts 1–50 distinct exact bookmark records, preflights the entire set and destination before any write, and verifies each moved bookmark and destination by reading Chrome state back. A failure after writes returns `partial_move` with verified IDs, the failed ID, and a reinspection instruction. A move destination includes `{id,title,parent_id,path}` and all four fields are checked both before and after the move. `create_folder` checks the parent tuple and verifies the new child path; `rename_folder` checks the current folder tuple and verifies its new title and path. Duplicate sibling folder names are rejected to avoid accidental duplicate creation or ambiguous renames. Stale state returns `conflict`. Mutations are re-read through Chrome APIs and must match requested state before success is reported. `set_pinned_batch` accepts 1–50 distinct exact tabs and verifies each pin state; partial writes return `partial_pin` or `partial_unpin` and require reinspection before retry. Pin operations cover browser tab pins only. An unpin request requires each exact target to be currently pinned and ungrouped; already-unpinned or grouped targets return `unpin_target_conflict` without mutation. Grouping rejects pinned tabs, and pinning a grouped tab requires an explicit ungroup operation first. Saved group chips use the separate visual flow in OpenDive.

For complete bookmark or folder inventories, use an empty `bookmarks` or `folders` selector and page with `offset` when `truncated` is true. These reads remain capped at 50 aggregate records per reply; inspect bookmarks and folders separately to use the full page budget. Offset is capped at 10,000; if a page at that offset remains truncated, the inventory is incomplete. Tab and group selectors must contain search text.

## Tests

Run the dependency-free Node tests from the repository root:

```powershell
node --test chrome-extension/protocol.test.mjs
```
