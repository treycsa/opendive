//! OS-protected identity storage for a future, explicitly started mesh pairing flow.
//!
//! Merely launching OpenDive never creates a mesh identity. The pairing UI should call
//! [`MeshIdentityStore::load_or_create_for_pairing`] only after the user chooses to pair.

use opendive_mesh::IdentityKeyPair;
use zeroize::Zeroizing;

const SERVICE: &str = "com.opendive.app";
const ACCOUNT: &str = "mesh-identity-v1";
const SEED_HEX_LENGTH: usize = 64;

/// Loads or creates the stable Ed25519 identity used by a locally approved pairing flow.
///
/// Windows Credential Manager and macOS Keychain are the only supported stores. This fails
/// closed on other platforms instead of writing a private key to a plain file.
pub struct MeshIdentityStore;

impl MeshIdentityStore {
    /// Loads the existing identity, or creates one when the explicit pairing flow requests it.
    pub fn load_or_create_for_pairing() -> Result<IdentityKeyPair, String> {
        let entry = keyring::Entry::new(SERVICE, ACCOUNT)
            .map_err(|_| "The secure mesh identity store is unavailable on this device.".to_owned())?;

        match entry.get_password() {
            Ok(password) => decode_identity(password),
            Err(keyring::Error::NoEntry) => create_identity(&entry),
            Err(_) => Err("The secure mesh identity could not be read.".to_owned()),
        }
    }
}

fn create_identity(entry: &keyring::Entry) -> Result<IdentityKeyPair, String> {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).map_err(|_| "A secure mesh identity could not be generated.".to_owned())?;

    // Build from a copy because IdentityKeyPair::from_seed deliberately clears its input.
    let mut identity_seed = *seed;
    let identity =
        IdentityKeyPair::from_seed(&mut identity_seed).map_err(|_| "A secure mesh identity could not be generated.".to_owned())?;
    let encoded = Zeroizing::new(encode_seed(&seed));
    entry
        .set_password(encoded.as_str())
        .map_err(|_| "The secure mesh identity could not be saved.".to_owned())?;
    Ok(identity)
}

fn decode_identity(password: String) -> Result<IdentityKeyPair, String> {
    let password = Zeroizing::new(password);
    let mut seed = decode_seed(password.as_str())?;
    IdentityKeyPair::from_seed(&mut seed).map_err(|_| "The stored mesh identity is invalid.".to_owned())
}

fn encode_seed(seed: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(SEED_HEX_LENGTH);
    for byte in seed {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

fn decode_seed(encoded: &str) -> Result<Zeroizing<[u8; 32]>, String> {
    if encoded.len() != SEED_HEX_LENGTH {
        return Err("The stored mesh identity is invalid.".to_owned());
    }
    let mut seed = Zeroizing::new([0u8; 32]);
    for (index, pair) in encoded.as_bytes().chunks_exact(2).enumerate() {
        let high = hex_value(pair[0]).ok_or_else(|| "The stored mesh identity is invalid.".to_owned())?;
        let low = hex_value(pair[1]).ok_or_else(|| "The stored mesh identity is invalid.".to_owned())?;
        seed[index] = (high << 4) | low;
    }
    Ok(seed)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_seed, encode_seed};

    #[test]
    fn seed_round_trips_through_keyring_encoding() {
        let seed = std::array::from_fn(|index| index as u8);
        assert_eq!(*decode_seed(&encode_seed(&seed)).expect("valid encoded seed"), seed);
    }

    #[test]
    fn malformed_keyring_values_are_rejected() {
        assert!(decode_seed("short").is_err());
        assert!(decode_seed(&"z".repeat(64)).is_err());
    }
}
