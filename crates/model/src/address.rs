//! The address of a server a person runs or rents, checked before a key or a picture goes there.

use std::net::IpAddr;

use url::{Host, Url};

/// What is at the end of an address copied whole from a server's guide.
const CHAT: &str = "/chat/completions";

/// The address as it is kept: with no space around it, no slash at the end and no
/// `/chat/completions`. `Err` is what to write instead, in words for a person.
pub(crate) fn checked(written: &str) -> Result<String, &'static str> {
    let written = written.trim();
    if written.is_empty() {
        return Err("Enter the server's address.");
    }
    let url = Url::parse(written)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or("Enter the full address, such as http://localhost:1234/v1")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the name and password from the address. Enter a key in the Key field.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Remove the ? or # from the address, and everything after it.");
    }
    if url.scheme() == "http" && !on_this_computer(&url) {
        return Err("Use https:// for a server on another computer. http:// works only on this computer.");
    }
    let address = url.as_str().trim_end_matches('/');
    Ok(address.strip_suffix(CHAT).unwrap_or(address).trim_end_matches('/').to_owned())
}

/// Whether what is sent to `address` never leaves this computer.
pub(crate) fn is_local(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| on_this_computer(&url))
}

/// Whether `address` names a literal loopback IP, written as numbers: `127.0.0.1`, `::1` and
/// their kin. A host name never counts, not even `localhost`: a name can be made to point
/// elsewhere, and an address written as numbers cannot. What must never leave this computer
/// is checked with this, not with [`is_local`].
pub(crate) fn is_literal_loopback(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        _ => false,
    })
}

fn on_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}
