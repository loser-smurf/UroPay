//! Ethereum addresses and recipients.
//!
//! Alloy's [`Address`] is the only address type in the codebase: no component
//! passes addresses around as `String`. Text is parsed exactly once, at the edge,
//! with EIP-55 checksum validation, and after that the type system carries it.
//!
//! A mistyped checksum almost always means a mistyped address, so a mixed-case
//! address with a broken checksum is rejected rather than silently accepted.

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};

pub use alloy_primitives::Address;

/// Parses a `0x`-prefixed, 40-digit hex address.
///
/// Checksum handling:
/// - all-lowercase and all-uppercase input is accepted (nothing to verify);
/// - mixed-case input must be a valid EIP-55 checksum, otherwise it is rejected.
///
/// # Errors
///
/// Returns [`Error::InvalidAddress`] for wrong prefix, wrong length, non-hex
/// characters, or a broken mixed-case checksum.
pub fn parse(input: &str) -> Result<Address> {
    let trimmed = input.trim();
    let body = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .ok_or(Error::InvalidAddress)?;

    if body.len() != 40 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::InvalidAddress);
    }

    let address = Address::from_str(body).map_err(|_| Error::InvalidAddress)?;

    let has_upper = body.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = body.bytes().any(|b| b.is_ascii_lowercase());
    if has_upper && has_lower && address.to_checksum(None) != trimmed {
        return Err(Error::InvalidAddress);
    }

    Ok(address)
}

/// Where funds are sent.
///
/// A distinct type from a bare [`Address`] so that "the recipient of this transfer"
/// cannot be confused with "the token contract" or "the router".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Recipient(Address);

impl Recipient {
    /// Wraps a checked address.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ZeroRecipient`] for the zero address, which can never
    /// receive funds.
    pub fn new(address: Address) -> Result<Self> {
        if address.is_zero() {
            Err(Error::ZeroRecipient)
        } else {
            Ok(Self(address))
        }
    }

    /// The underlying address.
    #[must_use]
    pub const fn address(self) -> Address {
        self.0
    }
}

impl FromStr for Recipient {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(parse(s)?)
    }
}

impl fmt::Display for Recipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_checksum(None))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{parse, Address, Recipient};
    use crate::error::Error;

    /// A well-known address with a valid EIP-55 checksum.
    const CHECKSUMMED: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";

    #[test]
    fn parses_a_checksummed_address() {
        let address = parse(CHECKSUMMED);
        assert_eq!(
            address.expect("valid address").to_checksum(None),
            CHECKSUMMED
        );
    }

    #[test]
    fn parses_lowercase_and_uppercase_without_checksum() {
        assert!(parse("0xd8da6bf26964af9d7eed9e03e53415d37aa96045").is_ok());
        assert!(parse("0XD8DA6BF26964AF9D7EED9E03E53415D37AA96045").is_ok());
    }

    #[test]
    fn rejects_a_broken_mixed_case_checksum() {
        let broken = "0xD8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
        assert!(matches!(parse(broken), Err(Error::InvalidAddress)));
    }

    #[test]
    fn rejects_wrong_prefix_length_and_non_hex() {
        assert!(parse("d8da6bf26964af9d7eed9e03e53415d37aa96045").is_err());
        assert!(parse("0xd8da6bf26964af9d7eed9e03e53415d37aa9604").is_err());
        assert!(parse("0xd8da6bf26964af9d7eed9e03e53415d37aa9604z").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn trims_surrounding_whitespace() {
        assert!(parse(&format!("  {CHECKSUMMED}  ")).is_ok());
    }

    #[test]
    fn zero_address_is_not_a_recipient() {
        assert!(matches!(
            "0x0000000000000000000000000000000000000000".parse::<Recipient>(),
            Err(Error::ZeroRecipient)
        ));
    }

    #[test]
    fn recipient_displays_as_checksummed() {
        let recipient: Recipient = CHECKSUMMED.parse().expect("valid address");
        assert_eq!(recipient.to_string(), CHECKSUMMED);
        assert_eq!(recipient.address(), parse(CHECKSUMMED).expect("valid"));
        assert_ne!(recipient.address(), Address::ZERO);
    }
}
