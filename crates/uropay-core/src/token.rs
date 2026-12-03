//! Tokens UroPay supports in the MVP.
//!
//! Deliberately a closed enum: a token cannot enter the system unless its
//! decimals and (later) its Sepolia contract address were verified by a human.
//! Custom tokens are a P2 item in `ROADMAP.md`, not a configuration value.

use std::fmt;

use crate::error::{Error, Result};

/// A token UroPay can move or swap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Token {
    /// Native ether. 18 decimals, no contract address.
    Eth,
    /// USD Coin on Sepolia. 6 decimals, contract address is set in `contracts`.
    Usdc,
}

impl Token {
    /// Every token the MVP supports, in display order.
    pub const ALL: [Self; 2] = [Self::Eth, Self::Usdc];

    /// Ticker used in the UI, logs and voice commands.
    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Eth => "ETH",
            Self::Usdc => "USDC",
        }
    }

    /// Decimal places used when converting between base units and whole tokens.
    #[must_use]
    pub const fn decimals(self) -> u8 {
        match self {
            Self::Eth => 18,
            Self::Usdc => 6,
        }
    }

    /// Whether the token is the chain's native currency rather than an ERC-20.
    #[must_use]
    pub const fn is_native(self) -> bool {
        matches!(self, Self::Eth)
    }

    /// Parses a ticker case-insensitively (`eth`, `USDC`, `Usdc`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownToken`] for anything not in [`Token::ALL`].
    pub fn from_symbol(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        if trimmed.eq_ignore_ascii_case("eth") {
            Ok(Self::Eth)
        } else if trimmed.eq_ignore_ascii_case("usdc") {
            Ok(Self::Usdc)
        } else {
            Err(Error::UnknownToken)
        }
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.symbol())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::Token;
    use crate::error::Error;

    #[test]
    fn symbols_round_trip() {
        for token in Token::ALL {
            assert_eq!(
                Token::from_symbol(token.symbol()).expect("known symbol"),
                token
            );
        }
    }

    #[test]
    fn symbols_are_case_insensitive_and_trimmed() {
        assert_eq!(
            Token::from_symbol("  usdc ").expect("known symbol"),
            Token::Usdc
        );
        assert_eq!(Token::from_symbol("Eth").expect("known symbol"), Token::Eth);
    }

    #[test]
    fn unknown_symbol_is_rejected() {
        assert!(matches!(
            Token::from_symbol("DOGE"),
            Err(Error::UnknownToken)
        ));
    }

    #[test]
    fn decimals_match_the_deployments() {
        assert_eq!(Token::Eth.decimals(), 18);
        assert_eq!(Token::Usdc.decimals(), 6);
    }

    #[test]
    fn only_eth_is_native() {
        assert!(Token::Eth.is_native());
        assert!(!Token::Usdc.is_native());
    }

    #[test]
    fn display_is_the_symbol() {
        assert_eq!(Token::Usdc.to_string(), "USDC");
    }
}
