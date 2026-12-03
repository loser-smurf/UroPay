//! Chain identity.
//!
//! UroPay talks to Ethereum Sepolia and nothing else. Instead of carrying a bare
//! `u64` around and remembering to compare it against a constant, the only value
//! a [`ChainId`] can hold is Sepolia. An unsupported network cannot be represented,
//! so it cannot reach the signer.
//!
//! Adding another network is therefore a deliberate, reviewable change to this
//! type — not a configuration value somebody can flip.

use std::fmt;

use crate::error::{Error, Result};
use crate::SEPOLIA_CHAIN_ID;

/// A chain UroPay may transact on: Ethereum Sepolia, and only it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChainId(u64);

impl ChainId {
    /// Sepolia, chain ID `11155111`.
    pub const SEPOLIA: Self = Self(SEPOLIA_CHAIN_ID);

    /// Validates a chain ID reported by a node or a configuration file.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedNetwork`] for every chain except Sepolia.
    pub const fn ensure(chain_id: u64) -> Result<Self> {
        if chain_id == SEPOLIA_CHAIN_ID {
            Ok(Self(chain_id))
        } else {
            Err(Error::UnsupportedNetwork { chain_id })
        }
    }

    /// The numeric chain ID, for RPC calls.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Human-readable network name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        "Ethereum Sepolia"
    }
}

impl Default for ChainId {
    fn default() -> Self {
        Self::SEPOLIA
    }
}

impl TryFrom<u64> for ChainId {
    type Error = Error;

    fn try_from(value: u64) -> Result<Self> {
        Self::ensure(value)
    }
}

impl From<ChainId> for u64 {
    fn from(value: ChainId) -> Self {
        value.get()
    }
}

impl fmt::Display for ChainId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::ChainId;
    use crate::error::Error;

    #[test]
    fn sepolia_is_accepted() {
        let chain = ChainId::ensure(11_155_111).expect("Sepolia is accepted");
        assert_eq!(chain.get(), 11_155_111);
    }

    #[test]
    fn mainnet_is_rejected() {
        assert!(matches!(
            ChainId::ensure(1),
            Err(Error::UnsupportedNetwork { chain_id: 1 })
        ));
    }

    #[test]
    fn default_is_sepolia() {
        assert_eq!(ChainId::default(), ChainId::SEPOLIA);
    }

    #[test]
    fn try_from_matches_ensure() {
        assert!(ChainId::try_from(1).is_err());
        assert!(ChainId::try_from(11_155_111).is_ok());
    }

    #[test]
    fn display_shows_name_and_number() {
        assert_eq!(ChainId::SEPOLIA.to_string(), "Ethereum Sepolia (11155111)");
    }
}
