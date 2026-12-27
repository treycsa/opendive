//! A fleet is enrolled out of band. Tailscale discovery never adds a member.
//! Each installation has a distinct client/server certificate. Peer checks use both
//! the actual socket's Tailscale identity and the certificate pinned for that member.
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use opendive_mesh::TailnetNodeId;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::mesh_discovery::{is_tailscale_address, local_identity, whois_socket_peer};

pub(super) const PORT: u16 = 51235;
const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BODY: usize = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Node {
    pub name: String,
    pub id: TailnetNodeId,
    pub address: IpAddr,
    certificate: Vec<u8>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    local: Node,
    peers: Vec<Node>,
}

pub(super) struct Fleet {
    pub local: Node,
    pub peers: Vec<Node>,
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
}

impl Fleet {
    pub fn load(folder: &Path) -> anyhow::Result<Self> {
        let folder = folder.join("fleet");
        let enrollment = fs::File::open(folder.join("members.json"))?;
        anyhow::ensure!(enrollment.metadata()?.len() <= 128 * 1024);
        let Enrollment { local, peers } = serde_json::from_reader(enrollment.take(128 * 1024))?;
        anyhow::ensure!((1..=12).contains(&peers.len()));
        let mut members = vec![];
        for node in std::iter::once(&local).chain(&peers) {
            anyhow::ensure!(
                is_tailscale_address(node.address)
                    && (1..=32).contains(&node.name.len())
                    && node.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !node.name.eq_ignore_ascii_case("all")
                    && !node.certificate.is_empty()
            );
            anyhow::ensure!(!members.iter().any(|other: &&Node| other.id == node.id
                || other.address == node.address
                || other.name.eq_ignore_ascii_case(&node.name)
                || other.certificate == node.certificate));
            members.push(node);
        }
        let actual = local_identity()
            .ok()
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("local Tailscale identity unavailable"))?;
        anyhow::ensure!(actual.id == local.id && actual.addresses.contains(&local.address));
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(fs::read(folder.join("ca.der"))?))?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cert = vec![CertificateDer::from(local.certificate.clone())];
        let key_path = folder.join("identity.pk8");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            anyhow::ensure!(fs::metadata(&key_path)?.permissions().mode() & 0o077 == 0);
        }
        let key = PrivatePkcs8KeyDer::from(fs::read(key_path)?);
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone()).build()?;
        let server = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(cert.clone(), key.clone_key().into())?;
        let client = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(cert, key.into())?;
        Ok(Self {
            local,
            peers,
            client: Arc::new(client),
            server: Arc::new(server),
        })
    }

    fn identify(&self, socket: &TcpStream) -> anyhow::Result<&Node> {
        let addr = socket.peer_addr()?;
        let node = self
            .peers
            .iter()
            .find(|n| n.address == addr.ip())
            .ok_or_else(|| anyhow::anyhow!("unknown peer"))?;
        anyhow::ensure!(socket.local_addr()?.ip() == self.local.address);
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        socket.set_nodelay(true)?;
        anyhow::ensure!(whois_socket_peer(addr).ok().as_ref() == Some(&node.id));
        Ok(node)
    }

    pub fn connect(&self, node: &Node) -> anyhow::Result<StreamOwned<ClientConnection, TcpStream>> {
        let mut socket = TcpStream::connect_timeout(&SocketAddr::new(node.address, PORT), Duration::from_secs(3))?;
        anyhow::ensure!(self.identify(&socket)?.id == node.id);
        let mut tls = ClientConnection::new(self.client.clone(), ServerName::IpAddress(node.address.into()))?;
        tls.complete_io(&mut socket)?;
        anyhow::ensure!(tls.peer_certificates().and_then(|c| c.first()).map(|c| c.as_ref()) == Some(node.certificate.as_slice()));
        Ok(StreamOwned::new(tls, socket))
    }

    pub fn accept(&self, mut socket: TcpStream) -> anyhow::Result<(&Node, StreamOwned<ServerConnection, TcpStream>)> {
        let node = self.identify(&socket)?;
        let mut tls = ServerConnection::new(self.server.clone())?;
        tls.complete_io(&mut socket)?;
        anyhow::ensure!(tls.peer_certificates().and_then(|c| c.first()).map(|c| c.as_ref()) == Some(node.certificate.as_slice()));
        Ok((node, StreamOwned::new(tls, socket)))
    }
}

pub(super) fn send(stream: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() > MAX_BODY {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()
}

pub(super) fn read<T: DeserializeOwned>(stream: &mut impl Read) -> io::Result<T> {
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix)?;
    let size = u32::from_be_bytes(prefix) as usize;
    if !(1..=MAX_BODY).contains(&size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; size];
    stream.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}
