//! Types and in-memory pairing state for OpenDive peers.
//!
//! This crate deliberately has no network listener and does not persist identity material. A
//! transport must resolve the actual socket peer with Tailscale `whois`, then call
//! [`PairingManager::authenticate_peer_after_whois`] with that result. The method verifies the
//! caller-supplied value against the candidate and signed transcript; it does not itself query or
//! authenticate the socket. [`Candidate`] is only discovery metadata; its contents are never
//! treated as authenticated capabilities.

pub mod framing;
pub mod pairing_wire;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

use getrandom::fill as random_bytes;
use opendive_core::{Display, Size};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use zeroize::Zeroize;

pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 2 };
pub const DEFAULT_PAIRING_LIFETIME: Duration = Duration::from_secs(120);
/// Time allowed to finish a controller-signed grant after the one-time pairing offer is approved.
pub const DEFAULT_PAIRING_COMPLETION_WINDOW: Duration = Duration::from_secs(600);
const MAX_REPLAYABLE_PAIRING_RECORDS: usize = 256;
pub const DEFAULT_PAIRING_ATTEMPTS: u8 = 5;
pub const DEFAULT_MAX_PENDING_OFFERS: usize = 16;
pub const MAX_REMOTE_CAPTURE_WIDTH: u32 = 1280;
pub const MAX_REMOTE_CAPTURE_HEIGHT: u32 = 8192;
pub const MAX_REMOTE_CAPTURE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum serialized JSON frame size. A 4 MiB `Vec<u8>` is encoded as decimal JSON numbers,
/// which can use about four wire bytes per image byte before object metadata.
pub const MAX_JSON_FRAME_BYTES: usize = MAX_REMOTE_CAPTURE_BYTES * 4 + 64 * 1024;
pub const MAX_REMOTE_CAPTURE_PIXELS: usize = MAX_REMOTE_CAPTURE_WIDTH as usize * MAX_REMOTE_CAPTURE_HEIGHT as usize;
pub const MAX_REMOTE_DISPLAYS: usize = 32;

/// Call after checking a transport length prefix and before handing the complete frame to JSON.
pub fn validate_json_frame_size(frame: &[u8]) -> Result<(), WireValidationError> {
    if frame.len() > MAX_JSON_FRAME_BYTES {
        return Err(WireValidationError::FrameTooLarge);
    }
    Ok(())
}

const PAIRING_CODE_CHARS: usize = 16;
const MAX_PAIRING_CODE_INPUT_BYTES: usize = 64;
const PAIRING_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

/// An Ed25519 identity key held in memory by the pairing manager. This crate does not persist
/// the seed; callers that persist it must use an OS-protected credential store.
pub struct IdentityKeyPair {
    seed: [u8; 32],
    public_key: IdentityPublicKey,
}

impl IdentityKeyPair {
    pub fn generate() -> Result<Self, PairingError> {
        let mut seed = [0u8; 32];
        if random_bytes(&mut seed).is_err() {
            seed.zeroize();
            return Err(PairingError::RandomUnavailable);
        }
        let key_pair = Self::from_seed(&mut seed);
        seed.zeroize();
        key_pair
    }

    /// Consumes and zeroizes `seed` on both success and failure.
    pub fn from_seed(seed: &mut [u8; 32]) -> Result<Self, PairingError> {
        let key_pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| {
            seed.zeroize();
            PairingError::InvalidIdentityKey
        })?;
        let public_bytes: [u8; 32] = match key_pair.public_key().as_ref().try_into() {
            Ok(bytes) => bytes,
            Err(_) => {
                seed.zeroize();
                return Err(PairingError::InvalidIdentityKey);
            }
        };
        let public_key = IdentityPublicKey::from_bytes(public_bytes);
        let stored_seed = *seed;
        seed.zeroize();
        Ok(Self {
            seed: stored_seed,
            public_key,
        })
    }

    pub fn public_key(&self) -> IdentityPublicKey {
        self.public_key
    }

    pub fn node_id(&self) -> NodeId {
        NodeId::from_public_key(&self.public_key)
    }

    /// Signs for this identity only. A companion must call this only after its local owner has
    /// entered the offer code and approved the capability set in the transcript.
    pub fn sign_transcript(&self, transcript: &PairingTranscript, role: PairingRole) -> Result<PairingSignature, PairingError> {
        let expected = transcript.identity_key(role);
        if expected != self.public_key {
            return Err(PairingError::InvalidTranscript);
        }
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&self.seed).map_err(|_| PairingError::InvalidIdentityKey)?;
        let message = transcript.signing_bytes(role)?;
        Ok(PairingSignature {
            role,
            signature: key_pair.sign(&message).as_ref().to_vec(),
        })
    }

    /// Signs the exact grant only when this key belongs to the requested role in its transcript.
    /// On the companion this is the final local-consent acknowledgement.
    pub fn sign_grant(&self, grant: &CapabilityGrant, role: PairingRole) -> Result<PairingSignature, PairingError> {
        if grant.transcript.identity_key(role) != self.public_key || !grant.capabilities.is_subset(grant.transcript.capabilities()) {
            return Err(PairingError::InvalidGrant);
        }
        if role == PairingRole::Companion {
            grant.verify_controller()?;
        }
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&self.seed).map_err(|_| PairingError::InvalidIdentityKey)?;
        let message = grant.transcript.grant_signing_bytes(&grant.capabilities, role)?;
        Ok(PairingSignature {
            role,
            signature: key_pair.sign(&message).as_ref().to_vec(),
        })
    }

    /// Signs a final receipt after the controller has verified the companion's acknowledgement.
    /// The receipt proves acceptance of this exact grant and acknowledgement to the companion.
    pub fn sign_completion_receipt(
        &self,
        grant: &CapabilityGrant,
        acknowledgement: &PairingSignature,
    ) -> Result<PairingCompletionReceipt, PairingError> {
        if grant.transcript.identity_key(PairingRole::Controller) != self.public_key {
            return Err(PairingError::InvalidCompletionReceipt);
        }
        grant.verify_companion_acknowledgement(acknowledgement)?;
        let message = completion_signing_bytes(grant, acknowledgement)?;
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&self.seed).map_err(|_| PairingError::InvalidIdentityKey)?;
        let controller_proof = PairingSignature {
            role: PairingRole::Controller,
            signature: key_pair.sign(&message).as_ref().to_vec(),
        };
        PairingCompletionReceipt::new(grant.pairing_id(), controller_proof)
    }

    /// Signs a companion cancellation request for an acknowledgement that may already have
    /// reached the controller. The request is bound to the exact grant and acknowledgement.
    pub fn sign_cancellation_request(
        &self,
        grant: &CapabilityGrant,
        acknowledgement: &PairingSignature,
    ) -> Result<PairingCancellationRequest, PairingError> {
        if grant.transcript.identity_key(PairingRole::Companion) != self.public_key {
            return Err(PairingError::InvalidCancellationRequest);
        }
        grant.verify_companion_acknowledgement(acknowledgement)?;
        let message = cancellation_request_signing_bytes(grant, acknowledgement)?;
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&self.seed).map_err(|_| PairingError::InvalidIdentityKey)?;
        let companion_proof = PairingSignature {
            role: PairingRole::Companion,
            signature: key_pair.sign(&message).as_ref().to_vec(),
        };
        PairingCancellationRequest::new(grant.clone(), acknowledgement.clone(), companion_proof)
    }

    fn sign_terminal_receipt(
        &self,
        grant: &CapabilityGrant,
        acknowledgement: &PairingSignature,
        outcome: PairingTerminalOutcome,
    ) -> Result<PairingTerminalReceipt, PairingError> {
        if grant.transcript.identity_key(PairingRole::Controller) != self.public_key {
            return Err(PairingError::InvalidTerminalReceipt);
        }
        grant.verify_companion_acknowledgement(acknowledgement)?;
        let message = terminal_receipt_signing_bytes(grant, acknowledgement, outcome)?;
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&self.seed).map_err(|_| PairingError::InvalidIdentityKey)?;
        let controller_proof = PairingSignature {
            role: PairingRole::Controller,
            signature: key_pair.sign(&message).as_ref().to_vec(),
        };
        PairingTerminalReceipt::new(
            grant.pairing_id(),
            outcome,
            grant_digest(grant)?,
            acknowledgement_digest(acknowledgement),
            controller_proof,
        )
    }
}

impl Drop for IdentityKeyPair {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

impl fmt::Debug for IdentityKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityKeyPair")
            .field("public_key", &self.public_key)
            .field("seed", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingRole {
    Controller,
    Companion,
}

/// Public, role-bound data signed by both peers during a pairing handshake.
///
/// Its JSON deserializer rejects unknown fields and rebuilds through `new`, so fingerprints,
/// protocol, and nonces are checked. The transport must still cap the incoming frame size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingTranscript {
    pairing_id: PairingId,
    protocol_version: ProtocolVersion,
    controller_tailnet_id: TailnetNodeId,
    controller_key: IdentityPublicKey,
    controller_nonce: [u8; 32],
    companion_tailnet_id: TailnetNodeId,
    companion_key: IdentityPublicKey,
    companion_host_label: String,
    companion_operating_system: OperatingSystem,
    companion_nonce: [u8; 32],
    capabilities: BTreeSet<Capability>,
}

impl PairingTranscript {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pairing_id: PairingId,
        protocol_version: ProtocolVersion,
        controller_tailnet_id: TailnetNodeId,
        controller_key: IdentityPublicKey,
        controller_nonce: [u8; 32],
        companion_tailnet_id: TailnetNodeId,
        companion_key: IdentityPublicKey,
        companion_host_label: String,
        companion_operating_system: OperatingSystem,
        companion_nonce: [u8; 32],
        capabilities: BTreeSet<Capability>,
    ) -> Result<Self, PairingError> {
        if protocol_version != PROTOCOL_VERSION
            || NodeId::from_public_key(&controller_key) == NodeId::from_public_key(&companion_key)
            || controller_tailnet_id == companion_tailnet_id
            || !valid_label(&companion_host_label)
            || controller_nonce == [0; 32]
            || companion_nonce == [0; 32]
            || controller_nonce == companion_nonce
        {
            return Err(PairingError::InvalidTranscript);
        }
        Ok(Self {
            pairing_id,
            protocol_version,
            controller_tailnet_id,
            controller_key,
            controller_nonce,
            companion_tailnet_id,
            companion_key,
            companion_host_label,
            companion_operating_system,
            companion_nonce,
            capabilities,
        })
    }

    pub fn pairing_id(&self) -> PairingId {
        self.pairing_id
    }

    pub fn controller_tailnet_id(&self) -> &TailnetNodeId {
        &self.controller_tailnet_id
    }

    pub fn companion_tailnet_id(&self) -> &TailnetNodeId {
        &self.companion_tailnet_id
    }

    pub fn companion_host_label(&self) -> &str {
        &self.companion_host_label
    }

    pub fn companion_operating_system(&self) -> OperatingSystem {
        self.companion_operating_system
    }

    pub fn controller_node_id(&self) -> NodeId {
        NodeId::from_public_key(&self.controller_key)
    }

    pub fn companion_node_id(&self) -> NodeId {
        NodeId::from_public_key(&self.companion_key)
    }

    pub fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }

    fn identity_key(&self, role: PairingRole) -> IdentityPublicKey {
        match role {
            PairingRole::Controller => self.controller_key,
            PairingRole::Companion => self.companion_key,
        }
    }

    fn signing_bytes(&self, role: PairingRole) -> Result<Vec<u8>, PairingError> {
        let mut bytes = Vec::with_capacity(256 + self.controller_tailnet_id.0.len() + self.companion_tailnet_id.0.len());
        bytes.extend_from_slice(b"OpenDive pairing transcript\0v1");
        bytes.push(match role {
            PairingRole::Controller => 1,
            PairingRole::Companion => 2,
        });
        bytes.extend_from_slice(&self.protocol_version.major.to_be_bytes());
        bytes.extend_from_slice(&self.protocol_version.minor.to_be_bytes());
        bytes.extend_from_slice(self.pairing_id.as_bytes());
        bytes.extend_from_slice(self.controller_node_id().as_bytes());
        bytes.extend_from_slice(self.controller_key.as_bytes());
        push_text(&mut bytes, self.controller_tailnet_id.as_str())?;
        bytes.extend_from_slice(&self.controller_nonce);
        bytes.extend_from_slice(self.companion_node_id().as_bytes());
        bytes.extend_from_slice(self.companion_key.as_bytes());
        push_text(&mut bytes, self.companion_tailnet_id.as_str())?;
        push_text(&mut bytes, &self.companion_host_label)?;
        bytes.push(operating_system_tag(self.companion_operating_system));
        bytes.extend_from_slice(&self.companion_nonce);
        let count = u16::try_from(self.capabilities.len()).map_err(|_| PairingError::InvalidTranscript)?;
        bytes.extend_from_slice(&count.to_be_bytes());
        for capability in &self.capabilities {
            bytes.push(match capability {
                Capability::ScreenRead => 1,
                Capability::DesktopControl => 2,
                Capability::CameraCapture => 3,
            });
        }
        Ok(bytes)
    }

    fn grant_signing_bytes(&self, capabilities: &BTreeSet<Capability>, role: PairingRole) -> Result<Vec<u8>, PairingError> {
        let mut bytes = Vec::with_capacity(512);
        bytes.extend_from_slice(b"OpenDive capability grant\0v1");
        bytes.push(match role {
            PairingRole::Controller => 1,
            PairingRole::Companion => 2,
        });
        bytes.extend_from_slice(&self.signing_bytes(PairingRole::Controller)?);
        bytes.extend_from_slice(&self.signing_bytes(PairingRole::Companion)?);
        let count = u16::try_from(capabilities.len()).map_err(|_| PairingError::InvalidTranscript)?;
        bytes.extend_from_slice(&count.to_be_bytes());
        for capability in capabilities {
            bytes.push(match capability {
                Capability::ScreenRead => 1,
                Capability::DesktopControl => 2,
                Capability::CameraCapture => 3,
            });
        }
        Ok(bytes)
    }

    pub fn verify(&self, signature: &PairingSignature) -> Result<(), PairingError> {
        if signature.signature.len() != 64 {
            return Err(PairingError::InvalidSignature);
        }
        UnparsedPublicKey::new(&ED25519, self.identity_key(signature.role).as_bytes())
            .verify(&self.signing_bytes(signature.role)?, &signature.signature)
            .map_err(|_| PairingError::InvalidSignature)
    }
}

/// The controller's exact capability grant. Both signatures bind to this grant, the complete
/// pairing transcript, both identities, and both nonces. The companion must sign only after its
/// local owner approves the exact capabilities shown by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapabilityGrant {
    transcript: PairingTranscript,
    capabilities: BTreeSet<Capability>,
    controller_signature: PairingSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityGrantWire {
    transcript: PairingTranscript,
    capabilities: BTreeSet<Capability>,
    controller_signature: PairingSignature,
}

impl<'de> Deserialize<'de> for CapabilityGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = CapabilityGrantWire::deserialize(deserializer)?;
        let grant = Self {
            transcript: wire.transcript,
            capabilities: wire.capabilities,
            controller_signature: wire.controller_signature,
        };
        grant.verify_controller().map_err(serde::de::Error::custom)?;
        Ok(grant)
    }
}

impl CapabilityGrant {
    pub fn transcript(&self) -> &PairingTranscript {
        &self.transcript
    }

    pub fn pairing_id(&self) -> PairingId {
        self.transcript.pairing_id()
    }

    pub fn controller_node_id(&self) -> NodeId {
        self.transcript.controller_node_id()
    }

    pub fn companion_node_id(&self) -> NodeId {
        self.transcript.companion_node_id()
    }

    pub fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }

    pub fn controller_signature(&self) -> &PairingSignature {
        &self.controller_signature
    }

    pub fn verify_controller(&self) -> Result<(), PairingError> {
        if self.controller_signature.role() != PairingRole::Controller || !self.capabilities.is_subset(self.transcript.capabilities()) {
            return Err(PairingError::InvalidGrant);
        }
        verify_grant_signature(&self.transcript, &self.capabilities, &self.controller_signature)
    }

    pub fn verify_companion_acknowledgement(&self, acknowledgement: &PairingSignature) -> Result<(), PairingError> {
        if acknowledgement.role() != PairingRole::Companion || !self.capabilities.is_subset(self.transcript.capabilities()) {
            return Err(PairingError::InvalidGrant);
        }
        self.verify_controller()?;
        verify_grant_signature(&self.transcript, &self.capabilities, acknowledgement)
    }
}

/// The controller's final proof that it accepted the companion's acknowledgement of the exact
/// capability grant. The companion must verify this before it displays the node as paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingCompletionReceipt {
    pairing_id: PairingId,
    controller_proof: PairingSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingCompletionReceiptWire {
    pairing_id: PairingId,
    controller_proof: PairingSignature,
}

impl PairingCompletionReceipt {
    pub fn new(pairing_id: PairingId, controller_proof: PairingSignature) -> Result<Self, PairingError> {
        if controller_proof.role() != PairingRole::Controller || controller_proof.signature.len() != 64 {
            return Err(PairingError::InvalidCompletionReceipt);
        }
        Ok(Self {
            pairing_id,
            controller_proof,
        })
    }

    pub fn pairing_id(&self) -> PairingId {
        self.pairing_id
    }

    /// Verifies that the controller signed completion for this exact grant and companion ack.
    pub fn verify_for(&self, grant: &CapabilityGrant, acknowledgement: &PairingSignature) -> Result<(), PairingError> {
        if self.pairing_id != grant.pairing_id() || self.controller_proof.role() != PairingRole::Controller {
            return Err(PairingError::InvalidCompletionReceipt);
        }
        grant.verify_companion_acknowledgement(acknowledgement)?;
        let message = completion_signing_bytes(grant, acknowledgement)?;
        UnparsedPublicKey::new(&ED25519, grant.transcript.controller_key.as_bytes())
            .verify(&message, &self.controller_proof.signature)
            .map_err(|_| PairingError::InvalidCompletionReceipt)
    }
}

impl<'de> Deserialize<'de> for PairingCompletionReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingCompletionReceiptWire::deserialize(deserializer)?;
        Self::new(wire.pairing_id, wire.controller_proof).map_err(serde::de::Error::custom)
    }
}

/// A companion request to stop a pairing after its acknowledgement may already have reached the
/// controller. It includes the exact signed grant so the controller can authenticate and resolve
/// the request even after an uncommitted offer has expired from its pending table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingCancellationRequest {
    grant: CapabilityGrant,
    acknowledgement: PairingSignature,
    companion_proof: PairingSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingCancellationRequestWire {
    grant: CapabilityGrant,
    acknowledgement: PairingSignature,
    companion_proof: PairingSignature,
}

impl PairingCancellationRequest {
    pub fn new(grant: CapabilityGrant, acknowledgement: PairingSignature, companion_proof: PairingSignature) -> Result<Self, PairingError> {
        if companion_proof.role() != PairingRole::Companion || companion_proof.signature.len() != 64 {
            return Err(PairingError::InvalidCancellationRequest);
        }
        grant.verify_companion_acknowledgement(&acknowledgement)?;
        Ok(Self {
            grant,
            acknowledgement,
            companion_proof,
        })
    }

    pub fn pairing_id(&self) -> PairingId {
        self.grant.pairing_id()
    }

    pub fn grant(&self) -> &CapabilityGrant {
        &self.grant
    }

    pub fn acknowledgement(&self) -> &PairingSignature {
        &self.acknowledgement
    }

    /// Verifies both the acknowledgement and the companion's separate, domain-bound cancellation
    /// signature for this exact grant.
    pub fn verify(&self) -> Result<(), PairingError> {
        self.grant.verify_companion_acknowledgement(&self.acknowledgement)?;
        if self.companion_proof.role() != PairingRole::Companion || self.companion_proof.signature.len() != 64 {
            return Err(PairingError::InvalidCancellationRequest);
        }
        let message = cancellation_request_signing_bytes(&self.grant, &self.acknowledgement)?;
        UnparsedPublicKey::new(&ED25519, self.grant.transcript.companion_key.as_bytes())
            .verify(&message, &self.companion_proof.signature)
            .map_err(|_| PairingError::InvalidCancellationRequest)
    }
}

impl<'de> Deserialize<'de> for PairingCancellationRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingCancellationRequestWire::deserialize(deserializer)?;
        Self::new(wire.grant, wire.acknowledgement, wire.companion_proof).map_err(serde::de::Error::custom)
    }
}

/// The controller's authenticated resolution of a pairing whose acknowledgement was already
/// signed. Only a verified terminal receipt lets the companion discard its recovery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingTerminalOutcome {
    CancelledBeforeCommit,
    ExpiredBeforeCommit,
    RevokedAfterCommit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingTerminalReceipt {
    pairing_id: PairingId,
    outcome: PairingTerminalOutcome,
    grant_digest: [u8; 32],
    acknowledgement_digest: [u8; 32],
    controller_proof: PairingSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingTerminalReceiptWire {
    pairing_id: PairingId,
    outcome: PairingTerminalOutcome,
    grant_digest: [u8; 32],
    acknowledgement_digest: [u8; 32],
    controller_proof: PairingSignature,
}

impl PairingTerminalReceipt {
    fn new(
        pairing_id: PairingId,
        outcome: PairingTerminalOutcome,
        grant_digest: [u8; 32],
        acknowledgement_digest: [u8; 32],
        controller_proof: PairingSignature,
    ) -> Result<Self, PairingError> {
        if controller_proof.role() != PairingRole::Controller || controller_proof.signature.len() != 64 {
            return Err(PairingError::InvalidTerminalReceipt);
        }
        Ok(Self {
            pairing_id,
            outcome,
            grant_digest,
            acknowledgement_digest,
            controller_proof,
        })
    }

    pub fn pairing_id(&self) -> PairingId {
        self.pairing_id
    }

    pub fn outcome(&self) -> PairingTerminalOutcome {
        self.outcome
    }

    /// Validates the terminal proof against the exact grant and companion acknowledgement held by
    /// the session. A pairing ID by itself is never sufficient to clear an in-flight acknowledgement.
    pub fn verify_for(&self, grant: &CapabilityGrant, acknowledgement: &PairingSignature) -> Result<(), PairingError> {
        if self.pairing_id != grant.pairing_id()
            || self.grant_digest != grant_digest(grant)?
            || self.acknowledgement_digest != acknowledgement_digest(acknowledgement)
            || self.controller_proof.role() != PairingRole::Controller
        {
            return Err(PairingError::InvalidTerminalReceipt);
        }
        grant.verify_companion_acknowledgement(acknowledgement)?;
        let message = terminal_receipt_signing_bytes(grant, acknowledgement, self.outcome)?;
        UnparsedPublicKey::new(&ED25519, grant.transcript.controller_key.as_bytes())
            .verify(&message, &self.controller_proof.signature)
            .map_err(|_| PairingError::InvalidTerminalReceipt)
    }
}

impl<'de> Deserialize<'de> for PairingTerminalReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingTerminalReceiptWire::deserialize(deserializer)?;
        Self::new(
            wire.pairing_id,
            wire.outcome,
            wire.grant_digest,
            wire.acknowledgement_digest,
            wire.controller_proof,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// Result of a controller acknowledgement attempt. Expiry is returned as a signed result rather
/// than an unsigned error so the companion can safely clear its retained acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingControllerOutcome {
    Accepted {
        paired: PairedNode,
        receipt: PairingCompletionReceipt,
    },
    Terminal(PairingTerminalReceipt),
}

fn completion_signing_bytes(grant: &CapabilityGrant, acknowledgement: &PairingSignature) -> Result<Vec<u8>, PairingError> {
    grant.verify_companion_acknowledgement(acknowledgement)?;
    let grant_bytes = grant.transcript.grant_signing_bytes(&grant.capabilities, PairingRole::Controller)?;
    let mut bytes =
        Vec::with_capacity(64 + grant_bytes.len() + grant.controller_signature.signature.len() + acknowledgement.signature.len());
    bytes.extend_from_slice(b"OpenDive pairing completion receipt\0v1");
    bytes.extend_from_slice(grant.pairing_id().as_bytes());
    bytes.extend_from_slice(grant.controller_node_id().as_bytes());
    bytes.extend_from_slice(grant.companion_node_id().as_bytes());
    let grant_len = u32::try_from(grant_bytes.len()).map_err(|_| PairingError::InvalidCompletionReceipt)?;
    bytes.extend_from_slice(&grant_len.to_be_bytes());
    bytes.extend_from_slice(&grant_bytes);
    bytes.extend_from_slice(&grant.controller_signature.signature);
    bytes.extend_from_slice(&acknowledgement.signature);
    Ok(bytes)
}

fn grant_digest(grant: &CapabilityGrant) -> Result<[u8; 32], PairingError> {
    grant.verify_controller()?;
    let mut bytes = grant.transcript.grant_signing_bytes(&grant.capabilities, PairingRole::Controller)?;
    bytes.extend_from_slice(&grant.controller_signature.signature);
    Ok(Sha256::digest(bytes).into())
}

fn acknowledgement_digest(acknowledgement: &PairingSignature) -> [u8; 32] {
    Sha256::digest(&acknowledgement.signature).into()
}

fn cancellation_request_signing_bytes(grant: &CapabilityGrant, acknowledgement: &PairingSignature) -> Result<Vec<u8>, PairingError> {
    grant.verify_companion_acknowledgement(acknowledgement)?;
    let mut bytes = Vec::with_capacity(128);
    bytes.extend_from_slice(b"OpenDive pairing cancellation request\0v1");
    bytes.extend_from_slice(&PROTOCOL_VERSION.major.to_be_bytes());
    bytes.extend_from_slice(&PROTOCOL_VERSION.minor.to_be_bytes());
    bytes.extend_from_slice(grant.pairing_id().as_bytes());
    bytes.extend_from_slice(grant.controller_node_id().as_bytes());
    bytes.extend_from_slice(grant.companion_node_id().as_bytes());
    bytes.extend_from_slice(&grant_digest(grant)?);
    bytes.extend_from_slice(&acknowledgement_digest(acknowledgement));
    Ok(bytes)
}

fn terminal_receipt_signing_bytes(
    grant: &CapabilityGrant,
    acknowledgement: &PairingSignature,
    outcome: PairingTerminalOutcome,
) -> Result<Vec<u8>, PairingError> {
    grant.verify_companion_acknowledgement(acknowledgement)?;
    let mut bytes = Vec::with_capacity(160);
    bytes.extend_from_slice(b"OpenDive pairing terminal receipt\0v1");
    bytes.extend_from_slice(&PROTOCOL_VERSION.major.to_be_bytes());
    bytes.extend_from_slice(&PROTOCOL_VERSION.minor.to_be_bytes());
    bytes.extend_from_slice(grant.pairing_id().as_bytes());
    bytes.extend_from_slice(grant.controller_node_id().as_bytes());
    bytes.extend_from_slice(grant.companion_node_id().as_bytes());
    bytes.extend_from_slice(&grant_digest(grant)?);
    bytes.extend_from_slice(&acknowledgement_digest(acknowledgement));
    bytes.push(match outcome {
        PairingTerminalOutcome::CancelledBeforeCommit => 1,
        PairingTerminalOutcome::ExpiredBeforeCommit => 2,
        PairingTerminalOutcome::RevokedAfterCommit => 3,
    });
    Ok(bytes)
}

fn verify_grant_signature(
    transcript: &PairingTranscript,
    capabilities: &BTreeSet<Capability>,
    signature: &PairingSignature,
) -> Result<(), PairingError> {
    if signature.signature.len() != 64 {
        return Err(PairingError::InvalidSignature);
    }
    UnparsedPublicKey::new(&ED25519, transcript.identity_key(signature.role()).as_bytes())
        .verify(
            &transcript.grant_signing_bytes(capabilities, signature.role())?,
            &signature.signature,
        )
        .map_err(|_| PairingError::InvalidSignature)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingTranscriptWire {
    pairing_id: PairingId,
    protocol_version: ProtocolVersion,
    controller_tailnet_id: TailnetNodeId,
    controller_key: IdentityPublicKey,
    controller_nonce: [u8; 32],
    companion_tailnet_id: TailnetNodeId,
    companion_key: IdentityPublicKey,
    companion_host_label: String,
    companion_operating_system: OperatingSystem,
    companion_nonce: [u8; 32],
    capabilities: BTreeSet<Capability>,
}

impl<'de> Deserialize<'de> for PairingTranscript {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingTranscriptWire::deserialize(deserializer)?;
        Self::new(
            wire.pairing_id,
            wire.protocol_version,
            wire.controller_tailnet_id,
            wire.controller_key,
            wire.controller_nonce,
            wire.companion_tailnet_id,
            wire.companion_key,
            wire.companion_host_label,
            wire.companion_operating_system,
            wire.companion_nonce,
            wire.capabilities,
        )
        .map_err(serde::de::Error::custom)
    }
}

fn operating_system_tag(operating_system: OperatingSystem) -> u8 {
    match operating_system {
        OperatingSystem::Windows => 1,
        OperatingSystem::Macos => 2,
        OperatingSystem::Linux => 3,
        OperatingSystem::Unknown => 255,
    }
}

fn push_text(bytes: &mut Vec<u8>, value: &str) -> Result<(), PairingError> {
    let length = u16::try_from(value.len()).map_err(|_| PairingError::InvalidTranscript)?;
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(value.as_bytes());
    Ok(())
}

/// A public Ed25519 signature over a pairing transcript. The role is signed too, preventing
/// reflection of one peer's proof as the other peer's proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingSignature {
    role: PairingRole,
    signature: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingSignatureWire {
    role: PairingRole,
    signature: Vec<u8>,
}

impl<'de> Deserialize<'de> for PairingSignature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingSignatureWire::deserialize(deserializer)?;
        if wire.signature.len() != 64 {
            return Err(serde::de::Error::custom("pairing signature must be 64 bytes"));
        }
        Ok(Self {
            role: wire.role,
            signature: wire.signature,
        })
    }
}

impl PairingSignature {
    pub fn role(&self) -> PairingRole {
        self.role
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
    /// Capabilities the companion owner approved before the companion signed the transcript.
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

/// A peer approved by both identities for this exact capability set. The record is in-memory only;
/// it is not persistent trust or permission to open an unauthenticated transport.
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

impl RequestId {
    pub fn random() -> Result<Self, PairingError> {
        let mut bytes = [0u8; 16];
        random_bytes(&mut bytes).map_err(|_| PairingError::RandomUnavailable)?;
        Ok(Self(bytes))
    }
}

impl RunId {
    pub fn random() -> Result<Self, PairingError> {
        let mut bytes = [0u8; 16];
        random_bytes(&mut bytes).map_err(|_| PairingError::RandomUnavailable)?;
        Ok(Self(bytes))
    }
}

impl CaptureId {
    pub fn random() -> Result<Self, PairingError> {
        let mut bytes = [0u8; 16];
        random_bytes(&mut bytes).map_err(|_| PairingError::RandomUnavailable)?;
        Ok(Self(bytes))
    }
}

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

    /// Validates the session binding before the payload reaches a desktop operation.
    pub fn validate_for(&self, node_id: NodeId, run_id: RunId) -> Result<(), WireValidationError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(WireValidationError::IncompatibleProtocol);
        }
        if self.node_id != node_id {
            return Err(WireValidationError::WrongNode);
        }
        if self.run_id != run_id {
            return Err(WireValidationError::WrongRun);
        }
        Ok(())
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

/// Read-only desktop operations available to the first remote preview slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadOnlyDesktopRequest {
    ListDisplays,
    CaptureDisplay { display_id: Option<u32>, max_width: u32 },
}

impl ReadOnlyDesktopRequest {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        if let Self::CaptureDisplay { max_width, .. } = self {
            if !(1..=MAX_REMOTE_CAPTURE_WIDTH).contains(max_width) {
                return Err(WireValidationError::InvalidCaptureWidth);
            }
        }
        Ok(())
    }
}

/// The JPEG for one remote display capture. It is kept in its source-node/run envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteCapture {
    pub capture_id: CaptureId,
    pub display: Display,
    pub frame_size: Size,
    pub jpeg: Vec<u8>,
}

impl RemoteCapture {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        let pixel_count = (self.frame_size.width as usize).checked_mul(self.frame_size.height as usize);
        if self.frame_size.width == 0
            || self.frame_size.height == 0
            || self.frame_size.width > MAX_REMOTE_CAPTURE_WIDTH
            || self.frame_size.height > MAX_REMOTE_CAPTURE_HEIGHT
            || pixel_count.is_none_or(|pixels| pixels > MAX_REMOTE_CAPTURE_PIXELS)
            || self.frame_size.width > self.display.size.width
            || self.frame_size.height > self.display.size.height
            || self.display.size.width == 0
            || self.display.size.height == 0
        {
            return Err(WireValidationError::InvalidCapture);
        }
        if self.jpeg.len() < 4
            || self.jpeg.len() > MAX_REMOTE_CAPTURE_BYTES
            || !self.jpeg.starts_with(&[0xff, 0xd8])
            || !self.jpeg.ends_with(&[0xff, 0xd9])
        {
            return Err(WireValidationError::InvalidCapture);
        }
        if jpeg_dimensions(&self.jpeg) != Some((self.frame_size.width, self.frame_size.height)) {
            return Err(WireValidationError::InvalidCapture);
        }
        Ok(())
    }
}

/// Reads dimensions from the JPEG header without decoding image data.
fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return None;
    }

    let mut offset = 2usize;
    let mut dimensions = None;
    while offset < jpeg.len() {
        if jpeg[offset] != 0xff {
            return None;
        }
        while jpeg.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *jpeg.get(offset)?;
        offset += 1;

        if marker == 0xda {
            let length_bytes: [u8; 2] = jpeg.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
            let segment_length = u16::from_be_bytes(length_bytes) as usize;
            let segment_end = offset.checked_add(segment_length)?;
            let segment = jpeg.get(offset..segment_end)?;
            let components = *segment.get(2)? as usize;
            let eoi_offset = jpeg.len().checked_sub(2)?;
            if components == 0 || components > 4 || segment_length != 6 + 2 * components || segment_end >= eoi_offset {
                return None;
            }
            return dimensions;
        }
        if marker == 0xd9 || marker == 0x00 || marker == 0xd8 {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }

        let length_bytes: [u8; 2] = jpeg.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
        let segment_length = u16::from_be_bytes(length_bytes) as usize;
        if segment_length < 2 {
            return None;
        }
        let segment_end = offset.checked_add(segment_length)?;
        let segment = jpeg.get(offset..segment_end)?;
        if is_jpeg_start_of_frame(marker) {
            if dimensions.is_some() || segment_length < 11 {
                return None;
            }
            let height = u16::from_be_bytes([segment[3], segment[4]]) as u32;
            let width = u16::from_be_bytes([segment[5], segment[6]]) as u32;
            let components = segment[7] as usize;
            if width == 0 || height == 0 || components == 0 || segment_length != 8 + 3 * components {
                return None;
            }
            dimensions = Some((width, height));
        }
        offset = segment_end;
    }
    None
}

fn is_jpeg_start_of_frame(marker: u8) -> bool {
    matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf)
}

/// Result of a read-only desktop request. Display metadata and captures are validated before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadOnlyDesktopReply {
    Displays { displays: Vec<Display> },
    Capture { capture: RemoteCapture },
}

impl ReadOnlyDesktopReply {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        match self {
            Self::Displays { displays } => {
                if displays.len() > MAX_REMOTE_DISPLAYS {
                    return Err(WireValidationError::InvalidDisplayList);
                }
                let mut ids = BTreeSet::new();
                if displays
                    .iter()
                    .any(|display| display.size.width == 0 || display.size.height == 0 || !ids.insert(display.id))
                {
                    return Err(WireValidationError::InvalidDisplayList);
                }
                Ok(())
            }
            Self::Capture { capture } => capture.validate(),
        }
    }

    pub fn validate_for_request(&self, request: &ReadOnlyDesktopRequest) -> Result<(), WireValidationError> {
        request.validate()?;
        self.validate()?;
        match (request, self) {
            (ReadOnlyDesktopRequest::ListDisplays, Self::Displays { .. }) => Ok(()),
            (ReadOnlyDesktopRequest::CaptureDisplay { display_id, max_width }, Self::Capture { capture }) => {
                if display_id.is_some_and(|id| id != capture.display.id) || capture.frame_size.width > *max_width {
                    return Err(WireValidationError::WrongDisplay);
                }
                Ok(())
            }
            _ => Err(WireValidationError::WrongResponse),
        }
    }
}

/// A reply that echoes the request and node/session binding the controller sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplyEnvelope<T> {
    pub protocol_version: ProtocolVersion,
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub run_id: RunId,
    pub payload: T,
}

impl<T> ReplyEnvelope<T> {
    pub fn for_request<P>(request: &RequestEnvelope<P>, payload: T) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id: request.request_id,
            node_id: request.node_id,
            run_id: request.run_id,
            payload,
        }
    }

    pub fn validate_for<R>(&self, request: &RequestEnvelope<R>, node_id: NodeId, run_id: RunId) -> Result<(), WireValidationError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(WireValidationError::IncompatibleProtocol);
        }
        if self.node_id != node_id || self.node_id != request.node_id {
            return Err(WireValidationError::WrongNode);
        }
        if self.run_id != run_id || self.run_id != request.run_id {
            return Err(WireValidationError::WrongRun);
        }
        if self.request_id != request.request_id {
            return Err(WireValidationError::WrongRequest);
        }
        Ok(())
    }
}

impl ReplyEnvelope<ReadOnlyDesktopReply> {
    pub fn validate_read_only_for(
        &self,
        request: &RequestEnvelope<ReadOnlyDesktopRequest>,
        node_id: NodeId,
        run_id: RunId,
    ) -> Result<(), WireValidationError> {
        request.payload.validate()?;
        self.validate_for(request, node_id, run_id)?;
        self.payload.validate_for_request(&request.payload)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum WireValidationError {
    #[error("the mesh JSON frame exceeds the supported size")]
    FrameTooLarge,
    #[error("the mesh protocol version is incompatible")]
    IncompatibleProtocol,
    #[error("the message belongs to a different node")]
    WrongNode,
    #[error("the message belongs to a different run")]
    WrongRun,
    #[error("the reply does not match the request")]
    WrongRequest,
    #[error("the capture width is outside the supported range")]
    InvalidCaptureWidth,
    #[error("the display list is too large or contains invalid entries")]
    InvalidDisplayList,
    #[error("the captured frame is invalid or too large")]
    InvalidCapture,
    #[error("the reply kind does not match the request")]
    WrongResponse,
    #[error("the reply contains a different display than requested")]
    WrongDisplay,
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
    controller_tailnet_id: TailnetNodeId,
    controller_key: IdentityPublicKey,
    controller_nonce: [u8; 32],
    expires_at: Instant,
    code: PairingCode,
}

impl PairingOffer {
    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn controller_tailnet_id(&self) -> &TailnetNodeId {
        &self.controller_tailnet_id
    }

    pub fn controller_key(&self) -> IdentityPublicKey {
        self.controller_key
    }

    pub fn controller_nonce(&self) -> &[u8; 32] {
        &self.controller_nonce
    }

    pub fn code_for_local_display(&self) -> String {
        self.code.expose_for_local_display()
    }
}

/// Public information sent by a controller to begin one pairing attempt.
///
/// The one-time code is intentionally absent. The controller shows that code locally, and the
/// companion returns it only after its owner has reviewed and approved the incoming request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingChallenge {
    pairing_id: PairingId,
    protocol_version: ProtocolVersion,
    controller_tailnet_id: TailnetNodeId,
    controller_key: IdentityPublicKey,
    controller_nonce: [u8; 32],
    companion_tailnet_id: TailnetNodeId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingChallengeWire {
    pairing_id: PairingId,
    protocol_version: ProtocolVersion,
    controller_tailnet_id: TailnetNodeId,
    controller_key: IdentityPublicKey,
    controller_nonce: [u8; 32],
    companion_tailnet_id: TailnetNodeId,
}

impl PairingChallenge {
    pub fn new(
        pairing_id: PairingId,
        protocol_version: ProtocolVersion,
        controller_tailnet_id: TailnetNodeId,
        controller_key: IdentityPublicKey,
        controller_nonce: [u8; 32],
        companion_tailnet_id: TailnetNodeId,
    ) -> Result<Self, PairingError> {
        if protocol_version != PROTOCOL_VERSION || controller_nonce == [0; 32] || controller_tailnet_id == companion_tailnet_id {
            return Err(PairingError::InvalidTranscript);
        }
        Ok(Self {
            pairing_id,
            protocol_version,
            controller_tailnet_id,
            controller_key,
            controller_nonce,
            companion_tailnet_id,
        })
    }

    /// Copies only public challenge fields from a locally created offer. The offer's code is not
    /// read or serialized by this method.
    pub fn from_offer(offer: &PairingOffer) -> Self {
        Self {
            pairing_id: offer.id,
            protocol_version: PROTOCOL_VERSION,
            controller_tailnet_id: offer.controller_tailnet_id().clone(),
            controller_key: offer.controller_key(),
            controller_nonce: *offer.controller_nonce(),
            companion_tailnet_id: offer.candidate.tailnet_id.clone(),
        }
    }

    pub fn pairing_id(&self) -> PairingId {
        self.pairing_id
    }

    pub fn protocol_version(&self) -> ProtocolVersion {
        self.protocol_version
    }

    pub fn controller_tailnet_id(&self) -> &TailnetNodeId {
        &self.controller_tailnet_id
    }

    pub fn controller_key(&self) -> IdentityPublicKey {
        self.controller_key
    }

    pub fn controller_nonce(&self) -> &[u8; 32] {
        &self.controller_nonce
    }

    pub fn companion_tailnet_id(&self) -> &TailnetNodeId {
        &self.companion_tailnet_id
    }
}

impl<'de> Deserialize<'de> for PairingChallenge {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PairingChallengeWire::deserialize(deserializer)?;
        Self::new(
            wire.pairing_id,
            wire.protocol_version,
            wire.controller_tailnet_id,
            wire.controller_key,
            wire.controller_nonce,
            wire.companion_tailnet_id,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// A locally entered pairing code carried only in the companion's response to a challenge.
///
/// Input accepts the same alphabet, optional separators, and case normalization as the pairing
/// manager, but stores and serializes the canonical sixteen-character code. Debug output never
/// reveals it, and the backing bytes are cleared when this value is dropped. Its serialized form
/// is the code itself; any frame containing it is secret and must never be logged.
pub struct EnteredPairingCode([u8; PAIRING_CODE_CHARS]);

impl EnteredPairingCode {
    pub fn new(value: &str) -> Result<Self, TypeError> {
        normalize_pairing_code(value).map(Self).ok_or(TypeError::InvalidPairingCode)
    }

    /// Exposes the canonical code for the controller's constant-time attempt check.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("validated pairing code is ASCII")
    }
}

impl fmt::Debug for EnteredPairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnteredPairingCode([REDACTED])")
    }
}

impl Serialize for EnteredPairingCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EnteredPairingCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = String::deserialize(deserializer)?;
        let result = Self::new(&value);
        value.zeroize();
        result.map_err(serde::de::Error::custom)
    }
}

impl Drop for EnteredPairingCode {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// The companion's proof and locally entered code for one challenge.
///
/// The controller reconstructs the transcript from its pending offer and these public peer
/// fields, then verifies the signature and checks `entered_code` with `PairingManager::attempt`.
/// Serialized response bytes contain the one-time code and must never be logged or retained in
/// diagnostics. Zeroizing the parsed code and deserializer string does not clear serialized frame
/// copies held by the caller or transport.
#[derive(Debug, Serialize)]
pub struct CompanionPairingResponse {
    pairing_id: PairingId,
    peer: PairingPeer,
    companion_nonce: [u8; 32],
    companion_proof: PairingSignature,
    entered_code: EnteredPairingCode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanionPairingResponseWire {
    pairing_id: PairingId,
    peer: PairingPeer,
    companion_nonce: [u8; 32],
    companion_proof: PairingSignature,
    entered_code: EnteredPairingCode,
}

impl CompanionPairingResponse {
    pub fn new(
        pairing_id: PairingId,
        peer: PairingPeer,
        companion_nonce: [u8; 32],
        companion_proof: PairingSignature,
        entered_code: EnteredPairingCode,
    ) -> Result<Self, PairingError> {
        peer.validate().map_err(|_| PairingError::InvalidPeerMetadata)?;
        if companion_nonce == [0; 32] {
            return Err(PairingError::InvalidTranscript);
        }
        if companion_proof.role() != PairingRole::Companion {
            return Err(PairingError::InvalidSignature);
        }
        Ok(Self {
            pairing_id,
            peer,
            companion_nonce,
            companion_proof,
            entered_code,
        })
    }

    pub fn pairing_id(&self) -> PairingId {
        self.pairing_id
    }

    pub fn peer(&self) -> &PairingPeer {
        &self.peer
    }

    pub fn companion_nonce(&self) -> &[u8; 32] {
        &self.companion_nonce
    }

    pub fn companion_proof(&self) -> &PairingSignature {
        &self.companion_proof
    }

    pub fn entered_code(&self) -> &EnteredPairingCode {
        &self.entered_code
    }
}

impl<'de> Deserialize<'de> for CompanionPairingResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = CompanionPairingResponseWire::deserialize(deserializer)?;
        Self::new(
            wire.pairing_id,
            wire.peer,
            wire.companion_nonce,
            wire.companion_proof,
            wire.entered_code,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// Local state for one companion-side pairing attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompanionPairingState {
    AwaitingLocalConsent,
    AwaitingControllerGrant,
    AwaitingGrantApproval,
    /// The companion signed its acknowledgement; the controller has not necessarily received it.
    AcknowledgementSent,
    /// Local use is blocked while the signed cancellation request awaits the controller.
    CancellationRequested,
    /// The companion verified the controller's final signed receipt for the exact grant.
    Paired,
    Declined,
    Cancelled,
    Expired,
}

/// In-memory companion side of one pairing attempt.
///
/// The supplied socket and local Tailscale IDs are caller assertions; this type does not resolve
/// either identity. Production callers must derive the controller ID with `tailscale whois` for
/// the actual connected socket's `peer_addr()`, and derive the companion ID from local Tailscale
/// status rather than from challenge metadata. The listener must also deduplicate challenge IDs
/// and controller nonces and rate-limit admissions before constructing sessions.
///
/// The caller supplies a local monotonic expiry deadline no more than
/// [`DEFAULT_PAIRING_LIFETIME`] into the future; no remote wall-clock value is trusted. This
/// slice reports exactly `ScreenRead` and rejects grants with any other capability set. No
/// signature is produced until the corresponding explicit local-consent method is called.
pub struct CompanionPairingSession {
    challenge: PairingChallenge,
    observed_socket_tailnet_id: TailnetNodeId,
    local_tailnet_id: TailnetNodeId,
    identity: IdentityKeyPair,
    host_label: String,
    operating_system: OperatingSystem,
    expires_at: Instant,
    completion_expires_at: Option<Instant>,
    state: CompanionPairingState,
    transcript: Option<PairingTranscript>,
    grant: Option<CapabilityGrant>,
    acknowledgement: Option<PairingSignature>,
    cancellation_request: Option<PairingCancellationRequest>,
}

impl fmt::Debug for CompanionPairingSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanionPairingSession")
            .field("pairing_id", &self.challenge.pairing_id())
            .field("observed_socket_tailnet_id", &self.observed_socket_tailnet_id)
            .field("local_tailnet_id", &self.local_tailnet_id)
            .field("identity", &self.identity)
            .field("expires_at", &self.expires_at)
            .field("state", &self.state)
            .finish()
    }
}

impl CompanionPairingSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        challenge: PairingChallenge,
        observed_socket_tailnet_id: TailnetNodeId,
        local_tailnet_id: TailnetNodeId,
        identity: IdentityKeyPair,
        host_label: String,
        operating_system: OperatingSystem,
        expires_at: Instant,
        now: Instant,
    ) -> Result<Self, PairingError> {
        if challenge.protocol_version() != PROTOCOL_VERSION {
            return Err(PairingError::IncompatibleProtocol {
                peer: challenge.protocol_version(),
                local: PROTOCOL_VERSION,
            });
        }
        if now >= expires_at {
            return Err(PairingError::Expired);
        }
        let lifetime = expires_at.checked_duration_since(now).ok_or(PairingError::Expired)?;
        if lifetime > DEFAULT_PAIRING_LIFETIME {
            return Err(PairingError::CompanionLifetimeTooLong);
        }
        if challenge.controller_tailnet_id() != &observed_socket_tailnet_id {
            return Err(PairingError::SocketIdentityMismatch);
        }
        if challenge.companion_tailnet_id() != &local_tailnet_id {
            return Err(PairingError::WrongCandidate);
        }
        if NodeId::from_public_key(&challenge.controller_key()) == identity.node_id() {
            return Err(PairingError::SelfPairing);
        }
        if !valid_label(&host_label) {
            return Err(PairingError::InvalidPeerMetadata);
        }
        Ok(Self {
            challenge,
            observed_socket_tailnet_id,
            local_tailnet_id,
            identity,
            host_label,
            operating_system,
            expires_at,
            completion_expires_at: None,
            state: CompanionPairingState::AwaitingLocalConsent,
            transcript: None,
            grant: None,
            acknowledgement: None,
            cancellation_request: None,
        })
    }

    pub fn state(&self) -> CompanionPairingState {
        self.state
    }

    /// Returns the exact acknowledgement that should be resent while the controller's final
    /// completion receipt is missing. The controller may replay its receipt after an interrupted
    /// socket write, so retries must use the original signed acknowledgement.
    pub fn acknowledgement_for_retry(&self) -> Option<&PairingSignature> {
        if self.state == CompanionPairingState::AcknowledgementSent {
            self.acknowledgement.as_ref()
        } else {
            None
        }
    }

    /// Refreshes the local deadline and returns the visible state, transitioning live sessions to
    /// [`CompanionPairingState::Expired`] when their deadline has passed.
    pub fn refresh_state(&mut self, now: Instant) -> CompanionPairingState {
        if matches!(
            self.state,
            CompanionPairingState::Paired
                | CompanionPairingState::Declined
                | CompanionPairingState::Cancelled
                | CompanionPairingState::Expired
        ) {
            return self.state;
        }
        let deadline = match self.state {
            CompanionPairingState::AwaitingGrantApproval => self.completion_expires_at.unwrap_or(self.expires_at),
            // After the companion has approved and signed the grant, the controller may already
            // have committed the node while every receipt write is lost. Keep the exact grant
            // and acknowledgement retryable until the controller receipt arrives.
            CompanionPairingState::AcknowledgementSent => return self.state,
            CompanionPairingState::CancellationRequested => return self.state,
            CompanionPairingState::AwaitingLocalConsent | CompanionPairingState::AwaitingControllerGrant => self.expires_at,
            CompanionPairingState::Paired
            | CompanionPairingState::Declined
            | CompanionPairingState::Cancelled
            | CompanionPairingState::Expired => {
                unreachable!()
            }
        };
        if now >= deadline {
            self.transcript = None;
            self.grant = None;
            self.acknowledgement = None;
            self.cancellation_request = None;
            self.state = CompanionPairingState::Expired;
        }
        self.state
    }

    /// Records the companion owner's first consent to report exactly `ScreenRead` and signs the
    /// challenge. This is the only method that creates the companion's initial transcript proof.
    pub fn approve_screen_read(
        &mut self,
        entered_code: EnteredPairingCode,
        now: Instant,
    ) -> Result<CompanionPairingResponse, PairingError> {
        self.ensure_live(now)?;
        if self.state != CompanionPairingState::AwaitingLocalConsent {
            return Err(PairingError::CompanionConsentNotPending);
        }

        let capabilities: BTreeSet<_> = [Capability::ScreenRead].into_iter().collect();
        let peer = PairingPeer {
            identity_key: self.identity.public_key(),
            tailnet_id: self.local_tailnet_id.clone(),
            host_label: self.host_label.clone(),
            operating_system: self.operating_system,
            reported_capabilities: capabilities.clone(),
            protocol_version: PROTOCOL_VERSION,
        };
        let mut companion_nonce = [0u8; 32];
        loop {
            random_bytes(&mut companion_nonce).map_err(|_| PairingError::RandomUnavailable)?;
            if companion_nonce != [0; 32] && companion_nonce != *self.challenge.controller_nonce() {
                break;
            }
        }
        let transcript = PairingTranscript::new(
            self.challenge.pairing_id(),
            PROTOCOL_VERSION,
            self.challenge.controller_tailnet_id().clone(),
            self.challenge.controller_key(),
            *self.challenge.controller_nonce(),
            self.local_tailnet_id.clone(),
            self.identity.public_key(),
            self.host_label.clone(),
            self.operating_system,
            companion_nonce,
            capabilities,
        )?;
        let companion_proof = self.identity.sign_transcript(&transcript, PairingRole::Companion)?;
        let response = CompanionPairingResponse::new(self.challenge.pairing_id(), peer, companion_nonce, companion_proof, entered_code)?;
        self.transcript = Some(transcript);
        self.state = CompanionPairingState::AwaitingControllerGrant;
        Ok(response)
    }

    /// Verifies the controller signature and exact transcript before exposing a grant for local
    /// review. This first consent does not sign the companion acknowledgement.
    pub fn receive_controller_grant(&mut self, grant: CapabilityGrant, now: Instant) -> Result<&CapabilityGrant, PairingError> {
        self.ensure_live(now)?;
        if self.state != CompanionPairingState::AwaitingControllerGrant {
            return Err(PairingError::CompanionGrantNotPending);
        }
        grant.verify_controller()?;
        let transcript = self.transcript.as_ref().ok_or(PairingError::CompanionGrantNotPending)?;
        if grant.pairing_id() != self.challenge.pairing_id()
            || grant.transcript() != transcript
            || grant.companion_node_id() != self.identity.node_id()
            || grant.controller_node_id() != NodeId::from_public_key(&self.challenge.controller_key())
            || grant.capabilities() != transcript.capabilities()
        {
            return Err(PairingError::InvalidGrant);
        }
        // This is only a local review deadline. It is not compared across machines and cannot
        // clear a signed acknowledgement; after acknowledgement, only a controller receipt does.
        let completion_expires_at = self
            .expires_at
            .checked_add(DEFAULT_PAIRING_COMPLETION_WINDOW)
            .ok_or(PairingError::PairingLifetimeOutOfRange)?;
        self.grant = Some(grant);
        self.completion_expires_at = Some(completion_expires_at);
        self.state = CompanionPairingState::AwaitingGrantApproval;
        Ok(self.grant.as_ref().expect("grant stored before review"))
    }

    /// Signs the controller grant only after the companion owner explicitly approves its exact
    /// contents in the local review UI.
    pub fn approve_grant(&mut self, now: Instant) -> Result<PairingSignature, PairingError> {
        self.ensure_live(now)?;
        if self.state != CompanionPairingState::AwaitingGrantApproval {
            return Err(PairingError::CompanionGrantNotPending);
        }
        let grant = self.grant.as_ref().ok_or(PairingError::CompanionGrantNotPending)?;
        let acknowledgement = self.identity.sign_grant(grant, PairingRole::Companion)?;
        self.acknowledgement = Some(acknowledgement.clone());
        self.cancellation_request = None;
        self.state = CompanionPairingState::AcknowledgementSent;
        Ok(acknowledgement)
    }

    /// Requests cancellation after acknowledgement. This immediately blocks local remote use but
    /// retains the grant and acknowledgement until a controller-signed terminal receipt arrives.
    /// Calling it again returns the same request so transport retries are idempotent.
    pub fn request_cancellation(&mut self) -> Result<&PairingCancellationRequest, PairingError> {
        if self.state == CompanionPairingState::CancellationRequested {
            return self.cancellation_request.as_ref().ok_or(PairingError::InvalidCancellationRequest);
        }
        if !matches!(
            self.state,
            CompanionPairingState::AcknowledgementSent | CompanionPairingState::Paired
        ) {
            return Err(PairingError::CompanionSessionClosed);
        }
        let grant = self.grant.as_ref().ok_or(PairingError::InvalidCancellationRequest)?;
        let acknowledgement = self.acknowledgement.as_ref().ok_or(PairingError::InvalidCancellationRequest)?;
        let request = self.identity.sign_cancellation_request(grant, acknowledgement)?;
        self.cancellation_request = Some(request);
        self.state = CompanionPairingState::CancellationRequested;
        self.cancellation_request.as_ref().ok_or(PairingError::InvalidCancellationRequest)
    }

    pub fn cancellation_request_for_retry(&self) -> Option<&PairingCancellationRequest> {
        if self.state == CompanionPairingState::CancellationRequested {
            self.cancellation_request.as_ref()
        } else {
            None
        }
    }

    /// Accepts the controller's final receipt only after validating the exact grant and signed
    /// acknowledgement retained by this companion session. Once local grant approval has been
    /// signed, the exact acknowledgement remains retryable until the controller's receipt arrives.
    /// The controller may replay that receipt while the node remains authorized. A receipt only
    /// records pairing; remote sessions must separately check current controller-side authorization.
    pub fn confirm_controller_completion(&mut self, receipt: &PairingCompletionReceipt) -> Result<(), PairingError> {
        if !matches!(
            self.state,
            CompanionPairingState::AcknowledgementSent | CompanionPairingState::CancellationRequested
        ) {
            return Err(PairingError::InvalidCompletionReceipt);
        }
        let grant = self.grant.as_ref().ok_or(PairingError::InvalidCompletionReceipt)?;
        let acknowledgement = self.acknowledgement.as_ref().ok_or(PairingError::InvalidCompletionReceipt)?;
        receipt.verify_for(grant, acknowledgement)?;
        if self.state == CompanionPairingState::CancellationRequested {
            return Err(PairingError::CompanionCancellationPending);
        }
        self.state = CompanionPairingState::Paired;
        Ok(())
    }

    /// Clears retained recovery state only after verifying the controller's signed decision for
    /// the exact grant and acknowledgement.
    pub fn confirm_controller_terminal(&mut self, receipt: &PairingTerminalReceipt) -> Result<(), PairingError> {
        if !matches!(
            self.state,
            CompanionPairingState::AcknowledgementSent | CompanionPairingState::CancellationRequested
        ) {
            return Err(PairingError::InvalidTerminalReceipt);
        }
        let grant = self.grant.as_ref().ok_or(PairingError::InvalidTerminalReceipt)?;
        let acknowledgement = self.acknowledgement.as_ref().ok_or(PairingError::InvalidTerminalReceipt)?;
        receipt.verify_for(grant, acknowledgement)?;
        self.transcript = None;
        self.grant = None;
        self.acknowledgement = None;
        self.cancellation_request = None;
        self.state = match receipt.outcome() {
            PairingTerminalOutcome::ExpiredBeforeCommit => CompanionPairingState::Expired,
            PairingTerminalOutcome::CancelledBeforeCommit | PairingTerminalOutcome::RevokedAfterCommit => CompanionPairingState::Cancelled,
        };
        Ok(())
    }

    /// Declines the pairing or grant review and permanently closes this in-memory session.
    pub fn decline(&mut self, now: Instant) -> Result<(), PairingError> {
        self.ensure_live(now)?;
        self.transcript = None;
        self.grant = None;
        self.state = CompanionPairingState::Declined;
        Ok(())
    }

    fn ensure_live(&mut self, now: Instant) -> Result<(), PairingError> {
        if matches!(
            self.state,
            CompanionPairingState::AcknowledgementSent
                | CompanionPairingState::CancellationRequested
                | CompanionPairingState::Paired
                | CompanionPairingState::Declined
                | CompanionPairingState::Cancelled
                | CompanionPairingState::Expired
        ) {
            return Err(PairingError::CompanionSessionClosed);
        }
        let deadline = if self.state == CompanionPairingState::AwaitingGrantApproval {
            self.completion_expires_at.unwrap_or(self.expires_at)
        } else {
            self.expires_at
        };
        if now >= deadline {
            self.refresh_state(now);
            return Err(PairingError::Expired);
        }
        Ok(())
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
    controller_nonce: [u8; 32],
    expires_at: Instant,
    completion_expires_at: Option<Instant>,
    code_digest: SecretDigest,
    attempts: u8,
    peer: Option<PairingPeer>,
    transcript: Option<PairingTranscript>,
    grant: Option<CapabilityGrant>,
}

/// Controller state used to replay a completion receipt after a socket write or companion process
/// is interrupted. It contains only public signatures and node metadata, and is kept while the
/// paired node remains authorized. Revoking the node removes this replay state.
#[derive(Clone)]
struct CompletedPairing {
    paired: PairedNode,
    grant: CapabilityGrant,
    acknowledgement: PairingSignature,
    receipt: PairingCompletionReceipt,
}

struct TerminalPairing {
    grant: CapabilityGrant,
    acknowledgement: PairingSignature,
    receipt: PairingTerminalReceipt,
    expires_at: Instant,
}

/// Retains a known pre-commit decision until a late acknowledgement can receive a signed result.
/// No acknowledgement is stored here because it may not have reached the controller yet.
struct DeferredTerminal {
    grant: CapabilityGrant,
    outcome: PairingTerminalOutcome,
    expires_at: Instant,
}

/// A peer whose Ed25519 transcript proof passed verification after the transport asserted a
/// Tailscale `whois` result for the actual socket. It cannot be constructed from serialized
/// metadata. It does not prove that this crate obtained or verified the `whois` result.
pub struct SignedCompanionProof {
    offer_id: PairingId,
    observed_tailnet_id: TailnetNodeId,
    peer: PairingPeer,
    transcript: PairingTranscript,
    companion_proof: PairingSignature,
}

impl fmt::Debug for SignedCompanionProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedCompanionProof")
            .field("offer_id", &self.offer_id)
            .field("observed_tailnet_id", &self.observed_tailnet_id)
            .field("node_id", &self.peer.node_id())
            .field("transcript", &self.transcript)
            .field("companion_proof", &"[REDACTED]")
            .finish()
    }
}

struct SecretDigest([u8; 32]);

impl Drop for SecretDigest {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// In-memory pairing state. It does not contain or persist private identity keys.
pub struct PairingManager {
    identity: IdentityKeyPair,
    local_tailnet_id: TailnetNodeId,
    policy: PairingPolicy,
    pending: HashMap<PairingId, PendingPairing>,
    deferred_terminals: HashMap<PairingId, DeferredTerminal>,
    completed: HashMap<PairingId, CompletedPairing>,
    terminals: HashMap<PairingId, TerminalPairing>,
    paired: HashMap<NodeId, PairedNode>,
    revoked: HashSet<NodeId>,
}

impl fmt::Debug for PairingManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingManager")
            .field("pending_offers", &self.pending.len())
            .field("deferred_terminals", &self.deferred_terminals.len())
            .field("replayable_completions", &self.completed.len())
            .field("paired_nodes", &self.paired.len())
            .field("revoked_nodes", &self.revoked.len())
            .field("identity", &self.identity.public_key())
            .field("local_tailnet_id", &self.local_tailnet_id)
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
    InvalidCode {
        attempts_remaining: u8,
    },
    /// A locally valid code. The controller still needs to approve capabilities and verify the
    /// companion's signed acknowledgement of the exact grant before pairing completes.
    AwaitingApproval {
        node_id: NodeId,
        transcript: PairingTranscript,
        controller_proof: PairingSignature,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TypeError {
    #[error("the Tailscale node id is empty, too long, or contains a control character")]
    InvalidTailnetNodeId,
    #[error("the host label is empty, too long, or contains a control character")]
    InvalidHostLabel,
    #[error("the pairing code has an invalid alphabet or length")]
    InvalidPairingCode,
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
    #[error("identity key material is invalid")]
    InvalidIdentityKey,
    #[error("the pairing transcript is invalid or does not match this offer")]
    InvalidTranscript,
    #[error("the peer signature did not authenticate the pairing transcript")]
    InvalidSignature,
    #[error("too many pairing exchanges or replayable completion receipts are still live")]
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
    #[error("the socket's authenticated Tailscale identity does not match the selected candidate")]
    SocketIdentityMismatch,
    #[error("a computer cannot be paired with itself")]
    SelfPairing,
    #[error("pairing code was already verified")]
    AlreadyVerified,
    #[error("pairing completion was already recorded with a different acknowledgement")]
    CompletionAcknowledgementMismatch,
    #[error("pairing offer has no verified peer awaiting approval")]
    NotAwaitingApproval,
    #[error("the peer is already paired")]
    AlreadyPaired,
    #[error("a requested capability was not reported by the authenticated peer")]
    UnsupportedCapability,
    #[error("the companion acknowledgement does not match the approved capability grant")]
    InvalidGrant,
    #[error("the controller completion receipt does not match the approved grant and companion acknowledgement")]
    InvalidCompletionReceipt,
    #[error("the controller terminal receipt does not match the approved grant and companion acknowledgement")]
    InvalidTerminalReceipt,
    #[error("the companion cancellation request does not authenticate the exact grant acknowledgement")]
    InvalidCancellationRequest,
    #[error("the capability grant was already issued for this offer")]
    GrantAlreadyIssued,
    #[error("the companion has not acknowledged the capability grant")]
    GrantNotAcknowledged,
    #[error("the companion pairing session is not awaiting local consent")]
    CompanionConsentNotPending,
    #[error("the companion pairing session has no grant ready for local approval")]
    CompanionGrantNotPending,
    #[error("the companion pairing session has already ended")]
    CompanionSessionClosed,
    #[error("the companion cancellation request is pending a signed controller result")]
    CompanionCancellationPending,
    #[error("the companion pairing session lifetime exceeds the local maximum")]
    CompanionLifetimeTooLong,
    #[error("peer protocol {peer:?} is incompatible with local protocol {local:?}")]
    IncompatibleProtocol { peer: ProtocolVersion, local: ProtocolVersion },
    #[error("the pairing lifetime cannot be represented by the monotonic clock")]
    PairingLifetimeOutOfRange,
}

impl PairingManager {
    /// `local_tailnet_id` must be the Tailscale machine ID reported by this computer's local
    /// `tailscale status --json`, not a DNS name or discovery label.
    pub fn new(identity: IdentityKeyPair, local_tailnet_id: TailnetNodeId, policy: PairingPolicy) -> Self {
        Self {
            identity,
            local_tailnet_id,
            policy,
            pending: HashMap::new(),
            deferred_terminals: HashMap::new(),
            completed: HashMap::new(),
            terminals: HashMap::new(),
            paired: HashMap::new(),
            revoked: HashSet::new(),
        }
    }

    pub fn create_offer(&mut self, candidate: Candidate, now: Instant) -> Result<PairingOffer, PairingError> {
        candidate.validate().map_err(|_| PairingError::InvalidCandidate)?;
        if candidate.tailnet_id == self.local_tailnet_id {
            return Err(PairingError::SelfPairing);
        }
        if candidate.reachability != Reachability::Online {
            return Err(PairingError::CandidateOffline);
        }
        self.expire(now);
        if self.pending.len() >= self.policy.max_pending_offers
            || self.pending.len() + self.deferred_terminals.len() + self.completed.len() + self.terminals.len()
                >= MAX_REPLAYABLE_PAIRING_RECORDS
        {
            return Err(PairingError::TooManyPendingOffers);
        }
        let mut id_bytes = [0u8; 16];
        loop {
            random_bytes(&mut id_bytes).map_err(|_| PairingError::RandomUnavailable)?;
            let id = PairingId(id_bytes);
            if !self.pending.contains_key(&id)
                && !self.deferred_terminals.contains_key(&id)
                && !self.completed.contains_key(&id)
                && !self.terminals.contains_key(&id)
            {
                let code = PairingCode::generate()?;
                let mut controller_nonce = [0u8; 32];
                random_bytes(&mut controller_nonce).map_err(|_| PairingError::RandomUnavailable)?;
                let expires_at = now
                    .checked_add(self.policy.lifetime)
                    .ok_or(PairingError::PairingLifetimeOutOfRange)?;
                self.pending.insert(
                    id,
                    PendingPairing {
                        candidate: candidate.clone(),
                        controller_nonce,
                        expires_at,
                        completion_expires_at: None,
                        code_digest: SecretDigest(code.digest()),
                        attempts: 0,
                        peer: None,
                        transcript: None,
                        grant: None,
                    },
                );
                return Ok(PairingOffer {
                    id,
                    candidate,
                    controller_tailnet_id: self.local_tailnet_id.clone(),
                    controller_key: self.identity.public_key(),
                    controller_nonce,
                    expires_at,
                    code,
                });
            }
        }
    }

    /// Verifies a companion proof for this pending offer. The transport must obtain
    /// `whois_tailnet_id` by running `tailscale whois` against the actual accepted socket peer
    /// address. This method compares that caller-provided evidence to the selected candidate; it
    /// cannot verify socket addresses or execute `whois` itself.
    pub fn authenticate_peer_after_whois(
        &self,
        offer_id: PairingId,
        candidate_id: &TailnetNodeId,
        whois_tailnet_id: &TailnetNodeId,
        peer: PairingPeer,
        companion_nonce: [u8; 32],
        companion_proof: PairingSignature,
        now: Instant,
    ) -> Result<SignedCompanionProof, PairingError> {
        peer.validate().map_err(|_| PairingError::InvalidPeerMetadata)?;
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if now >= pending.expires_at {
            return Err(PairingError::Expired);
        }
        if &pending.candidate.tailnet_id != candidate_id || &peer.tailnet_id != candidate_id {
            return Err(PairingError::WrongCandidate);
        }
        if whois_tailnet_id != candidate_id {
            return Err(PairingError::SocketIdentityMismatch);
        }
        if peer.protocol_version != PROTOCOL_VERSION {
            return Err(PairingError::IncompatibleProtocol {
                peer: peer.protocol_version,
                local: PROTOCOL_VERSION,
            });
        }
        if companion_proof.role() != PairingRole::Companion {
            return Err(PairingError::InvalidSignature);
        }
        let transcript = PairingTranscript::new(
            offer_id,
            peer.protocol_version,
            self.local_tailnet_id.clone(),
            self.identity.public_key(),
            pending.controller_nonce,
            peer.tailnet_id.clone(),
            peer.identity_key,
            peer.host_label.clone(),
            peer.operating_system,
            companion_nonce,
            peer.reported_capabilities.clone(),
        )?;
        transcript.verify(&companion_proof)?;
        Ok(SignedCompanionProof {
            offer_id,
            observed_tailnet_id: whois_tailnet_id.clone(),
            peer,
            transcript,
            companion_proof,
        })
    }

    /// Checks a code for a peer returned by [`Self::authenticate_peer_after_whois`]. Invalid attempts are
    /// counted per offer and candidate. A controller signature is returned only after the code
    /// matches, so an invalid code cannot be used to obtain proof of controller-key possession.
    pub fn attempt(
        &mut self,
        offer_id: PairingId,
        candidate_id: &TailnetNodeId,
        presented_code: &str,
        authenticated: SignedCompanionProof,
        now: Instant,
    ) -> Result<PairingAttempt, PairingError> {
        if authenticated.offer_id != offer_id || &authenticated.observed_tailnet_id != candidate_id {
            return Err(PairingError::WrongCandidate);
        }
        let peer = authenticated.peer;
        peer.validate().map_err(|_| PairingError::InvalidPeerMetadata)?;
        let pending = self.pending.get_mut(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if now >= pending.expires_at {
            self.pending.remove(&offer_id);
            return Err(PairingError::Expired);
        }
        if &pending.candidate.tailnet_id != candidate_id
            || &peer.tailnet_id != candidate_id
            || authenticated.transcript.pairing_id() != offer_id
            || authenticated.transcript.controller_tailnet_id() != &self.local_tailnet_id
            || authenticated.transcript.controller_node_id() != self.identity.node_id()
            || authenticated.transcript.companion_node_id() != peer.node_id()
            || authenticated.transcript.companion_tailnet_id() != candidate_id
            || authenticated.transcript.companion_host_label() != peer.host_label
            || authenticated.transcript.companion_operating_system() != peer.operating_system
            || authenticated.transcript.capabilities() != &peer.reported_capabilities
            || authenticated.transcript.controller_nonce != pending.controller_nonce
        {
            return Err(PairingError::WrongCandidate);
        }
        authenticated.transcript.verify(&authenticated.companion_proof)?;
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
        let transcript = authenticated.transcript;
        let controller_proof = self.identity.sign_transcript(&transcript, PairingRole::Controller)?;
        pending.peer = Some(peer);
        pending.transcript = Some(transcript.clone());
        Ok(PairingAttempt::AwaitingApproval {
            node_id,
            transcript,
            controller_proof,
        })
    }

    /// Locally approves exact capabilities and returns a controller-signed grant. The peer is not
    /// added to the paired set until [`Self::acknowledge_grant_with_receipt`] verifies the companion signature.
    pub fn approve(
        &mut self,
        offer_id: PairingId,
        granted_capabilities: BTreeSet<Capability>,
        now: Instant,
    ) -> Result<CapabilityGrant, PairingError> {
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        let deadline = pending.completion_expires_at.unwrap_or(pending.expires_at);
        if now >= deadline {
            self.pending.remove(&offer_id);
            return Err(PairingError::Expired);
        }
        if pending.grant.is_some() {
            return Err(PairingError::GrantAlreadyIssued);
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
        let transcript = pending.transcript.clone().ok_or(PairingError::NotAwaitingApproval)?;
        let controller_signature = self.identity.sign_grant(
            &CapabilityGrant {
                transcript: transcript.clone(),
                capabilities: granted_capabilities.clone(),
                controller_signature: PairingSignature {
                    role: PairingRole::Controller,
                    signature: Vec::new(),
                },
            },
            PairingRole::Controller,
        )?;
        let grant = CapabilityGrant {
            transcript,
            capabilities: granted_capabilities,
            controller_signature,
        };
        // The controller's monotonic deadline is authoritative. Extending from the original
        // offer expiry gives a grant delivered near that expiry the full completion window.
        let completion_expires_at = pending
            .expires_at
            .checked_add(DEFAULT_PAIRING_COMPLETION_WINDOW)
            .ok_or(PairingError::PairingLifetimeOutOfRange)?;
        let pending = self.pending.get_mut(&offer_id).ok_or(PairingError::UnknownOffer)?;
        pending.grant = Some(grant.clone());
        pending.completion_expires_at = Some(completion_expires_at);
        Ok(grant)
    }

    /// Verifies the companion's exact grant acknowledgement, records the paired node, and returns
    /// a controller-signed receipt. Repeating this call with the same offer and acknowledgement
    /// replays the same receipt while the node remains paired, so a delayed or lost socket write
    /// can be recovered without generating a second completion. Revoking the node removes the
    /// replay state.
    pub fn acknowledge_grant_with_receipt(
        &mut self,
        offer_id: PairingId,
        acknowledgement: PairingSignature,
        now: Instant,
    ) -> Result<(PairedNode, PairingCompletionReceipt), PairingError> {
        let grant = self
            .pending
            .get(&offer_id)
            .and_then(|pending| pending.grant.clone())
            .or_else(|| self.deferred_terminals.get(&offer_id).map(|terminal| terminal.grant.clone()))
            .or_else(|| self.completed.get(&offer_id).map(|completed| completed.grant.clone()))
            .or_else(|| self.terminals.get(&offer_id).map(|terminal| terminal.grant.clone()))
            .ok_or(PairingError::UnknownOffer)?;
        match self.acknowledge_grant_with_outcome(grant, acknowledgement, now)? {
            PairingControllerOutcome::Accepted { paired, receipt } => Ok((paired, receipt)),
            PairingControllerOutcome::Terminal(receipt) => match receipt.outcome() {
                PairingTerminalOutcome::RevokedAfterCommit => Err(PairingError::UnknownOffer),
                PairingTerminalOutcome::CancelledBeforeCommit | PairingTerminalOutcome::ExpiredBeforeCommit => Err(PairingError::Expired),
            },
        }
    }

    /// Processes an acknowledgement with the exact signed grant as context. Carrying that grant
    /// lets the controller return a signed, replayable expiry result even after the pending offer
    /// has aged out of its active table.
    pub fn acknowledge_grant_with_outcome(
        &mut self,
        grant: CapabilityGrant,
        acknowledgement: PairingSignature,
        now: Instant,
    ) -> Result<PairingControllerOutcome, PairingError> {
        self.prune_terminal_records(now);
        grant.verify_controller()?;
        if grant.controller_node_id() != self.identity.node_id() {
            return Err(PairingError::InvalidGrant);
        }
        let offer_id = grant.pairing_id();

        if let Some(terminal) = self.terminals.get(&offer_id) {
            if terminal.grant != grant || terminal.acknowledgement != acknowledgement {
                return Err(PairingError::CompletionAcknowledgementMismatch);
            }
            return Ok(PairingControllerOutcome::Terminal(terminal.receipt.clone()));
        }
        if let Some(completed) = self.completed.get(&offer_id) {
            if completed.grant != grant {
                return Err(PairingError::InvalidGrant);
            }
            if acknowledgement != completed.acknowledgement {
                return Err(PairingError::CompletionAcknowledgementMismatch);
            }
            let node_id = completed.paired.node_id;
            if self.revoked.contains(&node_id) || !self.paired.contains_key(&node_id) {
                let receipt = self
                    .identity
                    .sign_terminal_receipt(&grant, &acknowledgement, PairingTerminalOutcome::RevokedAfterCommit)?;
                return Ok(PairingControllerOutcome::Terminal(receipt));
            }
            return Ok(PairingControllerOutcome::Accepted {
                paired: completed.paired.clone(),
                receipt: completed.receipt.clone(),
            });
        }

        grant.verify_companion_acknowledgement(&acknowledgement)?;

        if let Some(deferred) = self.deferred_terminals.get(&offer_id) {
            if deferred.grant != grant {
                return Err(PairingError::InvalidGrant);
            }
            let outcome = deferred.outcome;
            let receipt = self.store_terminal(&grant, &acknowledgement, outcome, now)?;
            self.deferred_terminals.remove(&offer_id);
            return Ok(PairingControllerOutcome::Terminal(receipt));
        }

        let completion_deadline = self
            .pending
            .get(&offer_id)
            .map(|pending| pending.completion_expires_at.unwrap_or(pending.expires_at));
        let Some(completion_deadline) = completion_deadline else {
            if self.revoked.contains(&grant.companion_node_id()) {
                let receipt = self
                    .identity
                    .sign_terminal_receipt(&grant, &acknowledgement, PairingTerminalOutcome::RevokedAfterCommit)?;
                return Ok(PairingControllerOutcome::Terminal(receipt));
            }
            // No live or retained record proves this pairing's prior state. In particular, do
            // not manufacture `ExpiredBeforeCommit` for an accepted then revoked pairing whose
            // short terminal receipt has already been pruned.
            return Err(PairingError::UnknownOffer);
        };
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        if pending.grant.as_ref() != Some(&grant) {
            return Err(PairingError::InvalidGrant);
        }
        if now >= completion_deadline {
            let receipt = self.store_terminal(&grant, &acknowledgement, PairingTerminalOutcome::ExpiredBeforeCommit, now)?;
            self.pending.remove(&offer_id);
            return Ok(PairingControllerOutcome::Terminal(receipt));
        }

        if self.completed.len() + self.terminals.len() >= MAX_REPLAYABLE_PAIRING_RECORDS {
            return Err(PairingError::TooManyPendingOffers);
        }
        let peer = pending.peer.as_ref().ok_or(PairingError::NotAwaitingApproval)?;
        if grant.companion_node_id() != peer.node_id() {
            return Err(PairingError::InvalidGrant);
        }
        let node_id = peer.node_id();
        if self.paired.contains_key(&node_id) {
            return Err(PairingError::AlreadyPaired);
        }
        let receipt = self.identity.sign_completion_receipt(&grant, &acknowledgement)?;
        let paired = PairedNode {
            node_id,
            identity_key: peer.identity_key,
            tailnet_id: peer.tailnet_id.clone(),
            host_label: peer.host_label.clone(),
            operating_system: peer.operating_system,
            capabilities: grant.capabilities.clone(),
            // Pairing approval may outlive the socket used for the handshake. Only a later
            // authenticated live connection may set an allowlisted peer to Online.
            status: NodeStatus::Unknown,
            protocol_version: peer.protocol_version,
        };
        self.pending.remove(&offer_id).ok_or(PairingError::UnknownOffer)?;
        self.revoked.remove(&node_id);
        self.paired.insert(node_id, paired.clone());
        self.completed.insert(
            offer_id,
            CompletedPairing {
                paired: paired.clone(),
                grant,
                acknowledgement,
                receipt: receipt.clone(),
            },
        );
        Ok(PairingControllerOutcome::Accepted { paired, receipt })
    }

    /// Resolves a signed post-ack cancellation. Acceptance that happened first is revoked; a
    /// cancellation that arrived first or an unknown expired offer cannot create an allowlist entry.
    /// Exact terminal responses are cached for retry until `DEFAULT_PAIRING_COMPLETION_WINDOW`.
    pub fn cancel_pairing(&mut self, request: PairingCancellationRequest, now: Instant) -> Result<PairingTerminalReceipt, PairingError> {
        self.prune_terminal_records(now);
        request.verify()?;
        let offer_id = request.pairing_id();
        let grant = request.grant().clone();
        let acknowledgement = request.acknowledgement().clone();

        if let Some(terminal) = self.terminals.get(&offer_id) {
            if terminal.grant != grant || terminal.acknowledgement != acknowledgement {
                return Err(PairingError::CompletionAcknowledgementMismatch);
            }
            return Ok(terminal.receipt.clone());
        }

        let outcome = if let Some(completed) = self.completed.get(&offer_id) {
            if completed.grant != grant || completed.acknowledgement != acknowledgement {
                return Err(PairingError::CompletionAcknowledgementMismatch);
            }
            PairingTerminalOutcome::RevokedAfterCommit
        } else if let Some(deferred) = self.deferred_terminals.get(&offer_id) {
            if deferred.grant != grant {
                return Err(PairingError::InvalidGrant);
            }
            deferred.outcome
        } else if let Some(pending) = self.pending.get(&offer_id) {
            if pending.grant.as_ref() != Some(&grant) {
                return Err(PairingError::InvalidGrant);
            }
            if now >= pending.completion_expires_at.unwrap_or(pending.expires_at) {
                PairingTerminalOutcome::ExpiredBeforeCommit
            } else {
                PairingTerminalOutcome::CancelledBeforeCommit
            }
        } else if self.revoked.contains(&grant.companion_node_id()) {
            PairingTerminalOutcome::RevokedAfterCommit
        } else {
            return Err(PairingError::UnknownOffer);
        };

        let receipt = match self.store_terminal(&grant, &acknowledgement, outcome, now) {
            Ok(receipt) => receipt,
            Err(PairingError::TooManyPendingOffers) if outcome == PairingTerminalOutcome::RevokedAfterCommit => {
                // Revocation must never leave a stale success path, even when replay storage is
                // saturated. Ed25519 signing is deterministic, so an uncached retry yields the
                // same signed terminal result from the request's exact grant and acknowledgement.
                self.identity.sign_terminal_receipt(&grant, &acknowledgement, outcome)?
            }
            Err(error) => return Err(error),
        };
        match outcome {
            PairingTerminalOutcome::RevokedAfterCommit => {
                let node_id = grant.companion_node_id();
                self.paired.remove(&node_id);
                self.revoked.insert(node_id);
                self.completed.remove(&offer_id);
            }
            PairingTerminalOutcome::CancelledBeforeCommit | PairingTerminalOutcome::ExpiredBeforeCommit => {
                self.pending.remove(&offer_id);
                self.deferred_terminals.remove(&offer_id);
            }
        }
        Ok(receipt)
    }

    fn store_terminal(
        &mut self,
        grant: &CapabilityGrant,
        acknowledgement: &PairingSignature,
        outcome: PairingTerminalOutcome,
        now: Instant,
    ) -> Result<PairingTerminalReceipt, PairingError> {
        self.prune_terminal_records(now);
        if let Some(terminal) = self.terminals.get(&grant.pairing_id()) {
            if terminal.grant != *grant || terminal.acknowledgement != *acknowledgement {
                return Err(PairingError::CompletionAcknowledgementMismatch);
            }
            return Ok(terminal.receipt.clone());
        }
        let pairing_id = grant.pairing_id();
        let replaces_record = self.pending.contains_key(&pairing_id)
            || self.deferred_terminals.contains_key(&pairing_id)
            || self.completed.contains_key(&pairing_id);
        let replay_records = self.deferred_terminals.len() + self.completed.len() + self.terminals.len();
        if replay_records >= MAX_REPLAYABLE_PAIRING_RECORDS && !replaces_record {
            return Err(PairingError::TooManyPendingOffers);
        }
        let receipt = self.identity.sign_terminal_receipt(grant, acknowledgement, outcome)?;
        let expires_at = now
            .checked_add(DEFAULT_PAIRING_COMPLETION_WINDOW)
            .ok_or(PairingError::PairingLifetimeOutOfRange)?;
        self.terminals.insert(
            grant.pairing_id(),
            TerminalPairing {
                grant: grant.clone(),
                acknowledgement: acknowledgement.clone(),
                receipt: receipt.clone(),
                expires_at,
            },
        );
        Ok(receipt)
    }

    fn prune_terminal_records(&mut self, now: Instant) {
        self.terminals.retain(|_, terminal| now < terminal.expires_at);
        self.deferred_terminals.retain(|_, terminal| now < terminal.expires_at);
    }

    pub fn deny(&mut self, offer_id: PairingId, now: Instant) -> Result<(), PairingError> {
        let pending = self.pending.get(&offer_id).ok_or(PairingError::UnknownOffer)?;
        let expired = now >= pending.completion_expires_at.unwrap_or(pending.expires_at);
        let grant = pending.grant.clone();
        self.pending.remove(&offer_id);
        if let Some(grant) = grant {
            let expires_at = now.checked_add(DEFAULT_PAIRING_COMPLETION_WINDOW).unwrap_or(now);
            self.deferred_terminals.insert(
                offer_id,
                DeferredTerminal {
                    grant,
                    outcome: if expired {
                        PairingTerminalOutcome::ExpiredBeforeCommit
                    } else {
                        PairingTerminalOutcome::CancelledBeforeCommit
                    },
                    expires_at,
                },
            );
        }
        if expired {
            Err(PairingError::Expired)
        } else {
            Ok(())
        }
    }

    pub fn revoke(&mut self, node_id: NodeId) -> bool {
        let removed = self.paired.remove(&node_id).is_some();
        if removed {
            self.revoked.insert(node_id);
            let completed = self
                .completed
                .iter()
                .find(|(_, completion)| completion.paired.node_id == node_id)
                .map(|(pairing_id, completion)| (*pairing_id, completion.clone()));
            if let Some((pairing_id, completion)) = completed {
                // Remove the accepted replay first. Even if the bounded terminal cache is full,
                // a stale grant can no longer replay success; the revoked-node set lets a retry
                // receive a freshly signed RevokedAfterCommit result.
                self.completed.remove(&pairing_id);
                let _ = self.store_terminal(
                    &completion.grant,
                    &completion.acknowledgement,
                    PairingTerminalOutcome::RevokedAfterCommit,
                    Instant::now(),
                );
            }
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

    /// Counts unexpired pairing offers that have not completed the controller receipt step.
    /// Completed receipts do not consume pending-offer capacity; they are retained with their
    /// paired node until it is revoked. A grant already approved by the controller remains pending
    /// through its bounded completion window.
    pub fn pending_count(&self, now: Instant) -> usize {
        self.pending
            .values()
            .filter(|pairing| now < pairing.completion_expires_at.unwrap_or(pairing.expires_at))
            .count()
    }

    fn expire(&mut self, now: Instant) {
        self.prune_terminal_records(now);
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, pairing)| now >= pairing.completion_expires_at.unwrap_or(pairing.expires_at))
            .map(|(pairing_id, pairing)| (*pairing_id, pairing.grant.clone()))
            .collect();
        for (pairing_id, grant) in expired {
            self.pending.remove(&pairing_id);
            if let Some(grant) = grant {
                let expires_at = now.checked_add(DEFAULT_PAIRING_COMPLETION_WINDOW).unwrap_or(now);
                self.deferred_terminals.insert(
                    pairing_id,
                    DeferredTerminal {
                        grant,
                        outcome: PairingTerminalOutcome::ExpiredBeforeCommit,
                        expires_at,
                    },
                );
            }
        }
    }
}

fn normalize_pairing_code(code: &str) -> Option<[u8; PAIRING_CODE_CHARS]> {
    if code.len() > MAX_PAIRING_CODE_INPUT_BYTES {
        return None;
    }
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
    Some(normalized)
}

fn pairing_code_digest(code: &str) -> Option<[u8; 32]> {
    let mut normalized = normalize_pairing_code(code)?;
    let digest = Sha256::digest(normalized).into();
    normalized.zeroize();
    Some(digest)
}

#[cfg(test)]
mod pairing_grant_tests {
    use super::*;

    fn identity(byte: u8) -> IdentityKeyPair {
        IdentityKeyPair::from_seed(&mut [byte; 32]).expect("valid deterministic test identity")
    }

    fn capabilities() -> BTreeSet<Capability> {
        [Capability::ScreenRead, Capability::DesktopControl].into_iter().collect()
    }

    #[test]
    fn controller_pairing_waits_for_exact_companion_grant_acknowledgement() {
        let now = Instant::now();
        let controller = identity(11);
        let companion = identity(12);
        let controller_tailnet = TailnetNodeId::new("controller-node").unwrap();
        let companion_tailnet = TailnetNodeId::new("companion-node").unwrap();
        let candidate = Candidate::new(companion_tailnet.clone(), "companion", OperatingSystem::Macos, Reachability::Online).unwrap();
        let policy = PairingPolicy::new(Duration::from_secs(120), DEFAULT_PAIRING_ATTEMPTS, 1).unwrap();
        let mut manager = PairingManager::new(controller, controller_tailnet, policy);
        let offer = manager.create_offer(candidate.clone(), now).unwrap();
        let reported = capabilities();
        let peer = PairingPeer {
            identity_key: companion.public_key(),
            tailnet_id: companion_tailnet.clone(),
            host_label: "companion".to_owned(),
            operating_system: OperatingSystem::Macos,
            reported_capabilities: reported.clone(),
            protocol_version: PROTOCOL_VERSION,
        };
        let transcript = PairingTranscript::new(
            offer.id,
            PROTOCOL_VERSION,
            offer.controller_tailnet_id.clone(),
            offer.controller_key,
            offer.controller_nonce,
            companion_tailnet.clone(),
            companion.public_key(),
            "companion".to_owned(),
            OperatingSystem::Macos,
            [13; 32],
            reported,
        )
        .unwrap();
        let companion_proof = companion.sign_transcript(&transcript, PairingRole::Companion).unwrap();
        let authenticated = manager
            .authenticate_peer_after_whois(
                offer.id,
                &companion_tailnet,
                &companion_tailnet,
                peer,
                [13; 32],
                companion_proof,
                now,
            )
            .unwrap();
        let PairingAttempt::AwaitingApproval { .. } = manager
            .attempt(
                offer.id,
                &companion_tailnet,
                &offer.code.expose_for_local_display(),
                authenticated,
                now,
            )
            .unwrap()
        else {
            panic!("valid code should await local approval")
        };

        let grant = manager.approve(offer.id, capabilities(), now).unwrap();
        let node_id = grant.companion_node_id();
        assert!(manager.paired(node_id).is_none(), "local approval alone is not pairing");
        assert_eq!(manager.paired_nodes().count(), 0);

        let mut altered_grant = grant.clone();
        altered_grant.capabilities.remove(&Capability::DesktopControl);
        assert_eq!(altered_grant.verify_controller(), Err(PairingError::InvalidSignature));
        assert_eq!(
            companion.sign_grant(&altered_grant, PairingRole::Companion),
            Err(PairingError::InvalidSignature)
        );
        let mut wire = serde_json::to_value(&grant).unwrap();
        wire["capabilities"] = serde_json::json!(["screen_read"]);
        assert!(serde_json::from_value::<CapabilityGrant>(wire).is_err());

        let acknowledgement = companion.sign_grant(&grant, PairingRole::Companion).unwrap();
        manager.paired.insert(
            node_id,
            PairedNode {
                node_id,
                identity_key: companion.public_key(),
                tailnet_id: companion_tailnet.clone(),
                host_label: "companion".to_owned(),
                operating_system: OperatingSystem::Macos,
                capabilities: BTreeSet::new(),
                status: NodeStatus::Unknown,
                protocol_version: PROTOCOL_VERSION,
            },
        );
        assert_eq!(
            manager.acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), now),
            Err(PairingError::AlreadyPaired)
        );
        assert_eq!(manager.pending_count(now), 1, "an already-paired error must not consume the offer");
        manager.paired.remove(&node_id);

        let (paired, receipt) = manager
            .acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), now)
            .unwrap();
        assert_eq!(paired.node_id, node_id);
        assert_eq!(&paired.capabilities, grant.capabilities());
        assert!(manager.paired(node_id).is_some());
        let (replayed_pair, replayed_receipt) = manager
            .acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), now)
            .expect("a lost completion receipt can be replayed");
        assert_eq!(replayed_pair, paired);
        assert_eq!(replayed_receipt, receipt);
        let after_offer_deadline = offer.expires_at() + Duration::from_secs(1);
        let (delayed_pair, delayed_receipt) = manager
            .acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), after_offer_deadline)
            .expect("a delayed retry can replay completion while the node remains paired");
        assert_eq!(delayed_pair, paired);
        assert_eq!(delayed_receipt, receipt);
        let different_acknowledgement = PairingSignature {
            role: PairingRole::Companion,
            signature: vec![0; 64],
        };
        assert_eq!(
            manager.acknowledge_grant_with_receipt(offer.id, different_acknowledgement, now),
            Err(PairingError::CompletionAcknowledgementMismatch)
        );
        let second_tailnet = TailnetNodeId::new("second-companion-node").unwrap();
        let second_candidate = Candidate::new(second_tailnet, "second-companion", OperatingSystem::Windows, Reachability::Online).unwrap();
        manager
            .create_offer(second_candidate, now)
            .expect("a completed receipt does not consume pending-offer capacity");

        // Fill the bounded replay cache alongside the completed record and second pending offer.
        // Revocation must replace the successful replay record with a signed terminal result
        // without exceeding the cap or leaving the old success replayable.
        let filler_receipt = manager
            .identity
            .sign_terminal_receipt(&grant, &acknowledgement, PairingTerminalOutcome::RevokedAfterCommit)
            .unwrap();
        let filler_expires_at = now + DEFAULT_PAIRING_COMPLETION_WINDOW;
        let mut filler_id = 0u8;
        while manager.pending.len() + manager.deferred_terminals.len() + manager.completed.len() + manager.terminals.len()
            < MAX_REPLAYABLE_PAIRING_RECORDS
        {
            let id = PairingId([filler_id; 16]);
            filler_id = filler_id.wrapping_add(1);
            if id == offer.id
                || manager.pending.contains_key(&id)
                || manager.deferred_terminals.contains_key(&id)
                || manager.completed.contains_key(&id)
                || manager.terminals.contains_key(&id)
            {
                continue;
            }
            manager.terminals.insert(
                id,
                TerminalPairing {
                    grant: grant.clone(),
                    acknowledgement: acknowledgement.clone(),
                    receipt: filler_receipt.clone(),
                    expires_at: filler_expires_at,
                },
            );
        }

        assert!(manager.revoke(node_id));
        assert_eq!(
            manager.pending.len() + manager.deferred_terminals.len() + manager.completed.len() + manager.terminals.len(),
            MAX_REPLAYABLE_PAIRING_RECORDS,
            "revocation replaces completion replay state without exceeding the bounded cache"
        );
        let outcome = manager
            .acknowledge_grant_with_outcome(grant.clone(), acknowledgement.clone(), after_offer_deadline)
            .expect("revoked acknowledgement receives a signed terminal result");
        let PairingControllerOutcome::Terminal(terminal) = outcome else {
            panic!("revocation must never replay a successful pairing result");
        };
        assert_eq!(terminal.outcome(), PairingTerminalOutcome::RevokedAfterCommit);
        assert_eq!(
            manager.acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), after_offer_deadline),
            Err(PairingError::UnknownOffer),
            "the legacy success-only wrapper must not replay a revoked pairing"
        );
        let third_tailnet = TailnetNodeId::new("third-companion-node").unwrap();
        let third_candidate = Candidate::new(third_tailnet, "third-companion", OperatingSystem::Windows, Reachability::Online).unwrap();
        assert!(matches!(
            manager.create_offer(third_candidate, now),
            Err(PairingError::TooManyPendingOffers)
        ));
        manager.terminals.remove(&offer.id);
        manager.revoked.remove(&node_id);
        assert_eq!(
            manager.acknowledge_grant_with_outcome(grant, acknowledgement, after_offer_deadline),
            Err(PairingError::UnknownOffer),
            "a pruned pairing is unknown, not falsely classified as never committed"
        );
    }

    #[test]
    fn transcript_signature_cannot_acknowledge_a_capability_grant() {
        let now = Instant::now();
        let controller = identity(21);
        let companion = identity(22);
        let controller_tailnet = TailnetNodeId::new("controller-node").unwrap();
        let companion_tailnet = TailnetNodeId::new("companion-node").unwrap();
        let candidate = Candidate::new(companion_tailnet.clone(), "companion", OperatingSystem::Macos, Reachability::Online).unwrap();
        let mut manager = PairingManager::new(controller, controller_tailnet, PairingPolicy::default());
        let offer = manager.create_offer(candidate, now).unwrap();
        let reported = capabilities();
        let transcript = PairingTranscript::new(
            offer.id,
            PROTOCOL_VERSION,
            offer.controller_tailnet_id.clone(),
            offer.controller_key,
            offer.controller_nonce,
            companion_tailnet.clone(),
            companion.public_key(),
            "companion".to_owned(),
            OperatingSystem::Macos,
            [23; 32],
            reported.clone(),
        )
        .unwrap();
        let peer = PairingPeer {
            identity_key: companion.public_key(),
            tailnet_id: companion_tailnet.clone(),
            host_label: "companion".to_owned(),
            operating_system: OperatingSystem::Macos,
            reported_capabilities: reported,
            protocol_version: PROTOCOL_VERSION,
        };
        let proof = companion.sign_transcript(&transcript, PairingRole::Companion).unwrap();
        let authenticated = manager
            .authenticate_peer_after_whois(offer.id, &companion_tailnet, &companion_tailnet, peer, [23; 32], proof, now)
            .unwrap();
        let _ = manager
            .attempt(
                offer.id,
                &companion_tailnet,
                &offer.code.expose_for_local_display(),
                authenticated,
                now,
            )
            .unwrap();
        let grant = manager.approve(offer.id, capabilities(), now).unwrap();

        let wrong_acknowledgement = companion.sign_transcript(&transcript, PairingRole::Companion).unwrap();
        assert_eq!(
            manager.acknowledge_grant_with_receipt(offer.id, wrong_acknowledgement, now),
            Err(PairingError::InvalidSignature)
        );
        assert!(manager.paired(grant.companion_node_id()).is_none());
    }
}

#[cfg(test)]
mod pairing_wire_tests {
    use super::*;

    const VALID_CODE: &str = "ABCD-EFGH-JKMN-PQRS";
    const NORMALIZED_CODE: &str = "ABCDEFGHJKMNPQRS";

    fn identity(byte: u8) -> IdentityKeyPair {
        IdentityKeyPair::from_seed(&mut [byte; 32]).expect("valid deterministic test identity")
    }

    fn offer() -> PairingOffer {
        let controller_tailnet = TailnetNodeId::new("controller-node").expect("controller tailnet id");
        let companion_tailnet = TailnetNodeId::new("companion-node").expect("companion tailnet id");
        let candidate =
            Candidate::new(companion_tailnet, "companion", OperatingSystem::Macos, Reachability::Online).expect("valid candidate");
        PairingManager::new(identity(31), controller_tailnet, PairingPolicy::default())
            .create_offer(candidate, Instant::now())
            .expect("valid pairing offer")
    }

    fn response(challenge: &PairingChallenge) -> CompanionPairingResponse {
        let companion = identity(32);
        let companion_nonce = [33; 32];
        let capabilities: BTreeSet<_> = [Capability::ScreenRead].into_iter().collect();
        let peer = PairingPeer {
            identity_key: companion.public_key(),
            tailnet_id: challenge.companion_tailnet_id().clone(),
            host_label: "companion".to_owned(),
            operating_system: OperatingSystem::Macos,
            reported_capabilities: capabilities.clone(),
            protocol_version: PROTOCOL_VERSION,
        };
        let transcript = PairingTranscript::new(
            challenge.pairing_id(),
            challenge.protocol_version(),
            challenge.controller_tailnet_id().clone(),
            challenge.controller_key(),
            *challenge.controller_nonce(),
            peer.tailnet_id.clone(),
            peer.identity_key,
            peer.host_label.clone(),
            peer.operating_system,
            companion_nonce,
            capabilities,
        )
        .expect("valid pairing transcript");
        let proof = companion
            .sign_transcript(&transcript, PairingRole::Companion)
            .expect("companion transcript signature");
        CompanionPairingResponse::new(
            challenge.pairing_id(),
            peer,
            companion_nonce,
            proof,
            EnteredPairingCode::new(VALID_CODE).expect("valid pairing code"),
        )
        .expect("valid companion response")
    }

    #[test]
    fn pairing_challenge_round_trips_without_the_local_code() {
        let offer = offer();
        let challenge = PairingChallenge::from_offer(&offer);
        let encoded = serde_json::to_string(&challenge).expect("serialize challenge");
        let value: serde_json::Value = serde_json::from_str(&encoded).expect("challenge JSON");

        assert_eq!(
            serde_json::from_value::<PairingChallenge>(value.clone()).expect("challenge round trip"),
            challenge
        );
        assert!(value.get("code").is_none());
        assert!(value.get("entered_code").is_none());
        assert!(!encoded.contains(&offer.code_for_local_display()));
    }

    #[test]
    fn companion_proof_and_entered_code_round_trip_but_debug_redacts_code() {
        let challenge = PairingChallenge::from_offer(&offer());
        let proof = response(&challenge);
        let encoded = serde_json::to_string(&proof).expect("serialize companion response");
        let decoded: CompanionPairingResponse = serde_json::from_str(&encoded).expect("response round trip");

        assert_eq!(decoded.pairing_id(), proof.pairing_id());
        assert_eq!(decoded.peer(), proof.peer());
        assert_eq!(decoded.companion_nonce(), proof.companion_nonce());
        assert_eq!(decoded.companion_proof(), proof.companion_proof());
        assert_eq!(decoded.entered_code().as_str(), NORMALIZED_CODE);
        assert!(encoded.contains(NORMALIZED_CODE), "the code is carried only in this response");

        let debug = format!("{decoded:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(NORMALIZED_CODE));
        assert!(!debug.contains(VALID_CODE));
        assert!(format!("{:?}", decoded.entered_code()).contains("[REDACTED]"));
    }

    #[test]
    fn pairing_wire_dtos_reject_unknown_fields_and_malformed_values() {
        let challenge = PairingChallenge::from_offer(&offer());
        let mut challenge_value = serde_json::to_value(&challenge).expect("serialize challenge");
        challenge_value["code"] = serde_json::json!(VALID_CODE);
        assert!(serde_json::from_value::<PairingChallenge>(challenge_value).is_err());

        let mut bad_protocol = serde_json::to_value(&challenge).expect("serialize challenge");
        bad_protocol["protocol_version"]["major"] = serde_json::json!(PROTOCOL_VERSION.major + 1);
        assert!(serde_json::from_value::<PairingChallenge>(bad_protocol).is_err());

        let mut unknown_version_field = serde_json::to_value(&challenge).expect("serialize challenge");
        unknown_version_field["protocol_version"]["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<PairingChallenge>(unknown_version_field).is_err());

        let proof = response(&challenge);
        let mut proof_value = serde_json::to_value(&proof).expect("serialize response");
        proof_value["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<CompanionPairingResponse>(proof_value).is_err());

        assert!(EnteredPairingCode::new("SHORT").is_err());
        assert!(EnteredPairingCode::new("ABCD-EFGH-JKLM-PQRS").is_err());
        let padded = format!("{}{}", " ".repeat(MAX_PAIRING_CODE_INPUT_BYTES + 1), NORMALIZED_CODE);
        assert!(EnteredPairingCode::new(&padded).is_err());
        assert!(serde_json::from_str::<EnteredPairingCode>(r#"{"value":"ABCD-EFGH-JKMN-PQRS"}"#).is_err());
    }
}

#[cfg(test)]
mod companion_pairing_session_tests {
    use super::*;

    struct Setup {
        controller_tailnet: TailnetNodeId,
        companion_tailnet: TailnetNodeId,
        manager: PairingManager,
        offer: PairingOffer,
        session: CompanionPairingSession,
    }

    fn identity(byte: u8) -> IdentityKeyPair {
        IdentityKeyPair::from_seed(&mut [byte; 32]).expect("valid deterministic test identity")
    }

    fn setup(now: Instant, lifetime: Duration) -> Setup {
        let controller_tailnet = TailnetNodeId::new("controller-node").expect("controller tailnet id");
        let companion_tailnet = TailnetNodeId::new("companion-node").expect("companion tailnet id");
        let candidate =
            Candidate::new(companion_tailnet.clone(), "companion", OperatingSystem::Macos, Reachability::Online).expect("valid candidate");
        let policy = PairingPolicy::new(lifetime, DEFAULT_PAIRING_ATTEMPTS, DEFAULT_MAX_PENDING_OFFERS).expect("valid test policy");
        let mut manager = PairingManager::new(identity(51), controller_tailnet.clone(), policy);
        let offer = manager.create_offer(candidate, now).expect("valid pairing offer");
        let challenge = PairingChallenge::from_offer(&offer);
        let session = CompanionPairingSession::new(
            challenge,
            controller_tailnet.clone(),
            companion_tailnet.clone(),
            identity(52),
            "companion".to_owned(),
            OperatingSystem::Macos,
            now + lifetime,
            now,
        )
        .expect("valid companion session");
        Setup {
            controller_tailnet,
            companion_tailnet,
            manager,
            offer,
            session,
        }
    }

    fn consent(
        session: &mut CompanionPairingSession,
        offer: &PairingOffer,
        now: Instant,
    ) -> Result<CompanionPairingResponse, PairingError> {
        let code = EnteredPairingCode::new(&offer.code_for_local_display()).expect("valid offer code");
        session.approve_screen_read(code, now)
    }

    fn controller_grant(
        manager: &mut PairingManager,
        offer: &PairingOffer,
        response: &CompanionPairingResponse,
        now: Instant,
    ) -> CapabilityGrant {
        controller_grant_with_capabilities(manager, offer, response, [Capability::ScreenRead].into_iter().collect(), now)
    }

    fn controller_grant_with_capabilities(
        manager: &mut PairingManager,
        offer: &PairingOffer,
        response: &CompanionPairingResponse,
        capabilities: BTreeSet<Capability>,
        now: Instant,
    ) -> CapabilityGrant {
        let companion_tailnet = response.peer().tailnet_id.clone();
        let authenticated = manager
            .authenticate_peer_after_whois(
                offer.id,
                &companion_tailnet,
                &companion_tailnet,
                response.peer().clone(),
                *response.companion_nonce(),
                response.companion_proof().clone(),
                now,
            )
            .expect("valid actual-peer identity and transcript proof");
        let attempt = manager
            .attempt(offer.id, &companion_tailnet, response.entered_code().as_str(), authenticated, now)
            .expect("valid one-time code");
        assert!(matches!(attempt, PairingAttempt::AwaitingApproval { .. }));
        manager
            .approve(offer.id, capabilities, now)
            .expect("controller approval of ScreenRead")
    }

    #[test]
    fn binds_challenge_to_observed_controller_and_local_target_identities() {
        let now = Instant::now();
        let setup = setup(now, Duration::from_secs(30));
        let challenge = PairingChallenge::from_offer(&setup.offer);
        let wrong_controller = TailnetNodeId::new("other-controller").expect("wrong controller id");
        let wrong_companion = TailnetNodeId::new("other-companion").expect("wrong companion id");

        assert!(matches!(
            CompanionPairingSession::new(
                challenge.clone(),
                wrong_controller,
                setup.companion_tailnet.clone(),
                identity(53),
                "companion".to_owned(),
                OperatingSystem::Macos,
                now + Duration::from_secs(30),
                now,
            ),
            Err(PairingError::SocketIdentityMismatch)
        ));
        assert!(matches!(
            CompanionPairingSession::new(
                challenge,
                setup.controller_tailnet,
                wrong_companion,
                identity(54),
                "companion".to_owned(),
                OperatingSystem::Macos,
                now + Duration::from_secs(30),
                now,
            ),
            Err(PairingError::WrongCandidate)
        ));
    }

    #[test]
    fn rejects_companion_session_lifetime_above_local_maximum() {
        let now = Instant::now();
        let setup = setup(now, Duration::from_secs(30));
        let challenge = PairingChallenge::from_offer(&setup.offer);

        assert!(matches!(
            CompanionPairingSession::new(
                challenge,
                setup.controller_tailnet,
                setup.companion_tailnet,
                identity(55),
                "companion".to_owned(),
                OperatingSystem::Macos,
                now + DEFAULT_PAIRING_LIFETIME + Duration::from_secs(1),
                now,
            ),
            Err(PairingError::CompanionLifetimeTooLong)
        ));
    }

    #[test]
    fn no_transcript_proof_is_returned_before_first_local_consent() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));

        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingLocalConsent);
        assert_eq!(setup.session.approve_grant(now), Err(PairingError::CompanionGrantNotPending));
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingLocalConsent);
    }

    #[test]
    fn first_local_consent_cannot_be_reused() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));
        let _response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let code = EnteredPairingCode::new(&setup.offer.code_for_local_display()).expect("valid offer code");

        assert!(matches!(
            setup.session.approve_screen_read(code, now),
            Err(PairingError::CompanionConsentNotPending)
        ));
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingControllerGrant);
    }

    #[test]
    fn rejects_controller_grant_for_another_pairing_transcript() {
        let now = Instant::now();
        let mut waiting_session = setup(now, Duration::from_secs(30));
        let response = consent(&mut waiting_session.session, &waiting_session.offer, now).expect("explicit first consent");

        let mut other_pairing = setup(now, Duration::from_secs(30));
        let other_response = consent(&mut other_pairing.session, &other_pairing.offer, now).expect("explicit first consent");
        let other_grant = controller_grant(&mut other_pairing.manager, &other_pairing.offer, &other_response, now);

        assert!(matches!(
            waiting_session.session.receive_controller_grant(other_grant, now),
            Err(PairingError::InvalidGrant)
        ));
        assert_eq!(waiting_session.session.state(), CompanionPairingState::AwaitingControllerGrant);
        assert_eq!(response.pairing_id(), waiting_session.offer.id);
    }

    #[test]
    fn rejects_controller_grant_with_non_exact_capability_set() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant_with_capabilities(&mut setup.manager, &setup.offer, &response, BTreeSet::new(), now);

        assert!(matches!(
            setup.session.receive_controller_grant(grant, now),
            Err(PairingError::InvalidGrant)
        ));
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingControllerGrant);
    }

    #[test]
    fn receiving_grant_does_not_acknowledge_before_second_local_consent() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);

        let shown = setup
            .session
            .receive_controller_grant(grant.clone(), now)
            .expect("verified grant for review");
        assert_eq!(shown, &grant);
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingGrantApproval);
        assert!(matches!(
            setup.session.receive_controller_grant(grant, now),
            Err(PairingError::CompanionGrantNotPending)
        ));
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingGrantApproval);
    }

    #[test]
    fn decline_and_expiry_close_the_session_without_signatures() {
        let now = Instant::now();
        let mut declined = setup(now, Duration::from_secs(30));
        declined.session.decline(now).expect("local decline");
        assert_eq!(declined.session.state(), CompanionPairingState::Declined);
        assert!(matches!(
            consent(&mut declined.session, &declined.offer, now),
            Err(PairingError::CompanionSessionClosed)
        ));

        let mut expired = setup(now, Duration::from_secs(1));
        assert!(matches!(
            consent(&mut expired.session, &expired.offer, now + Duration::from_secs(1)),
            Err(PairingError::Expired)
        ));
        assert_eq!(expired.session.state(), CompanionPairingState::Expired);
        assert!(matches!(
            consent(&mut expired.session, &expired.offer, now + Duration::from_secs(2)),
            Err(PairingError::CompanionSessionClosed)
        ));
    }

    #[test]
    fn accepted_acknowledgement_can_recover_a_lost_receipt_after_the_completion_window() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(1));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);
        setup
            .session
            .receive_controller_grant(grant, now)
            .expect("verified grant for review");

        let acknowledgement = setup
            .session
            .approve_grant(now + Duration::from_secs(1))
            .expect("controller grant opens a bounded review window");
        assert_eq!(setup.session.state(), CompanionPairingState::AcknowledgementSent);
        assert_eq!(setup.session.acknowledgement_for_retry(), Some(&acknowledgement));
        let after_offer_deadline = now + Duration::from_secs(1);
        let (_, receipt) = setup
            .manager
            .acknowledge_grant_with_receipt(setup.offer.id, acknowledgement.clone(), after_offer_deadline)
            .expect("controller accepts the exact acknowledgement through the completion window");
        let after_completion_window = after_offer_deadline + DEFAULT_PAIRING_COMPLETION_WINDOW + Duration::from_secs(1);
        assert_eq!(
            setup.session.refresh_state(after_completion_window),
            CompanionPairingState::AcknowledgementSent,
            "the companion keeps an accepted acknowledgement available until its receipt arrives"
        );
        let (_, replayed_receipt) = setup
            .manager
            .acknowledge_grant_with_receipt(setup.offer.id, acknowledgement, after_completion_window)
            .expect("controller replays a committed receipt after the original completion window");
        assert_eq!(replayed_receipt, receipt);
        setup
            .session
            .confirm_controller_completion(&replayed_receipt)
            .expect("companion accepts the delayed replayed receipt");
        assert_eq!(setup.session.state(), CompanionPairingState::Paired);
    }

    #[test]
    fn companion_rejects_a_controller_grant_delivered_after_offer_expiry() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(1));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant_at = now + Duration::from_millis(999);
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, grant_at);

        assert_eq!(
            setup.session.receive_controller_grant(grant, now + Duration::from_secs(1)),
            Err(PairingError::Expired),
            "the completion window begins only after the grant reaches the companion before offer expiry"
        );
        assert_eq!(setup.session.state(), CompanionPairingState::Expired);
    }

    #[test]
    fn controller_rejects_an_ack_received_after_its_completion_deadline() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(1));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);
        setup
            .session
            .receive_controller_grant(grant.clone(), now)
            .expect("verified grant for review");
        let acknowledgement = setup.session.approve_grant(now).expect("explicit second consent");
        let after_completion_deadline = setup.offer.expires_at() + DEFAULT_PAIRING_COMPLETION_WINDOW + Duration::from_secs(1);

        assert_eq!(
            setup.session.refresh_state(after_completion_deadline),
            CompanionPairingState::AcknowledgementSent
        );
        assert_eq!(setup.session.acknowledgement_for_retry(), Some(&acknowledgement));
        let outcome = setup
            .manager
            .acknowledge_grant_with_outcome(grant.clone(), acknowledgement.clone(), after_completion_deadline)
            .expect("late acknowledgement receives a signed terminal response");
        let PairingControllerOutcome::Terminal(terminal) = outcome else {
            panic!("late acknowledgement must not pair the node");
        };
        assert_eq!(terminal.outcome(), PairingTerminalOutcome::ExpiredBeforeCommit);
        setup
            .session
            .confirm_controller_terminal(&terminal)
            .expect("exact signed expiry clears the stuck acknowledgement");
        assert_eq!(setup.session.state(), CompanionPairingState::Expired);
        assert!(setup.manager.paired(grant.companion_node_id()).is_none());
        let replay = setup
            .manager
            .acknowledge_grant_with_outcome(grant, acknowledgement, after_completion_deadline)
            .expect("terminal result is replayable");
        assert_eq!(replay, PairingControllerOutcome::Terminal(terminal));
    }

    #[test]
    fn refresh_state_visibly_expires_an_idle_session() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(1));
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingLocalConsent);

        assert_eq!(
            setup.session.refresh_state(now + Duration::from_secs(1)),
            CompanionPairingState::Expired
        );
        assert_eq!(setup.session.state(), CompanionPairingState::Expired);
        assert!(matches!(
            consent(&mut setup.session, &setup.offer, now + Duration::from_secs(1)),
            Err(PairingError::CompanionSessionClosed)
        ));
    }

    #[test]
    fn successful_flow_requires_both_local_consents_and_controller_completion_receipt() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingControllerGrant);
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);

        setup
            .session
            .receive_controller_grant(grant.clone(), now)
            .expect("verified grant for review");
        assert_eq!(setup.session.state(), CompanionPairingState::AwaitingGrantApproval);
        let acknowledgement = setup.session.approve_grant(now).expect("explicit second local consent");
        assert_eq!(acknowledgement.role(), PairingRole::Companion);
        assert_eq!(setup.session.state(), CompanionPairingState::AcknowledgementSent);
        assert!(matches!(
            setup.session.approve_grant(now),
            Err(PairingError::CompanionSessionClosed)
        ));
        assert_eq!(setup.session.state(), CompanionPairingState::AcknowledgementSent);

        let (paired, receipt) = setup
            .manager
            .acknowledge_grant_with_receipt(setup.offer.id, acknowledgement, now)
            .expect("controller verifies exact ack");
        assert_eq!(paired.node_id, grant.companion_node_id());
        assert_eq!(paired.capabilities, [Capability::ScreenRead].into_iter().collect());
        assert_eq!(setup.session.state(), CompanionPairingState::AcknowledgementSent);

        let encoded = serde_json::to_vec(&receipt).expect("receipt serialization");
        let decoded: PairingCompletionReceipt = serde_json::from_slice(&encoded).expect("strict receipt round trip");
        decoded
            .verify_for(&grant, &setup.session.acknowledgement.clone().expect("stored acknowledgement"))
            .expect("receipt binds exact grant and acknowledgement");
        let mut value = serde_json::to_value(&decoded).expect("receipt JSON");
        value["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<PairingCompletionReceipt>(value).is_err());
        setup
            .session
            .confirm_controller_completion(&decoded)
            .expect("companion verifies final controller receipt");
        assert_eq!(setup.session.state(), CompanionPairingState::Paired);
    }

    #[test]
    fn completion_receipt_rejects_a_different_companion_acknowledgement() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(30));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);
        setup.session.receive_controller_grant(grant.clone(), now).expect("verified grant");
        let acknowledgement = setup.session.approve_grant(now).expect("explicit second consent");
        let (_paired, receipt) = setup
            .manager
            .acknowledge_grant_with_receipt(setup.offer.id, acknowledgement.clone(), now)
            .expect("controller verifies exact ack");
        let controller = identity(51);
        let companion = identity(52);
        let alternate_capabilities = BTreeSet::new();
        let alternate_unsigned = CapabilityGrant {
            transcript: grant.transcript.clone(),
            capabilities: alternate_capabilities.clone(),
            controller_signature: PairingSignature {
                role: PairingRole::Controller,
                signature: Vec::new(),
            },
        };
        let alternate_grant = CapabilityGrant {
            transcript: alternate_unsigned.transcript.clone(),
            capabilities: alternate_capabilities,
            controller_signature: controller
                .sign_grant(&alternate_unsigned, PairingRole::Controller)
                .expect("alternate exact grant signature"),
        };
        let alternate_acknowledgement = companion
            .sign_grant(&alternate_grant, PairingRole::Companion)
            .expect("valid acknowledgement of the alternate grant");
        assert_eq!(
            receipt.verify_for(&alternate_grant, &alternate_acknowledgement),
            Err(PairingError::InvalidCompletionReceipt)
        );
        let wrong_acknowledgement = PairingSignature {
            role: PairingRole::Companion,
            signature: vec![0; 64],
        };

        assert_eq!(
            receipt.verify_for(&grant, &wrong_acknowledgement),
            Err(PairingError::InvalidSignature)
        );
        assert_eq!(setup.session.state(), CompanionPairingState::AcknowledgementSent);
        setup
            .session
            .confirm_controller_completion(&receipt)
            .expect("the retained exact acknowledgement still verifies");
        assert_eq!(setup.session.state(), CompanionPairingState::Paired);
    }

    #[test]
    fn companion_acknowledgement_waits_past_offer_expiry_for_controller_receipt() {
        let now = Instant::now();
        let mut setup = setup(now, Duration::from_secs(1));
        let response = consent(&mut setup.session, &setup.offer, now).expect("explicit first consent");
        let grant = controller_grant(&mut setup.manager, &setup.offer, &response, now);
        setup.session.receive_controller_grant(grant, now).expect("verified grant");
        let acknowledgement = setup.session.approve_grant(now).expect("explicit second consent");
        let (_, receipt) = setup
            .manager
            .acknowledge_grant_with_receipt(setup.offer.id, acknowledgement, now)
            .expect("controller verifies the acknowledgement and signs its receipt");

        assert_eq!(
            setup.session.refresh_state(now + Duration::from_secs(1)),
            CompanionPairingState::AcknowledgementSent
        );
        setup
            .session
            .confirm_controller_completion(&receipt)
            .expect("late receipt still completes the already-approved pairing");
        assert_eq!(setup.session.state(), CompanionPairingState::Paired);
    }
}
