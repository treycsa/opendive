//! Bind policy for any future OpenDive mesh listener socket.
//!
//! No listener exists yet: the native app has no companion listener, and the `opendive-mcp`
//! binary is stdio-only, so nothing in this crate opens a network socket today. This module is
//! the single policy a future listener (or a future network MCP transport) must pass before it
//! may bind, so the rules cannot be bypassed or re-invented per call site:
//!
//! - The default is loopback only. A loopback-mode configuration refuses Tailscale addresses
//!   (tailnet exposure is always an explicit opt-in), LAN addresses, and public addresses.
//! - Tailnet mode accepts only Tailscale node addresses: `100.64.0.0/10` for IPv4 and
//!   `fd7a:115c:a1e0::/48` for IPv6, matching `is_tailscale_address` in the native app's
//!   `mesh_discovery` module. The two implementations must stay in sync; the native one is
//!   crate-private, so this crate cannot call it.
//! - Tailnet mode requires a configured authentication token. A listener must refuse to start
//!   without one, and must check every presented token with
//!   [`ValidatedBind::verify_token`] (constant-time comparison).
//! - Binding to an unspecified address (`0.0.0.0` or `::`) is refused in every mode: it would
//!   listen on non-tailnet interfaces too, which this policy can never authorize.
//! - A validated tailnet bind reports [`ValidatedBind::requires_socket_peer_verification`]:
//!   every accepted connection must still be verified against the actual connected socket
//!   through the native `whois_socket_peer` / `SocketPeerVerifier` StableID check before any
//!   request bytes are trusted, and the caller must separately complete the signed OpenDive
//!   pairing handshake and check current controller-side authorization for the session. The
//!   token authenticates the transport, never the OpenDive node by itself.
//!
//! Camera stays out of this transport policy entirely: [`crate::Capability::CameraCapture`] is
//! a distinct capability that the companion never reports or approves in this slice (its only
//! approved set is exactly `ScreenRead`), so no bind mode can grant it.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

use subtle::ConstantTimeEq;
use thiserror::Error;

/// Returns true when `address` is in one of Tailscale's node address ranges:
/// `100.64.0.0/10` (RFC 6598 shared space) for IPv4, or the `fd7a:115c:a1e0::/48` tailnet
/// prefix for IPv6. IPv4-mapped IPv6 addresses are unwrapped first. Keep this in sync with
/// `is_tailscale_address` in the native app's `mesh_discovery` module.
pub fn is_tailscale_address(address: IpAddr) -> bool {
    match normalize(address) {
        IpAddr::V4(address) => {
            let bits = u32::from_be_bytes(address.octets());
            let network = u32::from_be_bytes([100, 64, 0, 0]);
            let mask = u32::MAX << (32 - 10);
            bits & mask == network & mask
        }
        IpAddr::V6(address) => address.octets()[..6] == [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0],
    }
}

fn normalize(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => address.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(address)),
        address => address,
    }
}

/// Which addresses a future mesh listener is allowed to bind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListenerBindMode {
    /// Bind to this machine only. This is the default and the only mode that needs no token.
    #[default]
    Loopback,
    /// Opt-in exposure to this node's tailnet addresses only, always token-authenticated and
    /// always subject to per-connection socket peer verification.
    Tailnet,
}

/// A requested listener bind, before policy validation. The token is a caller-supplied shared
/// secret for the transport; it is never logged (the `Debug` implementation redacts it) and it
/// never substitutes for the signed OpenDive pairing handshake.
#[derive(Clone, PartialEq, Eq)]
pub struct ListenerBindConfig {
    mode: ListenerBindMode,
    address: IpAddr,
    port: u16,
    auth_token: Option<String>,
}

impl fmt::Debug for ListenerBindConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListenerBindConfig")
            .field("mode", &self.mode)
            .field("address", &self.address)
            .field("port", &self.port)
            .field("auth_token", &self.auth_token.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl ListenerBindConfig {
    /// A loopback bind on `127.0.0.1`. No token is required; one may still be configured, in
    /// which case [`ValidatedBind::verify_token`] enforces it.
    pub fn loopback(port: u16) -> Self {
        Self {
            mode: ListenerBindMode::Loopback,
            address: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            port,
            auth_token: None,
        }
    }

    /// An explicit loopback-mode bind to a caller-chosen address, validated by the same rules:
    /// only loopback addresses pass in this mode.
    pub fn in_mode(mode: ListenerBindMode, address: IpAddr, port: u16, auth_token: Option<String>) -> Self {
        Self {
            mode,
            address,
            port,
            auth_token,
        }
    }

    /// An opt-in tailnet bind. `auth_token` must be `Some` and non-empty or
    /// [`Self::validate`] refuses the bind.
    pub fn tailnet(address: IpAddr, port: u16, auth_token: Option<String>) -> Self {
        Self::in_mode(ListenerBindMode::Tailnet, address, port, auth_token)
    }

    pub fn mode(&self) -> ListenerBindMode {
        self.mode
    }

    /// Checks this configuration against the bind policy. A future listener must call this and
    /// refuse to start on any error; it must never bind first and validate later.
    pub fn validate(&self) -> Result<ValidatedBind, BindError> {
        let address = normalize(self.address);
        if address.is_unspecified() {
            return Err(BindError::AddressUnspecified);
        }
        match self.mode {
            ListenerBindMode::Loopback => {
                if is_tailscale_address(address) {
                    return Err(BindError::TailnetOptInRequired);
                }
                if !address.is_loopback() {
                    return Err(BindError::AddressNotLoopback);
                }
            }
            ListenerBindMode::Tailnet => {
                if !is_tailscale_address(address) {
                    return Err(BindError::AddressOutsideTailnet);
                }
                match self.auth_token.as_deref() {
                    Some(token) if !token.is_empty() => {}
                    _ => return Err(BindError::TokenRequired),
                }
            }
        }
        Ok(ValidatedBind {
            socket_address: SocketAddr::new(address, self.port),
            mode: self.mode,
            auth_token: self.auth_token.clone().filter(|token| !token.is_empty()),
        })
    }
}

/// A bind request that passed [`ListenerBindConfig::validate`]. The listener binds exactly
/// [`Self::socket_address`] and applies the authentication and peer-verification requirements
/// reported here.
#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedBind {
    socket_address: SocketAddr,
    mode: ListenerBindMode,
    auth_token: Option<String>,
}

impl fmt::Debug for ValidatedBind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatedBind")
            .field("socket_address", &self.socket_address)
            .field("mode", &self.mode)
            .field("auth_token", &self.auth_token.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl ValidatedBind {
    pub fn socket_address(&self) -> SocketAddr {
        self.socket_address
    }

    pub fn mode(&self) -> ListenerBindMode {
        self.mode
    }

    /// True when a token was configured for this bind. On a tailnet bind this is always true;
    /// validation refuses tokenless tailnet binds. When true, the listener must reject any
    /// connection whose presented token fails [`Self::verify_token`].
    pub fn requires_token_auth(&self) -> bool {
        self.auth_token.is_some()
    }

    /// True when every accepted connection must be verified against the actual connected
    /// socket's Tailscale StableID (the native `whois_socket_peer` / `SocketPeerVerifier`
    /// check) before any request bytes are trusted. Always true for tailnet binds; loopback
    /// binds stay on this machine and do not need it.
    pub fn requires_socket_peer_verification(&self) -> bool {
        self.mode == ListenerBindMode::Tailnet
    }

    /// Constant-time token check. Returns true when no token is configured for this bind, or
    /// when `presented` exactly matches the configured token.
    pub fn verify_token(&self, presented: Option<&str>) -> bool {
        match (&self.auth_token, presented) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(expected), Some(presented)) => expected.as_bytes().ct_eq(presented.as_bytes()).into(),
        }
    }
}

/// Why a requested listener bind was refused. Every variant is a startup refusal: the listener
/// must not bind at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BindError {
    #[error("a mesh listener must not bind to an unspecified address (0.0.0.0 or ::); choose an explicit loopback or Tailscale address")]
    AddressUnspecified,
    #[error("loopback mode only binds to loopback addresses; choose loopback mode's 127.0.0.1 or ::1")]
    AddressNotLoopback,
    #[error("binding to a Tailscale address requires explicitly opting into tailnet mode")]
    TailnetOptInRequired,
    #[error("tailnet mode only binds to Tailscale node addresses (100.64.0.0/10 or fd7a:115c:a1e0::/48)")]
    AddressOutsideTailnet,
    #[error("a tailnet bind requires a configured authentication token; refusing to start without one")]
    TokenRequired,
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::*;

    const PORT: u16 = 51234;
    const TOKEN: &str = "dummy-test-token";

    fn ip(value: &str) -> IpAddr {
        value.parse().expect("valid test IP address")
    }

    #[test]
    fn loopback_is_the_default_mode_and_validates_without_a_token() {
        assert_eq!(ListenerBindMode::default(), ListenerBindMode::Loopback);

        let validated = ListenerBindConfig::loopback(PORT)
            .validate()
            .expect("default loopback bind is valid");
        assert_eq!(validated.socket_address(), SocketAddr::new(ip("127.0.0.1"), PORT));
        assert_eq!(validated.mode(), ListenerBindMode::Loopback);
        assert!(!validated.requires_token_auth());
        assert!(!validated.requires_socket_peer_verification());
        assert!(validated.verify_token(None), "a tokenless loopback bind accepts local callers");
    }

    #[test]
    fn loopback_mode_refuses_tailnet_lan_and_public_addresses() {
        let tailnet = ListenerBindConfig::in_mode(ListenerBindMode::Loopback, ip("100.64.0.1"), PORT, None);
        assert_eq!(tailnet.validate(), Err(BindError::TailnetOptInRequired));

        let lan = ListenerBindConfig::in_mode(ListenerBindMode::Loopback, ip("192.168.1.2"), PORT, None);
        assert_eq!(lan.validate(), Err(BindError::AddressNotLoopback));

        let public = ListenerBindConfig::in_mode(ListenerBindMode::Loopback, ip("8.8.8.8"), PORT, None);
        assert_eq!(public.validate(), Err(BindError::AddressNotLoopback));
    }

    #[test]
    fn tailnet_bind_is_accepted_with_a_token() {
        let validated = ListenerBindConfig::tailnet(ip("100.101.102.103"), PORT, Some(TOKEN.to_owned()))
            .validate()
            .expect("tailnet bind with a token is valid");
        assert_eq!(validated.socket_address(), SocketAddr::new(ip("100.101.102.103"), PORT));
        assert_eq!(validated.mode(), ListenerBindMode::Tailnet);
        assert!(validated.requires_token_auth());
        assert!(validated.requires_socket_peer_verification());
        assert!(validated.verify_token(Some(TOKEN)));
        assert!(!validated.verify_token(Some("wrong-token")));
        assert!(!validated.verify_token(None));
    }

    #[test]
    fn tailnet_ipv6_bind_is_accepted_with_a_token() {
        let validated = ListenerBindConfig::tailnet(ip("fd7a:115c:a1e0::1"), PORT, Some(TOKEN.to_owned()))
            .validate()
            .expect("tailnet IPv6 bind with a token is valid");
        assert_eq!(validated.socket_address(), SocketAddr::new(ip("fd7a:115c:a1e0::1"), PORT));
        assert!(validated.requires_socket_peer_verification());
    }

    #[test]
    fn tailnet_bind_is_refused_without_a_token() {
        let missing = ListenerBindConfig::tailnet(ip("100.64.0.1"), PORT, None);
        assert_eq!(missing.validate(), Err(BindError::TokenRequired));

        let empty = ListenerBindConfig::tailnet(ip("100.64.0.1"), PORT, Some(String::new()));
        assert_eq!(
            empty.validate(),
            Err(BindError::TokenRequired),
            "an empty token is not a configured token"
        );
    }

    #[test]
    fn unspecified_addresses_are_refused_in_every_mode() {
        for mode in [ListenerBindMode::Loopback, ListenerBindMode::Tailnet] {
            for address in ["0.0.0.0", "::"] {
                let config = ListenerBindConfig::in_mode(mode, ip(address), PORT, Some(TOKEN.to_owned()));
                assert_eq!(config.validate(), Err(BindError::AddressUnspecified), "{address} in {mode:?} mode");
            }
        }
    }

    #[test]
    fn tailnet_mode_refuses_loopback_lan_and_public_addresses() {
        for address in ["127.0.0.1", "192.168.1.2", "8.8.8.8"] {
            let config = ListenerBindConfig::tailnet(ip(address), PORT, Some(TOKEN.to_owned()));
            assert_eq!(config.validate(), Err(BindError::AddressOutsideTailnet), "{address}");
        }
    }

    #[test]
    fn tailscale_address_ranges_match_the_native_discovery_ranges() {
        for (address, expected) in [
            ("100.64.0.0", true),
            ("100.127.255.255", true),
            ("100.128.0.0", false),
            ("100.63.255.255", false),
            ("::ffff:100.64.0.1", true),
            ("fd7a:115c:a1e0::abcd", true),
            ("fd7a:115c:a1e1::1", false),
            ("127.0.0.1", false),
            ("8.8.8.8", false),
        ] {
            assert_eq!(is_tailscale_address(ip(address)), expected, "{address}");
        }
    }

    #[test]
    fn debug_output_redacts_the_token() {
        let config = ListenerBindConfig::tailnet(ip("100.64.0.1"), PORT, Some(TOKEN.to_owned()));
        assert!(!format!("{config:?}").contains(TOKEN));
        let validated = config.validate().expect("valid tailnet bind");
        assert!(!format!("{validated:?}").contains(TOKEN));
    }
}
