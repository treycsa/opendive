//! Strict, versioned wire messages for the two-sided OpenDive pairing handshake.
//!
//! Frames that contain [`PairingWireMessage::CompanionResponse`] carry the one-time pairing code.
//! Never log or persist their serialized bytes. The parsed response's `Debug` implementation
//! redacts the code, but the JSON frame itself is secret.

use serde::de::Error as DeError;
use serde::ser::Error as SerError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    CapabilityGrant, CompanionPairingResponse, PairingCancellationRequest, PairingChallenge, PairingCompletionReceipt, PairingId,
    PairingRole, PairingSignature, PairingTerminalReceipt, ProtocolVersion, PROTOCOL_VERSION,
};

/// One strict message in a controller/companion pairing exchange.
///
/// The protocol version is written into every serialized message and checked on read. Frame
/// length must still be checked by [`crate::framing`] before deserialization.
#[derive(Debug)]
pub enum PairingWireMessage {
    /// The controller's public challenge. It contains no pairing code.
    Challenge(PairingChallenge),
    /// The companion's signed response, sent only after local consent and code entry.
    CompanionResponse(CompanionPairingResponse),
    /// The controller's signed capability grant, sent only after its local approval.
    ControllerGrant(CapabilityGrant),
    /// The companion's signature over the exact controller grant.
    CompanionAcknowledgement {
        pairing_id: PairingId,
        grant: CapabilityGrant,
        signature: PairingSignature,
    },
    /// The controller's final signature over the exact grant and acknowledgement.
    CompletionReceipt(PairingCompletionReceipt),
    /// A signed controller result that closes a post-ack attempt without pairing it, or revokes
    /// a pairing that had already committed.
    TerminalReceipt(PairingTerminalReceipt),
    /// The companion's signed request to cancel an acknowledgement that may already be in flight.
    CancellationRequest(PairingCancellationRequest),
}

impl PairingWireMessage {
    /// The pairing attempt to which this message belongs.
    pub fn pairing_id(&self) -> PairingId {
        match self {
            Self::Challenge(challenge) => challenge.pairing_id(),
            Self::CompanionResponse(response) => response.pairing_id(),
            Self::ControllerGrant(grant) => grant.pairing_id(),
            Self::CompanionAcknowledgement { pairing_id, .. } => *pairing_id,
            Self::CompletionReceipt(receipt) => receipt.pairing_id(),
            Self::TerminalReceipt(receipt) => receipt.pairing_id(),
            Self::CancellationRequest(request) => request.pairing_id(),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PairingWireMessageRef<'a> {
    Challenge {
        version: ProtocolVersion,
        challenge: &'a PairingChallenge,
    },
    CompanionResponse {
        version: ProtocolVersion,
        response: &'a CompanionPairingResponse,
    },
    ControllerGrant {
        version: ProtocolVersion,
        grant: &'a CapabilityGrant,
    },
    CompanionAcknowledgement {
        version: ProtocolVersion,
        pairing_id: PairingId,
        grant: &'a CapabilityGrant,
        signature: &'a PairingSignature,
    },
    CompletionReceipt {
        version: ProtocolVersion,
        receipt: &'a PairingCompletionReceipt,
    },
    TerminalReceipt {
        version: ProtocolVersion,
        receipt: &'a PairingTerminalReceipt,
    },
    CancellationRequest {
        version: ProtocolVersion,
        request: &'a PairingCancellationRequest,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PairingWireMessageOwned {
    Challenge {
        version: ProtocolVersion,
        challenge: PairingChallenge,
    },
    CompanionResponse {
        version: ProtocolVersion,
        response: CompanionPairingResponse,
    },
    ControllerGrant {
        version: ProtocolVersion,
        grant: CapabilityGrant,
    },
    CompanionAcknowledgement {
        version: ProtocolVersion,
        pairing_id: PairingId,
        grant: CapabilityGrant,
        signature: PairingSignature,
    },
    CompletionReceipt {
        version: ProtocolVersion,
        receipt: PairingCompletionReceipt,
    },
    TerminalReceipt {
        version: ProtocolVersion,
        receipt: PairingTerminalReceipt,
    },
    CancellationRequest {
        version: ProtocolVersion,
        request: PairingCancellationRequest,
    },
}

impl Serialize for PairingWireMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let version = PROTOCOL_VERSION;
        let message = match self {
            Self::Challenge(challenge) => PairingWireMessageRef::Challenge { version, challenge },
            Self::CompanionResponse(response) => PairingWireMessageRef::CompanionResponse { version, response },
            Self::ControllerGrant(grant) => PairingWireMessageRef::ControllerGrant { version, grant },
            Self::CompanionAcknowledgement {
                pairing_id,
                grant,
                signature,
            } => {
                if signature.role() != PairingRole::Companion {
                    return Err(S::Error::custom("mesh pairing acknowledgement must have the companion role"));
                }
                // The exact signed grant is included so the controller can return an authenticated
                // expiry result after its active offer table has pruned the pairing.
                if grant.pairing_id() != *pairing_id {
                    return Err(S::Error::custom("mesh acknowledgement grant pairing id does not match"));
                }
                PairingWireMessageRef::CompanionAcknowledgement {
                    version,
                    pairing_id: *pairing_id,
                    grant,
                    signature,
                }
            }
            Self::CompletionReceipt(receipt) => PairingWireMessageRef::CompletionReceipt { version, receipt },
            Self::TerminalReceipt(receipt) => PairingWireMessageRef::TerminalReceipt { version, receipt },
            Self::CancellationRequest(request) => PairingWireMessageRef::CancellationRequest { version, request },
        };
        message.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PairingWireMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let message = PairingWireMessageOwned::deserialize(deserializer)?;
        let (version, message) = match message {
            PairingWireMessageOwned::Challenge { version, challenge } => (version, Self::Challenge(challenge)),
            PairingWireMessageOwned::CompanionResponse { version, response } => (version, Self::CompanionResponse(response)),
            PairingWireMessageOwned::ControllerGrant { version, grant } => (version, Self::ControllerGrant(grant)),
            PairingWireMessageOwned::CompanionAcknowledgement {
                version,
                pairing_id,
                grant,
                signature,
            } => {
                if signature.role() != PairingRole::Companion || grant.pairing_id() != pairing_id {
                    return Err(D::Error::custom("mesh acknowledgement role or grant pairing id is invalid"));
                }
                (
                    version,
                    Self::CompanionAcknowledgement {
                        pairing_id,
                        grant,
                        signature,
                    },
                )
            }
            PairingWireMessageOwned::CompletionReceipt { version, receipt } => (version, Self::CompletionReceipt(receipt)),
            PairingWireMessageOwned::TerminalReceipt { version, receipt } => (version, Self::TerminalReceipt(receipt)),
            PairingWireMessageOwned::CancellationRequest { version, request } => (version, Self::CancellationRequest(request)),
        };
        if version != PROTOCOL_VERSION {
            return Err(D::Error::custom(format!(
                "unsupported mesh pairing wire version {}.{}",
                version.major, version.minor
            )));
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Instant;

    use super::*;
    use crate::{
        Candidate, CompanionPairingSession, EnteredPairingCode, IdentityKeyPair, OperatingSystem, PairingAttempt, PairingManager,
        PairingPolicy, Reachability, TailnetNodeId,
    };

    fn identity(seed: u8) -> IdentityKeyPair {
        IdentityKeyPair::from_seed(&mut [seed; 32]).expect("valid test identity")
    }

    fn messages() -> (Vec<PairingWireMessage>, String) {
        let now = Instant::now();
        let controller_tailnet = TailnetNodeId::new("controller-node").expect("controller tailnet id");
        let companion_tailnet = TailnetNodeId::new("companion-node").expect("companion tailnet id");
        let candidate =
            Candidate::new(companion_tailnet.clone(), "companion", OperatingSystem::Macos, Reachability::Online).expect("valid candidate");
        let mut manager = PairingManager::new(identity(41), controller_tailnet.clone(), PairingPolicy::default());
        let offer = manager.create_offer(candidate, now).expect("valid offer");
        let challenge = PairingChallenge::from_offer(&offer);
        let code = offer.code_for_local_display();

        let companion = identity(42);
        let mut session = CompanionPairingSession::new(
            challenge.clone(),
            controller_tailnet.clone(),
            companion_tailnet.clone(),
            companion,
            "companion".to_owned(),
            OperatingSystem::Macos,
            offer.expires_at(),
            now,
        )
        .expect("valid companion session");
        let response = session
            .approve_screen_read(EnteredPairingCode::new(&code).expect("valid code"), now)
            .expect("explicit first consent");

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
            .expect("verified companion proof");
        let attempt = manager
            .attempt(offer.id, &companion_tailnet, &code, authenticated, now)
            .expect("valid local code");
        assert!(matches!(attempt, PairingAttempt::AwaitingApproval { .. }));
        let capabilities: BTreeSet<_> = [crate::Capability::ScreenRead].into_iter().collect();
        let grant = manager.approve(offer.id, capabilities, now).expect("controller grant");
        session.receive_controller_grant(grant.clone(), now).expect("verified grant");
        let acknowledgement = session.approve_grant(now).expect("explicit second consent");
        let (_, receipt) = manager
            .acknowledge_grant_with_receipt(offer.id, acknowledgement.clone(), now)
            .expect("controller receipt");
        session
            .confirm_controller_completion(&receipt)
            .expect("controller receipt verified");
        let cancellation = session.request_cancellation().expect("explicit cancellation request").clone();
        let terminal = manager
            .cancel_pairing(cancellation.clone(), now)
            .expect("controller revokes completed pairing");

        (
            vec![
                PairingWireMessage::Challenge(challenge),
                PairingWireMessage::CompanionResponse(response),
                PairingWireMessage::ControllerGrant(grant.clone()),
                PairingWireMessage::CompanionAcknowledgement {
                    pairing_id: offer.id,
                    grant: grant.clone(),
                    signature: acknowledgement,
                },
                PairingWireMessage::CompletionReceipt(receipt),
                PairingWireMessage::CancellationRequest(cancellation),
                PairingWireMessage::TerminalReceipt(terminal),
            ],
            code,
        )
    }

    #[test]
    fn every_pairing_message_round_trips_with_the_current_version() {
        let (messages, code) = messages();
        for message in messages {
            let encoded = serde_json::to_string(&message).expect("serialize pairing message");
            let debug = format!("{message:?}");
            assert!(!debug.contains(&code), "pairing response Debug must redact the entered code");
            let decoded: PairingWireMessage = serde_json::from_str(&encoded).expect("deserialize pairing message");
            assert_eq!(decoded.pairing_id(), message.pairing_id());
            assert_eq!(serde_json::to_string(&decoded).expect("serialize decoded pairing message"), encoded);
        }
    }

    #[test]
    fn pairing_wire_rejects_unknown_fields_and_versions() {
        let (messages, _) = messages();
        let challenge = messages
            .into_iter()
            .find_map(|message| match message {
                PairingWireMessage::Challenge(challenge) => Some(challenge),
                _ => None,
            })
            .expect("challenge message");
        let encoded = serde_json::to_string(&PairingWireMessage::Challenge(challenge)).expect("serialize challenge");
        let base: serde_json::Value = serde_json::from_str(&encoded).expect("challenge JSON");

        let mut unknown_top_level = base.clone();
        unknown_top_level["extra"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<PairingWireMessage>(unknown_top_level).is_err());

        let mut unknown_challenge_field = base.clone();
        unknown_challenge_field["challenge"]["extra"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<PairingWireMessage>(unknown_challenge_field).is_err());

        let mut unsupported_version = base;
        unsupported_version["version"]["minor"] = serde_json::Value::from(PROTOCOL_VERSION.minor + 1);
        assert!(serde_json::from_value::<PairingWireMessage>(unsupported_version).is_err());
    }
}
