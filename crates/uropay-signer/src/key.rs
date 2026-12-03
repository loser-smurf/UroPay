//! Wallet key: parsing, validation and public address derivation.
//!
//! This module is the only place in UroPay that holds a private key in memory. The
//! rules it implements, all tested:
//!
//! - a key is accepted **only** as 32 bytes of hex that form a valid secp256k1
//!   scalar (`0 < k < n`); hex of the right length but outside the curve is rejected,
//!   not "fixed up";
//! - the type wipes its bytes on drop and never prints them: no `Display`, no
//!   `Serialize`, `Debug` is `<redacted>`;
//! - the address is derived from the key, never taken from input, so a stored address
//!   can be checked against the key that is actually going to sign.
//!
//! Secure input and Keychain storage are stage 2.4: this module never touches the
//! disk, the network or the OS keychain.

use std::fmt;

use alloy_primitives::{keccak256, Address};
use k256::ecdsa::SigningKey;
use uropay_core::{Error, Result};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Number of bytes in a secp256k1 private key.
pub const PRIVATE_KEY_LEN: usize = 32;

/// Number of hex digits in a private key, without the `0x` prefix.
pub const PRIVATE_KEY_HEX_LEN: usize = 2 * PRIVATE_KEY_LEN;

/// An Ethereum private key.
///
/// Not `Clone`, not `Copy`, not `Serialize`: a secret that is easy to duplicate is a
/// secret that ends up in two places. Bytes are wiped on drop; the only way in is
/// [`WalletKey::parse`] or [`WalletKey::from_bytes`], both of which validate.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct WalletKey([u8; PRIVATE_KEY_LEN]);

impl WalletKey {
    /// Parses a hex private key, with or without a `0x` prefix.
    ///
    /// Surrounding whitespace is ignored; everything else is not: wrong length,
    /// non-hex characters and out-of-range scalars are all rejected.
    ///
    /// The caller owns the input buffer. If it came from a terminal or a clipboard,
    /// the caller is responsible for wiping it — see stage 2.4.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPrivateKey`] for anything that is not a valid secp256k1 scalar.
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        let body = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);

        if body.len() != PRIVATE_KEY_HEX_LEN {
            return Err(Error::InvalidPrivateKey);
        }

        let mut bytes = [0u8; PRIVATE_KEY_LEN];
        let mut decoded = true;
        for (slot, chunk) in bytes.iter_mut().zip(body.as_bytes().chunks_exact(2)) {
            match chunk {
                [high, low] => match (hex_digit(*high), hex_digit(*low)) {
                    (Some(high), Some(low)) => *slot = (high << 4) | low,
                    _ => decoded = false,
                },
                _ => decoded = false,
            }
            if !decoded {
                break;
            }
        }

        if !decoded {
            // Не оставлять полураспознанный ключ в стеке.
            bytes.zeroize();
            return Err(Error::InvalidPrivateKey);
        }

        Self::from_bytes(bytes)
    }

    /// Wraps raw key bytes after checking they are on the curve.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPrivateKey`] for zero and for scalars at or above the group
    /// order `n`. The buffer is wiped before returning the error.
    pub fn from_bytes(mut bytes: [u8; PRIVATE_KEY_LEN]) -> Result<Self> {
        if SigningKey::from_slice(&bytes).is_err() {
            bytes.zeroize();
            return Err(Error::InvalidPrivateKey);
        }
        Ok(Self(bytes))
    }

    /// The key bytes, borrowed.
    ///
    /// Used to hand the secret to a [`crate::KeychainStore`] without making another copy.
    /// The borrow is as narrow as the caller makes it; nothing here extends its lifetime.
    #[must_use]
    pub fn as_secret_bytes(&self) -> &[u8; PRIVATE_KEY_LEN] {
        &self.0
    }

    /// Copies a key out of a borrowed buffer, validating it on the way.
    ///
    /// Preferred over [`WalletKey::from_bytes`] when the input is a `&[u8]`: a `[u8; 32]` is
    /// `Copy`, so passing an array by value would leave a second unerased copy in the caller's
    /// stack frame. Here the only copy is the one inside `WalletKey`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPrivateKey`] for a wrong length or an off-curve scalar.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != PRIVATE_KEY_LEN {
            return Err(Error::InvalidPrivateKey);
        }

        // Validate first, so the copy below only happens for a real key.
        SigningKey::from_slice(bytes).map_err(|_| Error::InvalidPrivateKey)?;

        let mut array = [0u8; PRIVATE_KEY_LEN];
        array.copy_from_slice(bytes);
        Ok(Self(array))
    }

    /// Public address derived from the key.
    ///
    /// `keccak256` of the uncompressed public key without the `04` prefix, last 20 bytes.
    /// The address is always computed from the key, never accepted from input.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPrivateKey`] if the stored bytes somehow stopped being a valid
    /// scalar. Cannot happen for a constructed `WalletKey`; returned instead of a panic
    /// so a corrupted in-memory state can never produce a plausible-looking address.
    pub fn address(&self) -> Result<Address> {
        let signing_key = SigningKey::from_slice(&self.0).map_err(|_| Error::InvalidPrivateKey)?;
        let encoded = signing_key.verifying_key().to_encoded_point(false);
        let hash = keccak256(&encoded.as_bytes()[1..]);
        Ok(Address::from_slice(&hash[12..]))
    }

    /// Checks that the key belongs to `expected`, the address stored on disk.
    ///
    /// # Errors
    ///
    /// [`Error::AddressMismatch`] when the addresses differ. Neither address is included
    /// in the message: the card on screen shows them, the log must not.
    pub fn verify_address(&self, expected: Address) -> Result<()> {
        if self.address()? == expected {
            Ok(())
        } else {
            Err(Error::AddressMismatch)
        }
    }
}

impl fmt::Debug for WalletKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WalletKey(<redacted>)")
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::Address;

    use super::WalletKey;
    use uropay_core::Error;

    /// secp256k1 group order `n`: a scalar equal to it is not a valid key.
    const GROUP_ORDER: &str = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141";

    fn address_of(hex: &str) -> Address {
        WalletKey::parse(hex)
            .expect("valid key")
            .address()
            .expect("address")
    }

    #[test]
    fn derives_the_known_address_for_key_one() {
        let key = format!("{:0>64}", "1");
        assert_eq!(
            address_of(&key),
            "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"
                .parse::<Address>()
                .expect("known address")
        );
    }

    #[test]
    fn derives_the_known_address_for_key_two() {
        let key = format!("{:0>64}", "2");
        assert_eq!(
            address_of(&key),
            "0x2B5AD5c4795c026514f8317c7a215E218DcCD6cF"
                .parse::<Address>()
                .expect("known address")
        );
    }

    #[test]
    fn accepts_0x_uppercase_and_surrounding_whitespace() {
        let bare = format!("{:0>64}", "abc");
        let upper = format!("0x{}", bare.to_uppercase());

        let a = WalletKey::parse(&bare).expect("bare").address().expect("a");
        let b = WalletKey::parse(&upper)
            .expect("uppercase")
            .address()
            .expect("b");
        let c = WalletKey::parse(&format!("  0x{bare}  "))
            .expect("whitespace")
            .address()
            .expect("c");

        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn rejects_malformed_hex() {
        for bad in [
            "",
            "0x",
            "0x0",
            &"0".repeat(63),
            &"0".repeat(65),
            &format!("{}z", "0".repeat(63)),
            &format!("0x{}", "0".repeat(63)),
        ] {
            assert!(
                matches!(WalletKey::parse(bad), Err(Error::InvalidPrivateKey)),
                "expected rejection of {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_keys_outside_the_curve() {
        let zero = "0".repeat(64);
        let order = GROUP_ORDER;
        let above_order = "f".repeat(64);

        for bad in [zero.as_str(), order, above_order.as_str()] {
            assert!(
                matches!(WalletKey::parse(bad), Err(Error::InvalidPrivateKey)),
                "expected rejection of scalar {bad}"
            );
        }
    }

    #[test]
    fn the_largest_valid_scalar_is_n_minus_one() {
        // n - 1
        let max_valid = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140";
        assert!(WalletKey::parse(max_valid).is_ok());
    }

    #[test]
    fn verifies_a_matching_address_and_refuses_a_foreign_one() {
        let key = WalletKey::parse(&format!("{:0>64}", "1")).expect("valid");
        let own = key.address().expect("address");

        assert!(key.verify_address(own).is_ok());

        let foreign = Address::from_slice(&[0x11; 20]);
        assert!(matches!(
            key.verify_address(foreign),
            Err(Error::AddressMismatch)
        ));
    }

    #[test]
    fn address_is_always_twenty_bytes_and_not_zero() {
        let address = address_of(&format!("{:0>64}", "1"));
        assert_eq!(address.as_slice().len(), 20);
        assert!(!address.is_zero());
    }

    #[test]
    fn the_key_type_is_zeroize_on_drop_by_construction() {
        // Компилируется только если типа реализует трейт: страховка от «убрали derive».
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<WalletKey>();
    }

    #[test]
    fn zeroize_erases_the_bytes_the_key_owns() {
        use zeroize::Zeroize as _;

        let mut key = WalletKey::parse(&format!("{:0>64}", "1")).expect("valid");
        assert!(key.as_secret_bytes().iter().any(|byte| *byte != 0));

        key.zeroize();
        assert_eq!(key.as_secret_bytes(), &[0u8; 32], "bytes must be wiped");
    }

    #[test]
    fn debug_never_prints_the_key() {
        let key = WalletKey::parse(&format!("{:0>64}", "abc")).expect("valid");
        let debug = format!("{key:?}");

        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("abc"));
        assert!(!debug.to_lowercase().contains(&"0".repeat(8)));
    }

    #[test]
    fn the_same_key_in_two_forms_gives_the_same_address() {
        let bare = format!("{:0>64}", "1234");
        let with_prefix = format!("0x{bare}");

        let a = WalletKey::parse(&bare).expect("bare").address().expect("a");
        let b = WalletKey::parse(&with_prefix)
            .expect("prefixed")
            .address()
            .expect("b");

        assert_eq!(a, b);
    }
}
