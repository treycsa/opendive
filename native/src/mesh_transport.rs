//! Bounded one-shot I/O for a future authenticated mesh ScreenRead session.
//!
//! This module does not listen for peers, start a service, or establish OpenDive pairing. It
//! verifies the Tailscale identity of the actual connected socket before sending one typed
//! read-only request. Callers must also complete the signed OpenDive pairing/session handshake
//! and check the ScreenRead grant before using this transport. Route hints are not yet checked
//! against Tailscale address ranges, and the destination port is not pinned to a companion port;
//! both checks are required before adding a production call site.

use std::io;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use opendive_mesh::framing::{FrameError, read_json_frame, write_json_frame};
use opendive_mesh::{
    NodeId, ReadOnlyDesktopReply, ReadOnlyDesktopRequest, ReplyEnvelope, RequestEnvelope, RequestId, RunId, TailnetNodeId,
    WireValidationError,
};
use thiserror::Error;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(8);

/// Maximum simultaneous socket exchanges owned by one transport instance.
///
/// `request_read_only` acquires a permit for the duration of its blocking socket exchange. The
/// caller should still schedule calls through a bounded worker pool so excess calls do not create
/// excess waiting threads.
pub const MAX_CONCURRENT_REQUESTS: usize = 3;

/// Verifies a Tailscale identity against the address returned by `TcpStream::peer_addr()`.
///
/// The address argument must come from the connected socket, never from a message body or from
/// the untrusted discovery hints used to open the connection.
pub trait SocketPeerVerifier: Send + Sync {
    fn verify_socket_peer(&self, actual_socket_peer: SocketAddr, expected_tailnet_id: &TailnetNodeId) -> Result<(), PeerVerificationError>;
}

/// Production peer verifier backed by the local Tailscale CLI.
#[derive(Debug, Clone, Copy, Default)]
pub struct TailscalePeerVerifier;

impl SocketPeerVerifier for TailscalePeerVerifier {
    fn verify_socket_peer(&self, actual_socket_peer: SocketAddr, expected_tailnet_id: &TailnetNodeId) -> Result<(), PeerVerificationError> {
        let observed =
            crate::mesh_discovery::whois_socket_peer(actual_socket_peer).map_err(|_| PeerVerificationError::IdentityUnavailable)?;
        if &observed == expected_tailnet_id {
            Ok(())
        } else {
            Err(PeerVerificationError::IdentityMismatch)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PeerVerificationError {
    #[error("Tailscale could not verify the connected peer identity")]
    IdentityUnavailable,
    #[error("the connected Tailscale peer does not match the selected node")]
    IdentityMismatch,
}

#[derive(Debug, Error)]
pub enum MeshTransportError {
    #[error("the mesh request worker limit has been reached")]
    WorkerLimit,
    #[error("the mesh peer could not be reached")]
    Connect(#[source] io::Error),
    #[error("the mesh socket could not be inspected or configured")]
    Socket(#[source] io::Error),
    #[error(transparent)]
    Peer(#[from] PeerVerificationError),
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error(transparent)]
    InvalidReply(#[from] WireValidationError),
    #[error("a secure mesh request ID could not be generated")]
    RequestId,
}

/// A small, shared concurrency gate for blocking one-shot mesh requests.
#[derive(Clone)]
pub struct MeshTransport {
    verifier: Arc<dyn SocketPeerVerifier>,
    active_requests: Arc<AtomicUsize>,
}

impl Default for MeshTransport {
    fn default() -> Self {
        Self::with_verifier(Arc::new(TailscalePeerVerifier))
    }
}

impl MeshTransport {
    pub fn with_verifier(verifier: Arc<dyn SocketPeerVerifier>) -> Self {
        Self {
            verifier,
            active_requests: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Opens one connection to a discovery-provided address hint, verifies the actual connected
    /// Tailscale peer, and exchanges exactly one node/run-bound read-only request and reply.
    ///
    /// The discovery address is only a route hint. No request bytes are sent until the verifier
    /// accepts the `TcpStream::peer_addr()` identity. The caller must separately ensure that an
    /// authenticated OpenDive pairing and a ScreenRead grant are active.
    pub fn request_read_only(
        &self,
        address_hint: SocketAddr,
        expected_tailnet_id: &TailnetNodeId,
        expected_node_id: NodeId,
        run_id: RunId,
        payload: ReadOnlyDesktopRequest,
    ) -> Result<ReplyEnvelope<ReadOnlyDesktopReply>, MeshTransportError> {
        let _worker = self.try_reserve_worker()?;
        payload.validate()?;

        let mut stream = TcpStream::connect_timeout(&address_hint, CONNECT_TIMEOUT).map_err(MeshTransportError::Connect)?;

        // Always verify the actual connected socket. Never pass the discovery hint or a claimed
        // address from a mesh message to the identity verifier.
        let actual_socket_peer = stream.peer_addr().map_err(MeshTransportError::Socket)?;
        self.verifier.verify_socket_peer(actual_socket_peer, expected_tailnet_id)?;

        let request_id = RequestId::random().map_err(|_| MeshTransportError::RequestId)?;
        let request = RequestEnvelope::new(request_id, expected_node_id, run_id, payload);
        {
            let mut writer = DeadlineWriter {
                stream: &mut stream,
                deadline: Instant::now() + WRITE_TIMEOUT,
            };
            write_json_frame(&mut writer, &request)?;
        }

        let reply: ReplyEnvelope<ReadOnlyDesktopReply> = read_json_frame(&mut DeadlineReader {
            stream: &mut stream,
            deadline: Instant::now() + READ_TIMEOUT,
        })?;
        reply.validate_read_only_for(&request, expected_node_id, run_id)?;
        Ok(reply)
    }

    fn try_reserve_worker(&self) -> Result<WorkerPermit, MeshTransportError> {
        let mut active = self.active_requests.load(Ordering::Acquire);
        loop {
            if active >= MAX_CONCURRENT_REQUESTS {
                return Err(MeshTransportError::WorkerLimit);
            }
            match self
                .active_requests
                .compare_exchange_weak(active, active + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Ok(WorkerPermit(Arc::clone(&self.active_requests))),
                Err(observed) => active = observed,
            }
        }
    }
}

struct WorkerPermit(Arc<AtomicUsize>);

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Reader that keeps the full framed response within one absolute deadline, including partial
/// reads. `TcpStream::set_read_timeout` alone is only a per-system-call timeout.
struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "mesh read deadline elapsed"));
        }
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buffer)
    }
}

/// Writer that keeps the full framed request within one absolute deadline, including partial
/// writes. `TcpStream::set_write_timeout` alone is only a per-system-call timeout.
struct DeadlineWriter<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Write for DeadlineWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "mesh write deadline elapsed"));
        }
        self.stream.set_write_timeout(Some(remaining))?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::thread;

    use opendive_mesh::{ReplyEnvelope, WireValidationError};

    use super::*;

    struct RecordingVerifier {
        accepted_identity: TailnetNodeId,
        reject: bool,
        peers: Mutex<Vec<SocketAddr>>,
    }

    impl RecordingVerifier {
        fn accepting(identity: TailnetNodeId) -> Arc<Self> {
            Arc::new(Self {
                accepted_identity: identity,
                reject: false,
                peers: Mutex::new(Vec::new()),
            })
        }

        fn rejecting(identity: TailnetNodeId) -> Arc<Self> {
            Arc::new(Self {
                accepted_identity: identity,
                reject: true,
                peers: Mutex::new(Vec::new()),
            })
        }

        fn peers(&self) -> Vec<SocketAddr> {
            self.peers.lock().expect("peer mutex poisoned").clone()
        }
    }

    impl SocketPeerVerifier for RecordingVerifier {
        fn verify_socket_peer(
            &self,
            actual_socket_peer: SocketAddr,
            expected_tailnet_id: &TailnetNodeId,
        ) -> Result<(), PeerVerificationError> {
            self.peers.lock().expect("peer mutex poisoned").push(actual_socket_peer);
            if self.reject || expected_tailnet_id != &self.accepted_identity {
                return Err(PeerVerificationError::IdentityMismatch);
            }
            Ok(())
        }
    }

    fn identity(value: &str) -> TailnetNodeId {
        TailnetNodeId::new(value).expect("valid test identity")
    }

    fn node_id(value: u8) -> NodeId {
        NodeId::from_fingerprint([value; 32])
    }

    fn run_id(value: u8) -> RunId {
        RunId::from_bytes([value; 16])
    }

    fn empty_displays() -> ReadOnlyDesktopReply {
        ReadOnlyDesktopReply::Displays { displays: Vec::new() }
    }

    #[test]
    fn exchanges_one_read_only_envelope_and_verifies_actual_socket_peer() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
        let address_hint = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept transport connection");
            let server_endpoint = stream.local_addr().expect("connected server endpoint");
            let request: RequestEnvelope<ReadOnlyDesktopRequest> = read_json_frame(&mut stream).expect("read request frame");
            assert_eq!(request.payload, ReadOnlyDesktopRequest::ListDisplays);
            let reply = ReplyEnvelope::for_request(&request, empty_displays());
            write_json_frame(&mut stream, &reply).expect("write reply frame");
            server_endpoint
        });

        let expected_identity = identity("tailnet-node");
        let verifier = RecordingVerifier::accepting(expected_identity.clone());
        let transport = MeshTransport::with_verifier(verifier.clone());
        let expected_node = node_id(1);
        let expected_run = run_id(2);
        let reply = transport
            .request_read_only(
                address_hint,
                &expected_identity,
                expected_node,
                expected_run,
                ReadOnlyDesktopRequest::ListDisplays,
            )
            .expect("valid one-shot exchange");

        assert_eq!(reply.node_id, expected_node);
        assert_eq!(reply.run_id, expected_run);
        assert!(matches!(reply.payload, ReadOnlyDesktopReply::Displays { displays } if displays.is_empty()));
        assert_eq!(verifier.peers(), vec![server.join().expect("server exchange")]);
    }

    #[test]
    fn verifier_mismatch_closes_socket_before_sending_request_bytes() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
        let address_hint = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept transport connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set test read timeout");
            let server_endpoint = stream.local_addr().expect("connected server endpoint");
            let mut first_byte = [0];
            let count = stream.read(&mut first_byte).expect("observe client close");
            (server_endpoint, count)
        });

        let expected_identity = identity("expected-node");
        let verifier = RecordingVerifier::rejecting(expected_identity.clone());
        let transport = MeshTransport::with_verifier(verifier.clone());
        let result = transport.request_read_only(
            address_hint,
            &expected_identity,
            node_id(3),
            run_id(4),
            ReadOnlyDesktopRequest::ListDisplays,
        );
        assert!(matches!(
            result,
            Err(MeshTransportError::Peer(PeerVerificationError::IdentityMismatch))
        ));

        let (server_endpoint, bytes_read) = server.join().expect("server observed socket close");
        assert_eq!(bytes_read, 0, "the client closed without writing a frame");
        assert_eq!(verifier.peers(), vec![server_endpoint]);
    }

    #[test]
    fn rejects_reply_with_mismatched_run_binding() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
        let address_hint = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept transport connection");
            let request: RequestEnvelope<ReadOnlyDesktopRequest> = read_json_frame(&mut stream).expect("read request frame");
            let mut reply = ReplyEnvelope::for_request(&request, empty_displays());
            reply.run_id = run_id(99);
            write_json_frame(&mut stream, &reply).expect("write mismatched reply frame");
        });

        let expected_identity = identity("reply-node");
        let transport = MeshTransport::with_verifier(RecordingVerifier::accepting(expected_identity.clone()));
        let result = transport.request_read_only(
            address_hint,
            &expected_identity,
            node_id(5),
            run_id(6),
            ReadOnlyDesktopRequest::ListDisplays,
        );

        assert!(matches!(
            result,
            Err(MeshTransportError::InvalidReply(WireValidationError::WrongRun))
        ));
        server.join().expect("server reply");
    }

    #[test]
    fn worker_permits_cap_at_three_and_recover_after_drop() {
        let transport = MeshTransport::with_verifier(RecordingVerifier::accepting(identity("worker-node")));
        let mut permits = (0..MAX_CONCURRENT_REQUESTS)
            .map(|_| transport.try_reserve_worker().expect("reserve available worker"))
            .collect::<Vec<_>>();

        assert!(matches!(transport.try_reserve_worker(), Err(MeshTransportError::WorkerLimit)));
        drop(permits.pop());
        let recovered = transport.try_reserve_worker().expect("slot recovers after permit drop");
        assert!(matches!(transport.try_reserve_worker(), Err(MeshTransportError::WorkerLimit)));
        drop(recovered);
        drop(permits);
        let available = transport.try_reserve_worker().expect("all slots recover after permit drops");
        drop(available);
    }
}
