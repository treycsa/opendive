//! Read-only health for the local AgentBus gateway.
//!
//! The gateway status contains recent task text. This adapter deliberately decodes only its node
//! and bus health fields; it never sends goals or forwards status to a model provider.

use std::time::Duration;

use serde::Deserialize;

const STATUS_URL: &str = "http://127.0.0.1:11500/status";
const MAX_STATUS_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBusStatus {
    pub node: String,
    pub open: bool,
    pub named: bool,
    pub notes_held: u64,
}

#[derive(Deserialize)]
struct GatewayStatus {
    node: String,
    bus: BusStatus,
}

#[derive(Deserialize)]
struct BusStatus {
    open: bool,
    named: bool,
    notes_held: u64,
}

/// Reads only the local gateway's AgentBus health fields. No task is claimed or submitted.
pub fn status() -> Result<AgentBusStatus, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .max_redirects(0)
        .proxy(None)
        .build()
        .into();
    let mut response = agent
        .get(STATUS_URL)
        .call()
        .map_err(|_| "The local AgentBus gateway did not answer.".to_owned())?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_STATUS_BYTES)
        .read_to_string()
        .map_err(|_| "The local AgentBus status could not be read.".to_owned())?;
    let status: GatewayStatus =
        serde_json::from_str(&body).map_err(|_| "The local gateway returned an unsupported AgentBus status.".to_owned())?;
    if status.node.trim().is_empty() {
        return Err("The local gateway did not identify its node.".to_owned());
    }
    Ok(AgentBusStatus {
        node: status.node,
        open: status.bus.open,
        named: status.bus.named,
        notes_held: status.bus.notes_held,
    })
}
