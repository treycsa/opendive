//! Read-only discovery of possible desktop peers from the local Tailscale CLI.
//!
//! Tailscale status is only a source of candidate labels and reachability. It cannot establish an
//! OpenDive identity, grant capabilities, or authorize desktop control.

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use opendive_mesh::{Candidate, OperatingSystem, Reachability, TailnetNodeId};
use serde::Deserialize;

const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_STATUS_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
struct TailscaleStatus {
    #[serde(rename = "Self")]
    local: Option<TailscalePeer>,
    #[serde(rename = "Peer", default)]
    peers: BTreeMap<String, TailscalePeer>,
}

#[derive(Deserialize)]
struct TailscalePeer {
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "HostName")]
    host_name: Option<String>,
    #[serde(rename = "OS")]
    operating_system: Option<String>,
    #[serde(rename = "Online")]
    online: Option<bool>,
}

pub fn discover() -> Result<Vec<Candidate>, String> {
    let status_json = status_json()?;
    let status: TailscaleStatus =
        serde_json::from_slice(&status_json).map_err(|_| "Tailscale returned an unreadable status response.".to_owned())?;
    let local_id = status.local.and_then(|peer| peer.id);
    let mut candidates = BTreeMap::new();

    for peer in status.peers.into_values() {
        let (Some(id), Some(host_name), Some(os)) = (peer.id, peer.host_name, peer.operating_system) else {
            continue;
        };
        if local_id.as_deref() == Some(id.as_str()) {
            continue;
        }
        let operating_system = match os.to_ascii_lowercase().as_str() {
            "windows" => OperatingSystem::Windows,
            "macos" => OperatingSystem::Macos,
            "linux" => OperatingSystem::Linux,
            _ => continue,
        };
        let reachability = match peer.online {
            Some(true) => Reachability::Online,
            Some(false) => Reachability::Offline,
            None => Reachability::Unknown,
        };
        let Ok(tailnet_id) = TailnetNodeId::new(id.clone()) else {
            continue;
        };
        if let Ok(candidate) = Candidate::new(tailnet_id, host_name, operating_system, reachability) {
            candidates.insert(id, candidate);
        }
    }

    let mut candidates: Vec<_> = candidates.into_values().collect();
    candidates.sort_by(|left, right| {
        left.host_label
            .cmp(&right.host_label)
            .then_with(|| left.tailnet_id.cmp(&right.tailnet_id))
    });
    Ok(candidates)
}

fn status_json() -> Result<Vec<u8>, String> {
    let mut child = Command::new("tailscale")
        .args(["status", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Tailscale CLI could not be started. Run Tailscale and try again.".to_owned())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Tailscale status output could not be read.".to_owned())?;
    let reader = thread::spawn(move || -> std::io::Result<(Vec<u8>, bool)> {
        let mut output = Vec::with_capacity(8192);
        let mut buffer = [0u8; 8192];
        let mut total = 0usize;
        let mut too_large = false;
        loop {
            let count = stdout.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            total = total.saturating_add(count);
            if total <= MAX_STATUS_BYTES {
                output.extend_from_slice(&buffer[..count]);
            } else {
                too_large = true;
            }
        }
        Ok((output, too_large))
    });

    let deadline = Instant::now() + STATUS_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("Tailscale status timed out. Try refreshing again.".to_owned());
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("Tailscale status could not be read. Try refreshing again.".to_owned());
            }
        }
    };
    let (output, too_large) = reader
        .join()
        .map_err(|_| "Tailscale status could not be read.".to_owned())?
        .map_err(|_| "Tailscale status output could not be read.".to_owned())?;
    if too_large {
        return Err("Tailscale status exceeded the supported size.".to_owned());
    }
    if !status.success() {
        return Err("Tailscale status is unavailable. Check that Tailscale is running and try again.".to_owned());
    }
    Ok(output)
}
