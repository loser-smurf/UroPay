//! Money.
//!
//! Two invariants, both enforced by the types:
//!
//! 1. Money is never a float. USD lives in whole cents, tokens live in integer
//!    base units. Conversion happens by parsing decimal digits, not by
//!    multiplying an `f64` and hoping the rounding goes the right way.
//! 2. An amount always knows which asset it is denominated in. Adding 5 USDC to
//!    5 ETH is a type error, not a silent sum.

use std::fmt;

use alloy_primitives::U256;

use crate::error::{Error, Result};
use crate::token::Token;

/// `10^exp` as a [`U256`].
///
/// Exponents above 30 are not reachable: [`Token::decimals`] tops out at 18.
fn ten_pow(exp: u8) -> U256 {
    U256::from(10u8).pow(U256::from(exp))
}

/// A USD amount in whole cents.
///
/// Cents, not dollars, so that every value is exact. This is the unit used by
/// spending limits and by the "send me five dollars of USDC" style command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct UsdCents(u64);

impl UsdCents {
    /// Zero cents.
    pub const ZERO: Self = Self(0);

    /// Builds an amount from cents.
    #[must_use]
    pub const fn from_cents(cents: u64) -> Self {
        Self(cents)
    }

    /// The raw cent count.
    #[must_use]
    pub const fn as_cents(self) -> u64 {
        self.0
    }

    /// Checked addition, used to accumulate daily spending.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Overflow`] instead of wrapping or saturating.
    pub fn checked_add(self, other: Self) -> Result<Self> {
        self.0.checked_add(other.0).map(Self).ok_or(Error::Overflow)
    }

    /// Checked subtraction.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InsufficientAmount`] when the result would go negative.
    pub fn checked_sub(self, other: Self) -> Result<Self> {
        self.0
            .checked_sub(other.0)
            .map(Self)
            .ok_or(Error::InsufficientAmount)
    }
}

impl fmt::Display for UsdCents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}.{:02}", self.0 / 100, self.0 % 100)
    }
}

/// An amount of a specific token, in integer base units.
///
/// Base units are what the chain and the ABI use (`1 USDC` is `1_000_000`), so the
/// value never has to be re-scaled before it reaches a planner or a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenAmount {
    token: Token,
    base_units: U256,
}

impl TokenAmount {
    /// Builds an amount from raw base units.
    #[must_use]
    pub const fn from_base_units(token: Token, base_units: U256) -> Self {
        Self { token, base_units }
    }

    /// Zero of the given token.
    #[must_use]
    pub const fn zero(token: Token) -> Self {
        Self::from_base_units(token, U256::ZERO)
    }

    /// The token this amount is denominated in.
    #[must_use]
    pub const fn token(self) -> Token {
        self.token
    }

    /// The raw base-unit value.
    #[must_use]
    pub const fn base_units(self) -> U256 {
        self.base_units
    }

    /// Whether the amount is zero.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.base_units.is_zero()
    }

    /// Checked addition of two amounts of the same token.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TokenMismatch`] for different tokens and [`Error::Overflow`]
    /// for an overflowing sum.
    pub fn checked_add(self, other: Self) -> Result<Self> {
        if self.token != other.token {
            return Err(Error::TokenMismatch);
        }
        self.base_units
            .checked_add(other.base_units)
            .map(|sum| Self::from_base_units(self.token, sum))
            .ok_or(Error::Overflow)
    }

    /// Checked subtraction of two amounts of the same token.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TokenMismatch`] for different tokens and
    /// [`Error::InsufficientAmount`] when the result would go below zero.
    pub fn checked_sub(self, other: Self) -> Result<Self> {
        if self.token != other.token {
            return Err(Error::TokenMismatch);
        }
        self.base_units
            .checked_sub(other.base_units)
            .map(|diff| Self::from_base_units(self.token, diff))
            .ok_or(Error::InsufficientAmount)
    }

    /// Parses a human decimal string (`12`, `1.5`, `.25`) into base units.
    ///
    /// Integer-only: the digits are split at the point and scaled by `10^decimals`.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidAmount`] for empty input, signs, or non-digit characters;
    /// - [`Error::TooManyDecimals`] when the fraction is longer than the token allows;
    /// - [`Error::Overflow`] when the value does not fit in 256 bits.
    pub fn parse(token: Token, input: &str) -> Result<Self> {
        let text = input.trim();
        let (int_part, frac_part) = match text.split_once('.') {
            Some((int_part, frac_part)) => {
                if frac_part.contains('.') {
                    return Err(Error::InvalidAmount);
                }
                (int_part, frac_part)
            }
            None => (text, ""),
        };

        if int_part.is_empty() && frac_part.is_empty() {
            return Err(Error::InvalidAmount);
        }
        let digits_only = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
        if !digits_only(int_part) || !digits_only(frac_part) {
            return Err(Error::InvalidAmount);
        }

        let decimals = token.decimals();
        if frac_part.len() > usize::from(decimals) {
            return Err(Error::TooManyDecimals { decimals });
        }

        let int_units = if int_part.is_empty() {
            U256::ZERO
        } else {
            U256::from_str_radix(int_part, 10).map_err(|_| Error::Overflow)?
        };

        let base = int_units
            .checked_mul(ten_pow(decimals))
            .ok_or(Error::Overflow)?;

        let frac_units = if frac_part.is_empty() {
            U256::ZERO
        } else {
            let padded = format!("{frac_part:0<width$}", width = usize::from(decimals));
            U256::from_str_radix(&padded, 10).map_err(|_| Error::Overflow)?
        };

        base.checked_add(frac_units)
            .map(|sum| Self::from_base_units(token, sum))
            .ok_or(Error::Overflow)
    }
}

impl TokenAmount {
    /// The amount as a plain decimal string, without the token symbol.
    ///
    /// This is the inverse of [`TokenAmount::parse`] and is what the interactive shell uses
    /// to pass a model-derived intent back into the typed planners, which take user input.
    #[must_use]
    pub fn to_decimal_string(&self) -> String {
        let decimals = self.token.decimals();
        let scale = ten_pow(decimals);
        let whole = self.base_units / scale;
        let frac = self.base_units % scale;

        if frac.is_zero() {
            return format!("{whole}");
        }

        let mut frac_text = format!("{frac:0>width$}", width = usize::from(decimals));
        while frac_text.ends_with('0') {
            frac_text.pop();
        }
        format!("{whole}.{frac_text}")
    }
}

impl fmt::Display for TokenAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.to_decimal_string(), self.token)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::U256;

    use super::{TokenAmount, UsdCents};
    use crate::error::Error;
    use crate::token::Token;

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    #[test]
    fn parses_whole_and_fractional_usdc() {
        assert_eq!(
            TokenAmount::parse(Token::Usdc, "5").expect("valid"),
            usdc(5_000_000)
        );
        assert_eq!(
            TokenAmount::parse(Token::Usdc, "1.5").expect("valid"),
            usdc(1_500_000)
        );
        assert_eq!(
            TokenAmount::parse(Token::Usdc, "0.000001").expect("valid"),
            usdc(1),
            "smallest USDC unit"
        );
        assert_eq!(
            TokenAmount::parse(Token::Usdc, ".25").expect("valid"),
            usdc(250_000)
        );
        assert_eq!(
            TokenAmount::parse(Token::Usdc, " 7 ").expect("valid"),
            usdc(7_000_000)
        );
    }

    #[test]
    fn parses_eth_with_eighteen_decimals() {
        let wei = TokenAmount::parse(Token::Eth, "0.000000000000000001").expect("valid");
        assert_eq!(wei.base_units(), U256::from(1));
    }

    #[test]
    fn rejects_more_decimals_than_the_token_allows() {
        assert!(matches!(
            TokenAmount::parse(Token::Usdc, "0.0000001"),
            Err(Error::TooManyDecimals { decimals: 6 })
        ));
    }

    #[test]
    fn rejects_malformed_amounts() {
        for bad in ["", "-1", "+1", "1.2.3", "1,5", "1e18", "abc", "."] {
            assert!(
                matches!(
                    TokenAmount::parse(Token::Usdc, bad),
                    Err(Error::InvalidAmount)
                ),
                "expected rejection of {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_amounts_that_overflow_256_bits() {
        let huge = "9".repeat(80);
        assert!(matches!(
            TokenAmount::parse(Token::Eth, &huge),
            Err(Error::Overflow)
        ));
    }

    #[test]
    fn display_is_human_readable_and_lossless() {
        assert_eq!(usdc(5_000_000).to_string(), "5 USDC");
        assert_eq!(usdc(1_500_000).to_string(), "1.5 USDC");
        assert_eq!(usdc(1).to_string(), "0.000001 USDC");
        assert_eq!(usdc(0).to_string(), "0 USDC");
        assert_eq!(TokenAmount::zero(Token::Eth).to_string(), "0 ETH");
    }

    #[test]
    fn parse_and_display_round_trip() {
        for text in ["0.5", "12.345678", "1000000"] {
            let amount = TokenAmount::parse(Token::Usdc, text).expect("valid");
            assert_eq!(
                TokenAmount::parse(Token::Usdc, &amount.to_string().replace(" USDC", ""))
                    .expect("reparse"),
                amount
            );
        }
    }

    #[test]
    fn token_mismatch_is_refused() {
        let eth = TokenAmount::zero(Token::Eth);
        assert!(matches!(
            usdc(1).checked_add(eth),
            Err(Error::TokenMismatch)
        ));
        assert!(matches!(
            usdc(1).checked_sub(eth),
            Err(Error::TokenMismatch)
        ));
    }

    #[test]
    fn subtraction_below_zero_is_refused() {
        assert!(matches!(
            usdc(1).checked_sub(usdc(2)),
            Err(Error::InsufficientAmount)
        ));
        assert_eq!(
            usdc(3).checked_sub(usdc(1)).expect("not below zero"),
            usdc(2)
        );
    }

    #[test]
    fn addition_overflow_is_refused() {
        let max = TokenAmount::from_base_units(Token::Usdc, U256::MAX);
        assert!(matches!(max.checked_add(usdc(1)), Err(Error::Overflow)));
    }

    #[test]
    fn usd_cents_are_exact_and_formatted() {
        assert_eq!(UsdCents::from_cents(1234).to_string(), "$12.34");
        assert_eq!(UsdCents::from_cents(5).to_string(), "$0.05");
        assert_eq!(UsdCents::from_cents(0).to_string(), "$0.00");
    }

    #[test]
    fn usd_cents_checked_arithmetic() {
        let ten = UsdCents::from_cents(1000);
        assert_eq!(
            ten.checked_add(UsdCents::from_cents(500))
                .expect("no overflow"),
            UsdCents::from_cents(1500)
        );
        assert!(matches!(
            UsdCents::from_cents(100).checked_sub(ten),
            Err(Error::InsufficientAmount)
        ));
        assert!(matches!(
            UsdCents::from_cents(u64::MAX).checked_add(UsdCents::from_cents(1)),
            Err(Error::Overflow)
        ));
    }

    #[test]
    fn base_units_take_alloy_u256_without_loss() {
        // Граничные значения из 2.9: 0, 1 base unit, максимум 256 бит.
        for raw in [U256::ZERO, U256::from(1u8), U256::MAX] {
            let amount = TokenAmount::from_base_units(Token::Eth, raw);
            assert_eq!(amount.base_units(), raw);
        }

        // 18 decimals: 1 ETH = 10^18 wei, точно, без float.
        let one_eth = TokenAmount::parse(Token::Eth, "1").expect("valid");
        assert_eq!(one_eth.base_units(), U256::from(10u8).pow(U256::from(18u8)));
    }

    #[test]
    fn base_units_round_trip_through_the_abi_word() {
        // ABI передаёт значение как 32 big-endian байта; проверка, что ни один бит не теряется.
        for raw in [
            U256::ZERO,
            U256::from(1u8),
            U256::from(1_000_000u64),
            U256::from(10u8).pow(U256::from(18u8)),
            U256::MAX,
        ] {
            let word: [u8; 32] = TokenAmount::from_base_units(Token::Usdc, raw)
                .base_units()
                .to_be_bytes::<32>();
            assert_eq!(word.len(), 32, "one ABI word is 32 bytes");
            assert_eq!(U256::from_be_bytes(word), raw);
        }
    }

    #[test]
    fn decimal_string_round_trips_without_the_symbol() {
        for (token, text) in [
            (Token::Usdc, "10"),
            (Token::Usdc, "1.5"),
            (Token::Usdc, "0.000001"),
            (Token::Eth, "0.05"),
            (Token::Eth, "1"),
        ] {
            let amount = TokenAmount::parse(token, text).expect("parse");
            assert_eq!(amount.to_decimal_string(), text);
            assert_eq!(
                TokenAmount::parse(token, &amount.to_decimal_string()).expect("re-parse"),
                amount
            );
            assert!(!amount.to_decimal_string().contains(' '));
        }
    }
}
