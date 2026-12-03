//! Non-secret wallet state: the address and the derivation path.
//!
//! The key lives in the Keychain and is readable only after user presence. The **address**
//! does not need that protection and does need to be available for display, for showing the
//! card and for the delete/replace confirmations — so it lives in a separate file.
//!
//! Two consequences, both deliberate:
//!
//! 1. **The file is not trusted.** Anyone who can write it can claim another address, so the
//!    address is never used without re-deriving it from the key: [`crate::wallet::load`] does
//!    exactly that and refuses on a mismatch (stage 2.5).
//! 2. **The file is still private.** The address is not a secret, but it is the user's
//!    business, so the file is `0600` and the directory `0700`, written atomically.
//!
//! Derivation path is `None` for a raw key import. BIP-39 is a P2 item (`ROADMAP.md`, 9.6),
//! and this field exists so that adding it later does not change the file format.

use std::path::{Path, PathBuf};

use alloy_primitives::Address;
use serde::{Deserialize, Serialize};

use uropay_core::address::parse as parse_address;
use uropay_core::config::default_data_dir;
use uropay_core::secure_fs;
use uropay_core::{Error, Result};

/// Schema version written to and accepted from disk.
pub const WALLET_STATE_VERSION: u32 = 1;

/// Name of the state file inside the app directory.
pub const WALLET_STATE_FILE: &str = "wallet.json";

/// Public, non-secret facts about the stored wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletState {
    /// Address of the stored key. Recomputed from the key before every use.
    pub address: Address,
    /// Derivation path, if the key came from a hierarchy. `None` for a raw import.
    pub derivation_path: Option<String>,
}

impl WalletState {
    /// State of a raw imported key.
    #[must_use]
    pub const fn raw(address: Address) -> Self {
        Self {
            address,
            derivation_path: None,
        }
    }
}

/// The state file.
#[derive(Debug, Clone)]
pub struct StateFile {
    path: PathBuf,
}

impl StateFile {
    /// The file for the current user: `~/Library/Application Support/UroPay/wallet.json`.
    ///
    /// # Errors
    ///
    /// [`Error::ConfigHomeUnknown`] when `HOME` is not set.
    pub fn default_path() -> Result<Self> {
        Ok(Self {
            path: default_data_dir()?.join(WALLET_STATE_FILE),
        })
    }

    /// A file at an explicit path, used by tests.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where this state lives.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the state, or `None` when the file does not exist yet.
    ///
    /// # Errors
    ///
    /// - [`Error::StateRead`] if the file cannot be read;
    /// - [`Error::StateParse`] if the JSON is malformed or has unknown fields;
    /// - [`Error::UnsupportedConfigVersion`] for a file from a newer UroPay;
    /// - [`Error::InvalidAddress`] if the address in the file does not parse.
    pub fn load(&self) -> Result<Option<WalletState>> {
        let bytes = match secure_fs::read_private(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(Error::StateRead {
                    path: self.path.clone(),
                    source,
                })
            }
        };

        let wire: WireState =
            serde_json::from_slice(&bytes).map_err(|source| Error::StateParse {
                path: self.path.clone(),
                source,
            })?;

        if wire.version != WALLET_STATE_VERSION {
            return Err(Error::UnsupportedConfigVersion {
                found: wire.version,
                supported: WALLET_STATE_VERSION,
            });
        }

        Ok(Some(WalletState {
            address: parse_address(&wire.address)?,
            derivation_path: wire.derivation_path,
        }))
    }

    /// Address from the file, without touching the key.
    ///
    /// # Errors
    ///
    /// [`Error::KeyNotFound`] if no state file exists, plus the errors of [`StateFile::load`].
    pub fn address(&self) -> Result<Address> {
        self.load()?
            .map(|state| state.address)
            .ok_or(Error::KeyNotFound)
    }

    /// Writes the state atomically with `0600` permissions.
    ///
    /// # Errors
    ///
    /// [`Error::ConfigPathInvalid`] if the path has no parent, [`Error::StateWrite`] otherwise.
    pub fn save(&self, state: &WalletState) -> Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or(Error::ConfigPathInvalid)?;

        secure_fs::ensure_private_dir(parent).map_err(|source| Error::StateWrite {
            path: parent.to_path_buf(),
            source,
        })?;

        let mut bytes = serde_json::to_vec_pretty(&WireState::from(state)).map_err(|_| {
            Error::StateInvalid {
                reason: "state could not be encoded",
            }
        })?;
        bytes.push(b'\n');

        secure_fs::write_atomic_private(&self.path, &bytes).map_err(|source| Error::StateWrite {
            path: self.path.clone(),
            source,
        })
    }

    /// Removes the state file, if present.
    ///
    /// # Errors
    ///
    /// [`Error::StateWrite`] on any failure other than "already gone".
    pub fn clear(&self) -> Result<()> {
        secure_fs::remove_if_present(&self.path).map_err(|source| Error::StateWrite {
            path: self.path.clone(),
            source,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireState {
    version: u32,
    address: String,
    derivation_path: Option<String>,
}

impl From<&WalletState> for WireState {
    fn from(state: &WalletState) -> Self {
        Self {
            version: WALLET_STATE_VERSION,
            address: state.address.to_string(),
            derivation_path: state.derivation_path.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::{StateFile, WalletState};
    use alloy_primitives::Address;
    use uropay_core::Error;

    fn address() -> Address {
        "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"
            .parse()
            .expect("valid address")
    }

    fn state_in(dir: &TempDir) -> StateFile {
        StateFile::at(dir.path().join("uropay").join("wallet.json"))
    }

    #[test]
    fn missing_file_means_no_state_and_is_not_an_error() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);

        assert_eq!(state.load().expect("load"), None);
        assert!(matches!(state.address(), Err(Error::KeyNotFound)));
        assert!(!state.path().exists());
    }

    #[test]
    fn round_trip_keeps_the_address_and_writes_a_private_file() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);
        let wallet = WalletState::raw(address());

        state.save(&wallet).expect("save");
        assert_eq!(state.load().expect("load"), Some(wallet.clone()));
        assert_eq!(state.address().expect("address"), address());

        let mode = std::fs::metadata(state.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "state file must be owner-only");
    }

    #[test]
    fn derivation_path_survives_the_round_trip() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);
        let wallet = WalletState {
            address: address(),
            derivation_path: Some("m/44'/60'/0'/0/0".to_owned()),
        };

        state.save(&wallet).expect("save");
        assert_eq!(state.load().expect("load"), Some(wallet));
    }

    #[test]
    fn a_newer_version_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);
        std::fs::create_dir_all(state.path().parent().expect("parent")).expect("mkdir");
        std::fs::write(
            state.path(),
            r#"{"version": 99, "address": "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf", "derivation_path": null}"#,
        )
        .expect("write");

        assert!(matches!(
            state.load(),
            Err(Error::UnsupportedConfigVersion {
                found: 99,
                supported: 1
            })
        ));
    }

    #[test]
    fn unknown_fields_and_broken_addresses_are_refused() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);
        std::fs::create_dir_all(state.path().parent().expect("parent")).expect("mkdir");

        std::fs::write(
            state.path(),
            r#"{"version": 1, "address": "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf", "private_key": "0xdead"}"#,
        )
        .expect("write");
        assert!(matches!(state.load(), Err(Error::StateParse { .. })));

        std::fs::write(
            state.path(),
            r#"{"version": 1, "address": "0xnot-an-address", "derivation_path": null}"#,
        )
        .expect("write");
        assert!(matches!(state.load(), Err(Error::InvalidAddress)));
    }

    #[test]
    fn clear_removes_the_file_and_is_idempotent() {
        let dir = TempDir::new().expect("temp dir");
        let state = state_in(&dir);
        state.save(&WalletState::raw(address())).expect("save");

        state.clear().expect("clear");
        assert!(!state.path().exists());
        state.clear().expect("clear again is fine");
    }
}
