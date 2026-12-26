//! OS-protected identity storage for a future, explicitly started mesh pairing flow.
//!
//! Merely launching OpenDive never creates a mesh identity. The pairing UI should call
//! [`MeshIdentityStore::load_or_create_for_pairing`] only after the user chooses to pair.

use std::fs::{self, File, OpenOptions};
use std::sync::{Mutex, PoisonError};

use opendive_mesh::IdentityKeyPair;
use zeroize::Zeroizing;

const SERVICE: &str = "com.opendive.app";
const ACCOUNT: &str = "mesh-identity-v1";
const SEED_HEX_LENGTH: usize = 64;

static IDENTITY_GATE: Mutex<()> = Mutex::new(());

/// Loads or creates the stable Ed25519 identity used by a locally approved pairing flow.
///
/// Windows Credential Manager and macOS Keychain are the only supported stores. This fails
/// closed on other platforms instead of writing a private key to a plain file.
pub struct MeshIdentityStore;

impl MeshIdentityStore {
    /// Loads the existing identity, or creates one when the explicit pairing flow requests it.
    pub fn load_or_create_for_pairing() -> Result<IdentityKeyPair, String> {
        // The OS file lock serializes separate app processes; the mutex also serializes threads.
        // The lock file contains no identity material and the OS releases its lock on process exit.
        let lock_file = identity_lock_file()?;
        lock_file.lock().map_err(|_| "The secure mesh identity store is busy.".to_owned())?;

        let entry = keyring::Entry::new(SERVICE, ACCOUNT)
            .map_err(|_| "The secure mesh identity store is unavailable on this device.".to_owned())?;
        load_or_create_serialized(&entry, &IDENTITY_GATE)
    }
}

trait IdentityCredentials {
    fn get_password(&self) -> Result<Option<Zeroizing<String>>, String>;
    fn set_password(&self, password: &str) -> Result<(), String>;
}

impl IdentityCredentials for keyring::Entry {
    fn get_password(&self) -> Result<Option<Zeroizing<String>>, String> {
        match keyring::Entry::get_password(self) {
            Ok(password) => Ok(Some(Zeroizing::new(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err("The secure mesh identity could not be read.".to_owned()),
        }
    }

    fn set_password(&self, password: &str) -> Result<(), String> {
        keyring::Entry::set_password(self, password).map_err(|_| "The secure mesh identity could not be saved.".to_owned())
    }
}

fn load_or_create_serialized(credentials: &impl IdentityCredentials, gate: &Mutex<()>) -> Result<IdentityKeyPair, String> {
    let _guard = gate.lock().unwrap_or_else(PoisonError::into_inner);
    match credentials.get_password()? {
        Some(password) => decode_identity(password),
        None => create_identity(credentials),
    }
}

fn identity_lock_file() -> Result<File, String> {
    let data_directory =
        dirs::data_local_dir().ok_or_else(|| "The secure mesh identity store is unavailable on this device.".to_owned())?;
    let app_directory = data_directory.join(SERVICE);
    fs::create_dir_all(&app_directory).map_err(|_| "The secure mesh identity store is unavailable on this device.".to_owned())?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(app_directory.join("mesh-identity.lock"))
        .map_err(|_| "The secure mesh identity store is unavailable on this device.".to_owned())
}

fn create_identity(credentials: &impl IdentityCredentials) -> Result<IdentityKeyPair, String> {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).map_err(|_| "A secure mesh identity could not be generated.".to_owned())?;

    // Build from a copy because IdentityKeyPair::from_seed deliberately clears its input.
    let mut identity_seed = *seed;
    let identity =
        IdentityKeyPair::from_seed(&mut identity_seed).map_err(|_| "A secure mesh identity could not be generated.".to_owned())?;
    let encoded = Zeroizing::new(encode_seed(&seed));
    credentials.set_password(encoded.as_str())?;
    Ok(identity)
}

fn decode_identity(password: Zeroizing<String>) -> Result<IdentityKeyPair, String> {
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use zeroize::Zeroizing;

    use super::{IdentityCredentials, decode_seed, encode_seed, load_or_create_serialized};

    #[derive(Default)]
    struct FakeCredentials {
        password: Mutex<Option<String>>,
        writes: AtomicUsize,
    }

    impl IdentityCredentials for FakeCredentials {
        fn get_password(&self) -> Result<Option<Zeroizing<String>>, String> {
            Ok(self.password.lock().expect("credential lock").clone().map(Zeroizing::new))
        }

        fn set_password(&self, password: &str) -> Result<(), String> {
            *self.password.lock().expect("credential lock") = Some(password.to_owned());
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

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

    #[test]
    fn simultaneous_first_pairing_requests_return_the_persisted_identity() {
        let credentials = Arc::new(FakeCredentials::default());
        let gate = Arc::new(Mutex::new(()));
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let credentials = Arc::clone(&credentials);
                let gate = Arc::clone(&gate);
                thread::spawn(move || load_or_create_serialized(credentials.as_ref(), gate.as_ref()).expect("mesh identity"))
            })
            .collect();
        let identities: Vec<_> = workers.into_iter().map(|worker| worker.join().expect("worker")).collect();

        assert_eq!(identities.len(), 2);
        assert_eq!(identities[0].node_id(), identities[1].node_id());
        assert_eq!(credentials.writes.load(Ordering::SeqCst), 1);
    }
}
