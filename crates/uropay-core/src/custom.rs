//! User-added tokens: stored only after a contract check, never called "safe" (stage 9.4).
//!
//! The rule of this module is what it refuses to claim. A token contract can lie in its
//! `symbol`, take a fee on transfer, limit who may send it or change its rules later; none
//! of that is verifiable from a single read. So a token added here is always
//! [`Risk::Unverified`] unless a check explicitly failed, in which case it is [`Risk::Suspicious`]
//! and is not added at all.
//!
//! Address checks are strict: a custom token must be a non-zero EIP-55 address, distinct
//! from the built-in tokens and from other entries. Nothing here invents an address.

use serde::{Deserialize, Serialize};

use crate::{Error, Recipient, Result, Token};

/// Longest accepted token symbol, in bytes.
pub const MAX_SYMBOL_BYTES: usize = 16;
/// Longest accepted token name, in bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// Highest decimals UroPay accepts for a display-only token.
pub const MAX_DECIMALS: u8 = 24;
/// Upper bound on stored custom tokens.
pub const MAX_CUSTOM_TOKENS: usize = 32;

/// What can honestly be said about a token's risk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// Contract and metadata were read, but fees, limits and upgrades cannot be verified.
    Unverified,
}

impl Risk {
    /// Stable label for the UI; never "safe".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
        }
    }
}

/// A token the user added by contract address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomToken {
    /// Checksummed contract address.
    pub address: String,
    /// Symbol read from the contract.
    pub symbol: String,
    /// Name read from the contract.
    pub name: String,
    /// Decimals read from the contract.
    pub decimals: u8,
    /// Risk label; currently always `unverified`.
    pub risk: Risk,
    /// When it was added, unix seconds.
    pub added_unix: u64,
}

impl CustomToken {
    /// Validates and builds an entry from checked metadata.
    ///
    /// # Errors
    ///
    /// [`Error::ConnectionsInvalid`] is not used here; [`Error::ContactsInvalid`] is not
    /// either: the token contract is checked by the caller, and this only enforces the
    /// shape (symbol, name, decimals, address).
    pub fn new(
        address: &str,
        symbol: &str,
        name: &str,
        decimals: u8,
        added_unix: u64,
    ) -> Result<Self> {
        let address = crate::address::parse(address)?;
        let _: Recipient = Recipient::new(address)?;
        if address == crate::custom::builtin_usdc() || address == crate::custom::builtin_weth() {
            return Err(Error::TokenMismatch);
        }

        let symbol = symbol.trim();
        if symbol.is_empty()
            || symbol.len() > MAX_SYMBOL_BYTES
            || !symbol.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error::UnknownToken);
        }
        let name = name.trim();
        if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
            return Err(Error::TokenMismatch);
        }
        if decimals > MAX_DECIMALS {
            return Err(Error::TooManyDecimals {
                decimals: MAX_DECIMALS,
            });
        }

        Ok(Self {
            address: address.to_checksum(None),
            symbol: symbol.to_owned(),
            name: name.to_owned(),
            decimals,
            risk: Risk::Unverified,
            added_unix,
        })
    }

    /// The token's decimals as a `u8`.
    #[must_use]
    pub const fn decimals_u8(&self) -> u8 {
        self.decimals
    }
}

fn builtin_usdc() -> crate::Address {
    crate::address::parse("0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238").unwrap_or_default()
}

fn builtin_weth() -> crate::Address {
    crate::address::parse("0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14").unwrap_or_default()
}

/// Whether `symbol` collides with a built-in ticker (case-insensitive).
#[must_use]
pub fn collides_with_builtin(symbol: &str) -> bool {
    Token::ALL
        .iter()
        .any(|token| token.symbol().eq_ignore_ascii_case(symbol.trim()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{collides_with_builtin, CustomToken, Risk, MAX_DECIMALS, MAX_SYMBOL_BYTES};

    const ADDRESS: &str = "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf";

    #[test]
    fn an_added_token_is_unverified_never_safe() {
        let token = CustomToken::new(ADDRESS, "TEST", "Test Token", 18, 100).expect("token");
        assert_eq!(token.risk, Risk::Unverified);
        assert_eq!(token.risk.label(), "unverified");
        assert_eq!(token.address, ADDRESS);
        assert_eq!(token.decimals, 18);
    }

    #[test]
    fn the_builtin_addresses_cannot_be_added_as_custom() {
        for address in [
            "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238",
            "0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14",
        ] {
            assert!(
                CustomToken::new(address, "TEST", "Test", 18, 0).is_err(),
                "{address}"
            );
        }
    }

    #[test]
    fn absurd_metadata_is_refused() {
        assert!(CustomToken::new(ADDRESS, "", "Test", 18, 0).is_err());
        assert!(
            CustomToken::new(ADDRESS, &"a".repeat(MAX_SYMBOL_BYTES + 1), "Test", 18, 0).is_err()
        );
        assert!(CustomToken::new(ADDRESS, "TEST", "", 18, 0).is_err());
        assert!(CustomToken::new(ADDRESS, "TEST", "Test", MAX_DECIMALS + 1, 0).is_err());
        assert!(CustomToken::new(ADDRESS, "TEST", "Te\nst", 18, 0).is_err());
        assert!(CustomToken::new(ADDRESS, "TE ST", "Test", 18, 0).is_err());
        assert!(CustomToken::new("0x1234", "TEST", "Test", 18, 0).is_err());
        assert!(CustomToken::new(
            "0x0000000000000000000000000000000000000000",
            "TEST",
            "Test",
            18,
            0
        )
        .is_err());
    }

    #[test]
    fn builtin_tickers_cannot_be_shadowed() {
        for symbol in ["ETH", "eth", "USDC", "usdc"] {
            assert!(collides_with_builtin(symbol), "{symbol}");
        }
        assert!(!collides_with_builtin("TEST"));
    }
}
