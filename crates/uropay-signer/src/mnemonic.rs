//! BIP-39 import: a phrase is turned into one derived key and then dropped (stage 9.6).
//!
//! What this module guarantees:
//!
//! - the derivation is done by `alloy-signer-local` on top of `coins-bip32`/`coins-bip39`;
//!   no hand-written cryptography, no custom curve arithmetic;
//! - the phrase arrives in [`Zeroizing`] and is not copied into any long-lived field;
//! - the caller gets a [`WalletKey`], which is itself zeroizing on drop; the phrase, the
//!   seed and the intermediate signer are not stored, logged or returned;
//! - the derivation path is validated before use, so a typo cannot silently derive a
//!   different account than the one shown on the card.
//!
//! Only the derived private key reaches the existing Keychain path (`wallet::import`);
//! nothing in this module writes to disk.

use alloy_signer_local::coins_bip39::English;
use alloy_signer_local::MnemonicBuilder;
use zeroize::Zeroizing;

use uropay_core::{Error, Result};

use crate::key::WalletKey;

/// The usual Ethereum account path.
pub const ETH_DERIVATION_PATH: &str = "m/44'/60'/0'/0/0";
/// Longest accepted path, in bytes.
pub const MAX_PATH_BYTES: usize = 128;

/// Validates a BIP-32 derivation path string.
///
/// # Errors
///
/// [`Error::SettingInvalid`] for a path that is empty, too long, not starting with `m`,
/// not made of `/`-separated `u32` components, or containing anything but digits and one
/// optional `'` per component.
pub fn validate_path(path: &str) -> Result<()> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_BYTES || !trimmed.starts_with("m/") {
        return Err(Error::SettingInvalid {
            reason: "the derivation path must look like m/44'/60'/0'/0/0",
        });
    }
    let components: Vec<&str> = trimmed.split('/').skip(1).collect();
    if components.is_empty() || components.len() > 10 {
        return Err(Error::SettingInvalid {
            reason: "the derivation path has an impossible depth",
        });
    }
    for component in components {
        let digits = component.strip_suffix('\'').unwrap_or(component);
        if digits.is_empty()
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
            || digits.parse::<u32>().is_err()
        {
            return Err(Error::SettingInvalid {
                reason: "the derivation path has an invalid component",
            });
        }
    }
    Ok(())
}

/// Derives the private key for `path` from `phrase`.
///
/// # Errors
///
/// [`Error::SettingInvalid`] for an invalid path, [`Error::InvalidPrivateKey`] for a phrase
/// that the BIP-39 library rejects. The error never contains the phrase.
pub fn derive(phrase: &Zeroizing<String>, path: &str) -> Result<WalletKey> {
    validate_path(path)?;

    let signer = MnemonicBuilder::<English>::default()
        .phrase(phrase.trim())
        .derivation_path(path)
        .map_err(|_| Error::SettingInvalid {
            reason: "the derivation path is not supported",
        })?
        .build()
        .map_err(|_| Error::InvalidPrivateKey)?;

    let derived = signer.to_bytes();
    let mut bytes = [0u8; alloy_primitives::B256::len_bytes()];
    bytes.copy_from_slice(derived.as_slice());
    WalletKey::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use zeroize::Zeroizing;

    use super::{derive, validate_path, ETH_DERIVATION_PATH};
    use uropay_core::{Error, ErrorKind};

    /// BIP-39 test vector: the canonical "abandon … about" phrase.
    const VECTOR: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    /// The account this phrase derives at m/44'/60'/0'/0/0. Public test vector.
    const VECTOR_ADDRESS: &str = "0x9858EfFD232B4033E47d90003D41EC34EcaEda94";

    fn phrase() -> Zeroizing<String> {
        Zeroizing::new(VECTOR.to_owned())
    }

    #[test]
    fn the_standard_vector_derives_the_known_account() {
        let key = derive(&phrase(), ETH_DERIVATION_PATH).expect("derive");
        assert_eq!(
            key.address().expect("address").to_checksum(None),
            VECTOR_ADDRESS
        );
    }

    #[test]
    fn a_different_path_derives_a_different_account() {
        let first = derive(&phrase(), "m/44'/60'/0'/0/0").expect("first");
        let second = derive(&phrase(), "m/44'/60'/0'/0/1").expect("second");
        assert_ne!(
            first.address().expect("first"),
            second.address().expect("second")
        );
    }

    #[test]
    fn a_bad_phrase_is_refused_without_echoing_it() {
        let error = derive(
            &Zeroizing::new("abandon abandon".to_owned()),
            ETH_DERIVATION_PATH,
        )
        .expect_err("bad phrase");
        assert_eq!(error.kind(), ErrorKind::Security);
        let text = error.to_string();
        assert!(!text.contains("abandon"), "{text}");
    }

    #[test]
    fn paths_are_validated_strictly() {
        for good in ["m/44'/60'/0'/0/0", "m/0", "m/44'/60'/0'/0/15"] {
            assert!(validate_path(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "m",
            "m/",
            "m//0",
            "M/44'/60'",
            "m/44'/x'/0",
            "m/44'/60'/0'/0/0/0/0/0/0/0/0",
            "m/44'/60'/0'/0/0x1",
            "m/-1",
        ] {
            assert!(validate_path(bad).is_err(), "{bad:?}");
        }
        assert_eq!(validate_path("").unwrap_err().kind(), ErrorKind::System);
        assert!(matches!(
            validate_path("m/44'/x").unwrap_err(),
            Error::SettingInvalid {
                reason: "the derivation path has an invalid component"
            }
        ));
    }
}
