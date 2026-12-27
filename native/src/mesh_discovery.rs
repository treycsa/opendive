//! Read-only discovery of possible desktop peers from the local Tailscale CLI.
//!
//! Tailscale status is only a source of candidate labels and reachability. It cannot establish an
//! OpenDive identity, grant capabilities, or authorize desktop control.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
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
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

/// Candidate metadata plus untrusted Tailscale addresses used only as connection hints.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub candidate: Candidate,
    pub addresses: Vec<IpAddr>,
}

impl fmt::Debug for DiscoveredPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoveredPeer")
            .field("candidate", &self.candidate)
            .field("route_hint_count", &self.addresses.len())
            .finish()
    }
}

/// Validated local Tailscale identity and its filtered connection address hints.
///
/// These values identify a tailnet node only. They do not authorize a mesh pairing or capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTailnetIdentity {
    pub id: TailnetNodeId,
    pub addresses: Vec<IpAddr>,
}

/// Reads the local node identity from a Tailscale status response.
pub fn local_identity() -> Result<Option<LocalTailnetIdentity>, String> {
    let status_json = status_json()?;
    local_identity_from_status(&status_json)
}

fn local_identity_from_status(status_json: &[u8]) -> Result<Option<LocalTailnetIdentity>, String> {
    let status: TailscaleStatus =
        serde_json::from_slice(status_json).map_err(|_| "Tailscale returned an unreadable status response.".to_owned())?;
    let Some(peer) = status.local else {
        return Ok(None);
    };
    let Some(id) = peer.id else {
        return Ok(None);
    };
    let id = TailnetNodeId::new(id).map_err(|_| "Tailscale returned an invalid local identity.".to_owned())?;
    let mut addresses: Vec<_> = peer
        .tailscale_ips
        .into_iter()
        .filter_map(|address| address.parse::<IpAddr>().ok())
        .filter(|address| is_tailscale_address(*address))
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    Ok(Some(LocalTailnetIdentity { id, addresses }))
}

pub fn discover() -> Result<Vec<Candidate>, String> {
    Ok(discover_with_addresses()?.into_iter().map(|peer| peer.candidate).collect())
}

/// Discovers candidates and their Tailscale IP hints. An address is never proof of identity.
pub fn discover_with_addresses() -> Result<Vec<DiscoveredPeer>, String> {
    let status_json = status_json()?;
    discover_with_addresses_from_status(&status_json)
}

fn discover_with_addresses_from_status(status_json: &[u8]) -> Result<Vec<DiscoveredPeer>, String> {
    let status: TailscaleStatus =
        serde_json::from_slice(status_json).map_err(|_| "Tailscale returned an unreadable status response.".to_owned())?;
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
            let mut addresses: Vec<_> = peer
                .tailscale_ips
                .into_iter()
                .filter_map(|address| address.parse::<IpAddr>().ok())
                .filter(|address| is_tailscale_address(*address))
                .collect();
            addresses.sort_unstable();
            addresses.dedup();
            candidates.insert(id, DiscoveredPeer { candidate, addresses });
        }
    }

    let mut candidates: Vec<_> = candidates.into_values().collect();
    candidates.sort_by(|left, right| {
        left.candidate
            .host_label
            .cmp(&right.candidate.host_label)
            .then_with(|| left.candidate.tailnet_id.cmp(&right.candidate.tailnet_id))
    });
    Ok(candidates)
}

#[derive(Deserialize)]
struct WhoisResponse {
    #[serde(rename = "Node")]
    node: Option<WhoisNode>,
}

#[derive(Deserialize)]
struct WhoisNode {
    #[serde(rename = "StableID")]
    stable_id: Option<String>,
    #[serde(rename = "Addresses", default)]
    addresses: Vec<String>,
}

/// Resolves the actual connected socket peer address to a stable Tailscale identity.
///
/// The caller must pass `TcpStream::peer_addr()` from the connected socket. Request-body
/// addresses and discovery candidates are never accepted here as socket evidence.
pub fn whois_socket_peer(peer: SocketAddr) -> Result<TailnetNodeId, String> {
    if !is_tailscale_address(peer.ip()) {
        return Err("The connected socket address is outside Tailscale's node address ranges.".to_owned());
    }
    let address = match peer.ip() {
        IpAddr::V6(address) => address.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(address)),
        address => address,
    };
    let address_text = address.to_string();
    let output =
        tailscale_json(&["whois", "--json", &address_text]).map_err(|_| "Tailscale could not verify the connected peer.".to_owned())?;
    let whois: WhoisResponse = serde_json::from_slice(&output).map_err(|_| "Tailscale returned an unreadable peer identity.".to_owned())?;
    let node = whois
        .node
        .as_ref()
        .ok_or_else(|| "Tailscale did not return a stable peer identity.".to_owned())?;
    let stable_id = node
        .stable_id
        .clone()
        .ok_or_else(|| "Tailscale did not return a stable peer identity.".to_owned())?;
    if !node.addresses.iter().any(|value| address_matches_host_cidr(address, value)) {
        return Err("Tailscale's peer identity did not include the accepted socket address.".to_owned());
    }
    TailnetNodeId::new(stable_id).map_err(|_| "Tailscale returned an invalid peer identity.".to_owned())
}

fn address_matches_host_cidr(address: IpAddr, network: &str) -> bool {
    let Some((network_address, prefix)) = network.split_once('/') else {
        return network.parse::<IpAddr>().is_ok_and(|network_address| network_address == address);
    };
    let (Ok(network_address), Ok(prefix)) = (network_address.parse::<IpAddr>(), prefix.parse::<u8>()) else {
        return false;
    };
    match (address, network_address) {
        (IpAddr::V4(address), IpAddr::V4(network)) if prefix == 32 => address == network,
        (IpAddr::V6(address), IpAddr::V6(network)) if prefix == 128 => address == network,
        _ => false,
    }
}

pub(crate) fn is_tailscale_address(address: IpAddr) -> bool {
    let address = match address {
        IpAddr::V6(address) => address.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(address)),
        address => address,
    };
    match address {
        // Tailscale's default IPv4 node pool is within RFC 6598 shared space.
        IpAddr::V4(address) => {
            let bits = u32::from_be_bytes(address.octets());
            let network = u32::from_be_bytes([100, 64, 0, 0]);
            let mask = u32::MAX << (32 - 10);
            bits & mask == network & mask
        }
        // Tailscale assigns tailnet IPv6 node addresses from this /48.
        IpAddr::V6(address) => address.octets()[..6] == [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0],
    }
}

fn status_json() -> Result<Vec<u8>, String> {
    tailscale_json(&["status", "--json"])
}

fn tailscale_json(arguments: &[&str]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    let executable = [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
    ]
    .into_iter()
    .find(|path| std::path::Path::new(path).is_file())
    .unwrap_or("tailscale");
    #[cfg(windows)]
    let executable = std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()))
        .join("Tailscale")
        .join("tailscale.exe");
    #[cfg(not(any(windows, target_os = "macos")))]
    let executable = "tailscale";
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .args(arguments)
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

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::{discover_with_addresses_from_status, is_tailscale_address, local_identity_from_status};

    #[test]
    fn tailscale_address_ranges_include_only_default_node_pools() {
        let addresses = [
            ("100.64.0.0", true),
            ("100.127.255.255", true),
            ("100.63.255.255", false),
            ("100.128.0.0", false),
            ("fd7a:115c:a1e0::", true),
            ("fd7a:115c:a1e0:ffff:ffff:ffff:ffff:ffff", true),
            ("fd7a:115c:a1df::", false),
            ("fd7a:115c:a1e1::", false),
            ("127.0.0.1", false),
            ("192.168.1.2", false),
            ("2001:db8::1", false),
        ];

        for (address, expected) in addresses {
            let address = address.parse().expect("valid test address");
            assert_eq!(is_tailscale_address(address), expected, "{address}");
        }
    }

    #[test]
    fn tailscale_address_check_normalizes_ipv4_mapped_ipv6() {
        let mapped_tailnet: IpAddr = "::ffff:100.64.0.1".parse().expect("mapped tailnet IPv4");
        let mapped_private: IpAddr = "::ffff:192.168.1.2".parse().expect("mapped private IPv4");

        assert!(is_tailscale_address(mapped_tailnet));
        assert!(!is_tailscale_address(mapped_private));
    }

    #[test]
    fn peer_discovery_keeps_only_unique_tailnet_route_hints() {
        let status = br#"{
            "Self": { "ID": "local-node" },
            "Peer": {
                "local-node": {
                    "ID": "local-node",
                    "HostName": "this-desktop",
                    "OS": "windows",
                    "Online": true,
                    "TailscaleIPs": ["100.89.114.30"]
                },
                "peer-node": {
                    "ID": "peer-node",
                    "HostName": "peer-desktop",
                    "OS": "windows",
                    "Online": true,
                    "TailscaleIPs": [
                        "100.89.114.31",
                        "100.89.114.31",
                        "fd7a:115c:a1e0::31",
                        "192.168.1.5",
                        "bad"
                    ]
                }
            }
        }"#;

        let peers = discover_with_addresses_from_status(status).expect("valid peer status");
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].candidate.host_label, "peer-desktop");
        assert_eq!(peers[0].candidate.tailnet_id.as_str(), "peer-node");
        assert_eq!(
            peers[0].addresses,
            vec![
                "100.89.114.31".parse::<IpAddr>().expect("valid tailnet IPv4"),
                "fd7a:115c:a1e0::31".parse::<IpAddr>().expect("valid tailnet IPv6"),
            ]
        );
        let debug = format!("{:?}", peers[0]);
        assert!(!debug.contains("100.89.114.31"), "route hints must not be dumped by Debug");
        assert!(debug.contains("route_hint_count: 2"));
    }

    #[test]
    fn local_identity_keeps_only_unique_tailscale_addresses() {
        let status = br#"{
            "Self": {
                "ID": "node-local",
                "TailscaleIPs": ["100.89.114.31", "100.89.114.31", "fd7a:115c:a1e0::1", "192.168.1.5", "bad"]
            },
            "Peer": {}
        }"#;

        let identity = local_identity_from_status(status).expect("valid status").expect("local node");
        assert_eq!(identity.id.as_str(), "node-local");
        assert_eq!(
            identity.addresses,
            vec![
                IpAddr::V4(Ipv4Addr::new(100, 89, 114, 31)),
                IpAddr::V6("fd7a:115c:a1e0::1".parse::<Ipv6Addr>().expect("valid Tailscale IPv6")),
            ]
        );
    }

    #[test]
    fn local_identity_is_absent_when_tailscale_has_no_self_entry() {
        assert!(local_identity_from_status(br#"{"Peer":{}}"#).expect("valid status").is_none());
    }

    #[test]
    fn malformed_local_identity_is_rejected() {
        let status = br#"{"Self":{"ID":"bad\nidentity","TailscaleIPs":["100.64.0.1"]}}"#;
        assert!(local_identity_from_status(status).is_err());
    }
}
