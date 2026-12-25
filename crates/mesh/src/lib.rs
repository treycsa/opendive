//! Types and in-memory pairing state for OpenDive peers.
//!
//! This crate deliberately has no network listener and does not persist identity material. A
//! transport must authenticate the peer's public key before constructing [`PairingPeer`], then
//! store private keys through an OS-protected credential store. [`Candidate`] is only discovery
//! metadata; its contents are never treated as authenticated capabilities.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

use getrandom::fill as random_bytes;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use zeroize::Zeroize;

pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };
pub const DEFAULT_PAIRING_LIFETIME: Duration = Duration::from_secs(120);
pub const DEFAULT_PAIRING_ATTEMPTS: u8 = 5;
pub const DEFAULT_MAX_PENDING_OFFERS: usize = 16;

const PAIRING_CODE_CHARS: usize = 16;
const PAIRING_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

/// The fingerprint of a peer's public identity key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId([u8; 32]);

impl NodeId {
    pub fn from_public_key(key: &IdentityPublicKey) -> Self {
        Self(Sha256::digest(key.0).into())
    }

    pub const fn from_fingerprint(fingerprint: [u8; 32]) -> Self {
        Self(fingerprint)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NodeId(")?;
        write_hex(f, &self.0)?;
        f.write_str(")")
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

/// Public identity material only. The matching private key must stay in OS-protected storage.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdentityPublicKey([u8; 32]);

impl IdentityPublicKey {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for IdentityPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdentityPublicKey(")?;
        write_hex(f, &self.0)?;
        f.write_str(")")
    }
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    for byte in bytes {
        write!(f, "{byte:02x}")?;
    }
    Ok(())
}

/// The stable identifier supplied by Tailscale discovery. It is not OpenDive authorization.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TailnetNodeId(String);

impl TailnetNodeId {
    pub fn new(value: impl Into<String>) -> Result<Self, TypeError> {
        let value = value.into();
        if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
            return Err(TypeError::InvalidTailnetNodeId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for TailnetNodeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TailnetNodeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatingSystem {
    Windows,
    Macos,
    Linux,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reachability {
    Online,
    Offline,
    Unknown,
}

/// Untrusted Tailscale discovery data. Candidates intentionally have no capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub tailnet_id: TailnetNodeId,
    pub host_label: String,
    pub operating_system: OperatingSystem,
    pub reachability: Reachability,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CandidateWire {
    tailnet_id: TailnetNodeId,
    host_label: String,
    operating_system: OperatingSystem,
    reachability: Reachability,
}

impl<'de> Deserialize<'de> for Candidate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let candidate = CandidateWire::deserialize(deserializer)?;
        Self::new(
            candidate.tailnet_id,
            candidate.host_label,
            candidate.operating_system,
            candidate.reachability,
        )
        .map_err(serde::de::Error::custom)
    }
}

impl Candidate {
    pub fn new(
        tailnet_id: TailnetNodeId,
        host_label: impl Into<String>,
        operating_system: OperatingSystem,
        reachability: Reachability,
    ) -> Result<Self, TypeError> {
        let host_label = host_label.into();
        if !valid_label(&host_label) {
            return Err(TypeError::InvalidHostLabel);
        }
        Ok(Self {
            tailnet_id,
            host_label,
            operating_system,
            reachability,
        })
    }

    fn validate(&self) -> Result<(), TypeError> {
        if valid_label(&self.host_label) {
            Ok(())
        } else {
            Err(TypeError::InvalidHostLabel)
        }
    }
}

fn valid_label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ScreenRead,
    DesktopControl,
    CameraCapture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Online,
    Offline,
    Degraded,
    VersionMismatch,
    Unknown,
}

/// Peer metadata received only after the transport has verified proof of the identity key and
/// bound the socket's authenticated tailnet identity to `tailnet_id`.
///
/// Constructing this value is still an assertion by the caller. This crate does not implement or
/// verify transport authentication, tailnet identity binding, or the peer's explicit code-entry
/// action. A production transport must bind those checks and the controller's local approval to
/// the same pairing transcript before treating the peer as paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingPeer {
    pub identity_key: IdentityPublicKey,
    pub tailnet_id: TailnetNodeId,
    pub host_label: String,
    pub operating_system: OperatingSystem,
    pub reported_capabilities: BTreeSet<Capability>,
    pub protocol_version: ProtocolVersion,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingPeerWire {
    identity_key: IdentityPublicKey,
    tailnet_id: TailnetNodeId,
    host_label: String,
    operating_system: OperatingSystem,
    reported_capabilities: BTreeSet<Capability>,
    protocol_version: ProtocolVersion,
}

impl<'de> Deserialize<'de> for PairingPeer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let peer = PairingPeerWire::deserialize(deserializer)?;
        if !valid_label(&peer.host_label) {
            return Err(serde::de::Error::custom(TypeError::InvalidHostLabel));
        }
        Ok(Self {
            identity_key: peer.identity_key,
            tailnet_id: peer.tailnet_id,
            host_label: peer.host_label,
            operating_system: peer.operating_system,
            reported_capabilities: peer.reported_capabilities,
            protocol_version: peer.protocol_version,
        })
    }
}

impl PairingPeer {
    pub fn node_id(&self) -> NodeId {
        NodeId::from_public_key(&self.identity_key)
    }

    fn validate(&self) -> Result<(), TypeError> {
        if valid_label(&self.host_label) {
            Ok(())
        } else {
            Err(TypeError::InvalidHostLabel)
        }
    }
}

/// A peer approved by this manager. `capabilities` are local grants, not peer claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairedNode {
    pub node_id: NodeId,
    pub identity_key: IdentityPublicKey,
    pub tailnet_id: TailnetNodeId,
    pub host_label: String,
    pub operating_system: OperatingSystem,
    pub capabilities: BTreeSet<Capability>,
    pub status: NodeStatus,
    pub protocol_version: ProtocolVersion,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairedNodeWire {
    node_id: NodeId,
    identity_key: IdentityPublicKey,
    tailnet_id: TailnetNodeId,
    host_label: String,
    operating_system: OperatingSystem,
    capabilities: BTreeSet<Capability>,
    #[serde(rename = "status")]
    _status: NodeStatus,
    protocol_version: ProtocolVersion,
}

impl<'de> Deserialize<'de> for PairedNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let node = PairedNodeWire::deserialize(deserializer)?;
        if NodeId::from_public_key(&node.identity_key) != node.node_id {
            return Err(serde::de::Error::custom(TypeError::NodeIdentityMismatch));
        }
        if !valid_label(&node.host_label) {
            return Err(serde::de::Error::custom(TypeError::InvalidHostLabel));
        }
        if node.protocol_version != PROTOCOL_VERSION {
            return Err(serde::de::Error::custom(TypeError::IncompatibleProtocol));
        }
        Ok(Self {
            node_id: node.node_id,
            identity_key: node.identity_key,
            tailnet_id: node.tailnet_id,
            host_label: node.host_label,
            operating_system: node.operating_system,
            capabilities: node.capabilities,
            // Online is runtime evidence from an authenticated connection, not durable identity
            // state. A deserialized allowlist entry must be revalidated before it is shown online.
            status: NodeStatus::Unknown,
            protocol_version: node.protocol_version,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PairingId([u8; 16]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId([u8; 16]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId([u8; 16]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CaptureId([u8; 16]);

macro_rules! id_constructors {
    ($($id:ty),+ $(,)?) => {
        $(
            impl $id {
                pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                    Self(bytes)
                }

                pub const fn as_bytes(&self) -> &[u8; 16] {
                    &self.0
                }
            }
        )+
    };
}

id_constructors!(PairingId, RequestId, RunId, CaptureId);

/// A request scoped to one paired node and one independent run.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestEnvelope<T> {
    pub protocol_version: ProtocolVersion,
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub run_id: RunId,
    pub payload: T,
}

impl<T> RequestEnvelope<T> {
    pub fn new(request_id: RequestId, node_id: NodeId, run_id: RunId, payload: T) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            node_id,
            run_id,
            payload,
        }
    }
}

impl<T> fmt::Debug for RequestEnvelope<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestEnvelope")
            .field("protocol_version", &self.protocol_version)
            .field("request_id", &self.request_id)
            .field("node_id", &self.node_id)
            .field("run_id", &self.run_id)
            .field("payload", &"[REDACTED]")
            .finish()
    }
}

/// A request whose coordinates must be interpreted against exactly one captured frame.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureBoundRequest<T> {
    pub protocol_version: ProtocolVersion,
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub run_id: RunId,
    pub capture_id: CaptureId,
    pub payload: T,
}

impl<T> CaptureBoundRequest<T> {
    pub fn new(request_id: RequestId, node_id: NodeId, run_id: RunId, capture_id: CaptureId, payload: T) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            node_id,
            run_id,
            capture_id,
            payload,
        }
    }
}

impl<T> fmt::Debug for CaptureBoundRequest<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureBoundRequest")
            .field("protocol_version", &self.protocol_version)
            .field("request_id", &self.request_id)
            .field("node_id", &self.node_id)
            .field("run_id", &self.run_id)
            .field("capture_id", &self.capture_id)
            .field("payload", &"[REDACTED]")
            .finish()
    }
}

/// A pairing code. It is intentionally neither serializable nor cloneable.
pub struct PairingCode([u8; PAIRING_CODE_CHARS]);

impl PairingCode {
    fn generate() -> Result<Self, PairingError> {
        let mut entropy = [0u8; 10];
        random_bytes(&mut entropy).map_err(|_| PairingError::RandomUnavailable)?;
        let mut code = [0u8; PAIRING_CODE_CHARS];
        let mut accumulator = 0u16;
        let mut available_bits = 0usize;
        let mut output_index = 0usize;
        for byte in entropy {
            accumulator = (accumulator << 8) | u16::from(byte);
            available_bits += 8;
            while available_bits >= 5 {
                available_bits -= 5;
                code[output_index] = PAIRING_ALPHABET[((accumulator >> available_bits) & 0x1f) as usize];
                output_index += 1;
                accumulator &= (1u16 << available_bits).wrapping_sub(1);
            }
        }
        entropy.zeroize();
        debug_assert_eq!(output_index, PAIRING_CODE_CHARS);
        debug_assert_eq!(available_bits, 0);
        Ok(Self(code))
    }

    /// Explicitly reveals the one-time code for display on the local pairing screen.
    pub fn expose_for_local_display(&self) -> String {
        let mut text = String::with_capacity(PAIRING_CODE_CHARS + 3);
        for (index, character) in self.0.iter().enumerate() {
            if index > 0 && index % 4 == 0 {
                text.push('-');
            }
            text.push(char::from(*character));
        }
        text
    }

    fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode([REDACTED])")
    }
}

impl Drop for PairingCode {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// An offer shown only to the local user; it must not be serialized or logged.
pub struct PairingOffer {
    pub id: PairingId,
    pub candidate: Candidate,
    expires_at: Instant,
    code: PairingCode,
}

impl PairingOffer {
    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn code_for_local_display(&self) -> String {
        self.code.expose_for_local_display()
    }
}

impl fmt::Debug for PairingOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingOffer")
            .field("id", &self.id)
            .field("candidate", &self.candidate)
            .field("expires_at", &self.expires_at)
            .field("code", &"[REDACTED]")
            .finish()
    }
}

struct PendingPairing {
    candidate: Candidate,
    expires_at: Instant,
    code_digest: SecretDigest,
    attempts: u8,
    peer: Option<PairingPeer>,
}

struct SecretDigest([u8; 32]);

impl Drop for SecretDigest {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// In-memory pairing state. It does not contain or persist private identity keys.
pub struct PairingManager {
    policy: PairingPolicy,
    pending: HashMap<PairingId, PendingPairing>,
    paired: HashMap<NodeId, PairedNode>,
    revoked: HashSet<NodeId>,
}

impl fmt::Debug for PairingManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingManager")
            .field("pending_offers", &self.pending.len())
            .field("paired_nodes", &self.paired.len())
            .field("revoked_nodes", &self.revoked.len())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingPolicy {
    lifetime: Duration,
    max_attempts: u8,
    max_pending_offers: usize,
}

impl PairingPolicy {
    pub fn new(lifetime: Duration, max_attempts: u8, max_pending_offers: usize) -> Result<Self, PairingError> {
        if lifetime.is_zero() || max_attempts == 0 || max_pending_offers == 0 {
            return Err(PairingError::InvalidPolicy);
        }
        Ok(Self {
            lifetime,
            max_attempts,
            max_pending_offers,
        })
    }
}

impl Default for PairingPolicy {
    fn default() -> Self {
        Self {
            lifetime: DEFAULT_PAIRING_LIFETIME,
            max_attempts: DEFAULT_PAIRING_ATTEMPTS,
            max_pending_offers: DEFAULT_MAX_PENDING_OFFERS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingAttempt {
    InvalidCode { attempts_remaining: u8 },
    AwaitingApproval { node_id: NodeId },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TypeError {
    #[error("the Tailscale node id is empty, too long, or contains a control character")]
    InvalidTailnetNodeId,
    #[error("the host label is empty, too long, or contains a control character")]
    InvalidHostLabel,
    #[error("the paired node id does not match the identity public key")]
    NodeIdentityMismatch,
    #[error("the paired node protocol version is incompatible")]
    IncompatibleProtocol,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PairingError {
    #[error("pairing policy must allow a positive lifetime, attempt limit, and offer limit")]
    InvalidPolicy,
    #[error("secure random bytes could not be generated")]
    RandomUnavailable,
    #[error("too many pairing offers are already pending")]
    TooManyPendingOffers,
    #[error("the selected candidate is not online")]
    CandidateOffline,
    #[error("candidate metadata is invalid")]
    InvalidCandidate,
    #[error("authenticated peer metadata is invalid")]
    InvalidPeerMetadata,
    #[error("pairing offer was not found")]
    UnknownOffer,
    #[error("pairing offer expired")]
    Expired,
    #[error("pairing offer has exhausted its attempts")]
    AttemptsExhausted,
    #[error("pairing offer is for a different Tailscale node")]
    WrongCandidate,
    #[error("pairing code was already verified")]
    AlreadyVerified,
    #[error("pairing offer has no verified peer awaiting approval")]
    NotAwaitingApproval,
    #[error("the peer is already paired")]
    AlreadyPaired,
    #[error("a requested capability was not reported by the authenticated peer")]
    UnsupportedCapability,
    #[error("peer protocol {peer:?} is incompatible with local protocol {local:?}")]
    IncompatibleProtocol { peer: ProtocolVersion, local: ProtocolVersion },
    #[error("the pairing lifetime cannot be represented by the monotonic clock")]
    PairingLifetimeOutOfRange,
}

impl Default for PairingManager {
    fn default() -> Self {
        Self::new(PairingPolicy::default())
    }
}

impl PairingManager {
    pub fn new(policy: PairingPolicy) -> Self {
        Self {
            policy,
            pending: HashMap::new(),
            paired: HashMap::new(),
            revoked: HashSet::new(),
        }
    }

    pub fn create_offer(&mut self, candidate: Candidate, now: Instant) -> Result<PairingOffer, PairingError> {
        candidate.validate().map_err(|_| PairingError::InvalidCandidate)?;
        if candidate.reachability != Reachability::Online {
            return Err(PairingError::CandidateOffline);
        }
        self.expire(now);
        if self.pending.len() >= self.policy.max_pending_offers {
            return Err(PairingError::TooManyPendingOffers);
        }
        let mut id_bytes = [0u8; 16];
        loop {
            random_bytes(&mut id_bytes).map_err(|_| PairingError::RandomUnavailable)?;
            let id = PairingId(id_bytes);
            if !self.pending.contains_key(&id) {
                let code = PairingCode::generate()?;
                let expires_at = now
                    .checked_add(self.policy.lifetime)
                    .ok_or(PairingError::PairingLifetimeOutOfRange)?;
                self.pending.insert(
                    id,
                    PendingPairing {
                        candidate: candidate.clone(),
                        expires_at,
                        code_digest: SecretDigest(code.digest()),
                        attempts: 0,
                        peer: None,
                    },
                );
                return Ok(PairingOffer {
                    id,
                    candidate,
                    expires_at,
                    code,
                });
            }
        }
    }

    /// Checks a code for a peer already authenticated by the transport.
    ///
    /// The caller must verify the peer's proof of possession for `peer.identity_key` before this
    /// call. Invalid attempts are counted per offer and candidate.
    pub fn attempt(
        &mut self,
        offer_id: PairingId,
        candidate_id: &TailnetNodeId,
        presented_code: &str,
        peer: PairingPeer,
        now: Instant,
    ) -> Result<PairingAttempt, PairingError> {
        peer.validate().map_err(|_| PairingError::InvalidPeerMetadata)?;
        if peer.protocol_version != PROTOCOL_VERSION {
            return Err(PairingError::IncompatibleProtocol {
                peer: peer.protocol_version,
                local: PROTOCOL_VERSION,
            });
        }
        let pending = self.pending.get_mut(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if now >= pending.expires_at {
            self.pending.remove(&offer_id);
            return Err(PairingError::Expired);
        }
        if &pending.candidate.tailnet_id != candidate_id || &peer.tailnet_id != candidate_id {
            return Err(PairingError::WrongCandidate);
        }
        if pending.peer.is_some() {
            return Err(PairingError::AlreadyVerified);
        }
        if pending.attempts >= self.policy.max_attempts {
            self.pending.remove(&offer_id);
            return Err(PairingError::AttemptsExhausted);
        }

        let mut supplied = pairing_code_digest(presented_code);
        let matches = supplied
            .as_ref()
            .is_some_and(|digest| bool::from(digest.ct_eq(&pending.code_digest.0)));
        if let Some(digest) = supplied.as_mut() {
            digest.zeroize();
        }
        pending.attempts += 1;
        if !matches {
            let attempts_remaining = self.policy.max_attempts.saturating_sub(pending.attempts);
            if attempts_remaining == 0 {
                self.pending.remove(&offer_id);
                return Err(PairingError::AttemptsExhausted);
            }
            return Ok(PairingAttempt::InvalidCode { attempts_remaining });
        }

        let node_id = peer.node_id();
        pending.peer = Some(peer);
        Ok(PairingAttempt::AwaitingApproval { node_id })
    }

    /// Locally approves a verified peer and grants only capabilities selected by the user.
    pub fn approve(
        &mut self,
        offer_id: PairingId,
        granted_capabilities: BTreeSet<Capability>,
        now: Instant,
    ) -> Result<PairedNode, PairingError> {
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if now >= pending.expires_at {
            self.pending.remove(&offer_id);
            return Err(PairingError::Expired);
        }
        let peer = pending.peer.as_ref().ok_or(PairingError::NotAwaitingApproval)?;
        if peer.protocol_version != PROTOCOL_VERSION {
            return Err(PairingError::IncompatibleProtocol {
                peer: peer.protocol_version,
                local: PROTOCOL_VERSION,
            });
        }
        if !granted_capabilities.is_subset(&peer.reported_capabilities) {
            return Err(PairingError::UnsupportedCapability);
        }
        let peer = self
            .pending
            .remove(&offer_id)
            .ok_or(PairingError::UnknownOffer)?
            .peer
            .ok_or(PairingError::NotAwaitingApproval)?;
        let node_id = peer.node_id();
        if self.paired.contains_key(&node_id) {
            return Err(PairingError::AlreadyPaired);
        }
        let paired = PairedNode {
            node_id,
            identity_key: peer.identity_key,
            tailnet_id: peer.tailnet_id,
            host_label: peer.host_label,
            operating_system: peer.operating_system,
            capabilities: granted_capabilities,
            status: NodeStatus::Online,
            protocol_version: peer.protocol_version,
        };
        self.revoked.remove(&node_id);
        self.paired.insert(node_id, paired.clone());
        Ok(paired)
    }

    pub fn deny(&mut self, offer_id: PairingId, now: Instant) -> Result<(), PairingError> {
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if now >= pending.expires_at {
            self.pending.remove(&offer_id);
            return Err(PairingError::Expired);
        }
        self.pending.remove(&offer_id);
        Ok(())
    }

    pub fn revoke(&mut self, node_id: NodeId) -> bool {
        let removed = self.paired.remove(&node_id).is_some();
        if removed {
            self.revoked.insert(node_id);
        }
        removed
    }

    pub fn is_revoked(&self, node_id: NodeId) -> bool {
        self.revoked.contains(&node_id)
    }

    pub fn paired(&self, node_id: NodeId) -> Option<&PairedNode> {
        self.paired.get(&node_id)
    }

    pub fn paired_nodes(&self) -> impl Iterator<Item = &PairedNode> {
        self.paired.values()
    }

    pub fn pending_count(&self, now: Instant) -> usize {
        self.pending.values().filter(|pairing| now < pairing.expires_at).count()
    }

    fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, pairing| now < pairing.expires_at);
    }
}

fn pairing_code_digest(code: &str) -> Option<[u8; 32]> {
    let mut normalized = [0u8; PAIRING_CODE_CHARS];
    let mut length = 0usize;
    for byte in code.bytes() {
        if byte == b'-' || byte == b' ' {
            continue;
        }
        let byte = byte.to_ascii_uppercase();
        if !PAIRING_ALPHABET.contains(&byte) || length == PAIRING_CODE_CHARS {
            normalized.zeroize();
            return None;
        }
        normalized[length] = byte;
        length += 1;
    }
    if length != PAIRING_CODE_CHARS {
        normalized.zeroize();
        return None;
    }
    let digest = Sha256::digest(normalized).into();
    normalized.zeroize();
    Some(digest)
}
