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
pub(super) const MAX_CAMERA_FRAME_BYTES: usize = 512 * 1024;
pub(super) const MAX_CAMERA_WIDTH: u16 = 640;
pub(super) const MAX_CAMERA_HEIGHT: u16 = 480;

#[derive(Clone, Deserialize)]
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

#[derive(Clone)]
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
        self.identify_with_timeout(socket, TIMEOUT)
    }

    fn identify_with_timeout(&self, socket: &TcpStream, timeout: Duration) -> anyhow::Result<&Node> {
        let addr = socket.peer_addr()?;
        let node = self
            .peers
            .iter()
            .find(|n| n.address == addr.ip())
            .ok_or_else(|| anyhow::anyhow!("unknown peer"))?;
        anyhow::ensure!(socket.local_addr()?.ip() == self.local.address);
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        socket.set_nodelay(true)?;
        anyhow::ensure!(whois_socket_peer(addr).ok().as_ref() == Some(&node.id));
        Ok(node)
    }

    pub fn connect(&self, node: &Node) -> anyhow::Result<StreamOwned<ClientConnection, TcpStream>> {
        self.connect_with_timeout(node, TIMEOUT)
    }

    pub fn connect_with_timeout(&self, node: &Node, timeout: Duration) -> anyhow::Result<StreamOwned<ClientConnection, TcpStream>> {
        anyhow::ensure!(!timeout.is_zero(), "connection timeout must be nonzero");
        let connect_timeout = timeout.min(Duration::from_secs(3));
        let mut socket = TcpStream::connect_timeout(&SocketAddr::new(node.address, PORT), connect_timeout)?;
        anyhow::ensure!(self.identify_with_timeout(&socket, timeout)?.id == node.id);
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

/// Sends one already-bounded JPEG after its small JSON frame descriptor. Camera bytes use a
/// separate record from the JSON protocol so raising this limit cannot affect fleet controls.
pub(super) fn write_camera_jpeg(stream: &mut impl Write, jpeg: &[u8]) -> io::Result<()> {
    if jpeg.len() > MAX_CAMERA_FRAME_BYTES || jpeg_dimensions(jpeg).is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_all(jpeg)?;
    stream.flush()
}

/// Reads exactly the JPEG length from the trusted descriptor only after checking the allocation
/// bound, then validates the encoded dimensions against both the descriptor and preview limits.
pub(super) fn read_camera_jpeg(stream: &mut impl Read, length: usize, width: u16, height: u16) -> io::Result<Vec<u8>> {
    if !(4..=MAX_CAMERA_FRAME_BYTES).contains(&length)
        || width == 0
        || height == 0
        || width > MAX_CAMERA_WIDTH
        || height > MAX_CAMERA_HEIGHT
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut jpeg = vec![0; length];
    stream.read_exact(&mut jpeg)?;
    if jpeg_dimensions(&jpeg) != Some((width, height)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(jpeg)
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u16, u16)> {
    if bytes.len() < 4 || bytes[..2] != [0xff, 0xd8] || bytes[bytes.len() - 2..] != [0xff, 0xd9] {
        return None;
    }
    let mut offset = 2;
    while offset + 4 <= bytes.len() {
        if bytes[offset] != 0xff {
            return None;
        }
        while bytes.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let segment_length = usize::from(u16::from_be_bytes([*bytes.get(offset)?, *bytes.get(offset + 1)?]));
        if segment_length < 2 || offset.checked_add(segment_length)? > bytes.len() {
            return None;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if segment_length < 7 {
                return None;
            }
            let height = u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]);
            let width = u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]);
            return (width > 0 && height > 0 && width <= MAX_CAMERA_WIDTH && height <= MAX_CAMERA_HEIGHT).then_some((width, height));
        }
        offset += segment_length;
    }
    None
}

#[cfg(test)]
mod camera_frame_tests {
    use super::*;

    fn tiny_jpeg() -> Vec<u8> {
        use image::ImageEncoder;

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .write_image(&[32, 64, 128], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        jpeg
    }

    #[test]
    fn jpeg_record_is_bounded_and_matches_its_declared_dimensions() {
        let jpeg = tiny_jpeg();
        let mut wire = Vec::new();
        write_camera_jpeg(&mut wire, &jpeg).unwrap();
        assert_eq!(read_camera_jpeg(&mut wire.as_slice(), jpeg.len(), 1, 1).unwrap(), jpeg);
        assert!(read_camera_jpeg(&mut jpeg.as_slice(), jpeg.len(), 2, 1).is_err());
    }

    #[test]
    fn rejects_oversized_and_malformed_camera_records_before_allocation() {
        let mut empty = [].as_slice();
        assert!(read_camera_jpeg(&mut empty, MAX_CAMERA_FRAME_BYTES + 1, 1, 1).is_err());
        assert!(read_camera_jpeg(&mut empty, 4, MAX_CAMERA_WIDTH + 1, 1).is_err());
        assert!(write_camera_jpeg(&mut Vec::new(), &[0xff, 0xd8, 0xff, 0xd9]).is_err());
    }
}
