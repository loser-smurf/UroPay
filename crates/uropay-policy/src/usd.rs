//! How token amounts become whole cents.
//!
//! There is no oracle and no float here. Two rules:
//!
//! - **USDC is a dollar.** A USDC payment is valued at exactly its base units divided by
//!   10^4 (6 decimals, 100 cents per dollar), floored. That is what the token promises.
//! - **ETH is valued by the pool we would swap in.** The planner quotes the exact amount
//!   through QuoterV2 and passes the USDC answer here; valuation and execution therefore
//!   come from the same source, not from a second price feed nobody checks.
//!
//! Any remainder below one cent is floored, and an amount that rounds to zero cents is
//! refused: a spend the limits cannot see is a spend the limits do not cover.

use alloy_primitives::U256;

use uropay_core::{Error, Result, Token, TokenAmount, UsdCents};

/// Cents in one USDC.
pub const USDC_CENTS_PER_TOKEN: u64 = 100;

/// USDC base units (6 decimals) in one cent.
const USDC_BASE_UNITS_PER_CENT: u64 = 10_000;

/// Value of a USDC amount in whole cents, rounded down.
///
/// # Errors
///
/// - [`Error::TokenMismatch`] if `amount` is not USDC;
/// - [`Error::ZeroAmount`] for zero;
/// - [`Error::Overflow`] if the cent count does not fit in `u64`;
/// - [`Error::ValueBelowCent`] when the amount is worth less than one cent.
pub fn usdc_cents(amount: TokenAmount) -> Result<UsdCents> {
    if amount.token() != Token::Usdc {
        return Err(Error::TokenMismatch);
    }
    if amount.is_zero() {
        return Err(Error::ZeroAmount);
    }

    let cents = amount.base_units() / U256::from(USDC_BASE_UNITS_PER_CENT);
    let cents: u64 = cents.try_into().map_err(|_| Error::Overflow)?;

    if cents == 0 {
        return Err(Error::ValueBelowCent);
    }

    Ok(UsdCents::from_cents(cents))
}

/// Value of an ETH amount in whole cents, using a quote of that exact amount.
///
/// The quote is the USDC the pool would pay for `eth`; the caller gets it from QuoterV2
/// (stage 3.5), so no separate price feed can disagree with the execution path.
///
/// # Errors
///
/// - [`Error::TokenMismatch`] if `eth` is not native ETH;
/// - the errors of [`usdc_cents`] for the quote.
pub fn eth_cents(eth: TokenAmount, quoted_usdc: TokenAmount) -> Result<UsdCents> {
    if eth.token() != Token::Eth {
        return Err(Error::TokenMismatch);
    }
    usdc_cents(quoted_usdc)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::U256;

    use super::{eth_cents, usdc_cents};
    use uropay_core::{Error, Token, TokenAmount, UsdCents};

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    fn eth(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Eth, U256::from(raw))
    }

    #[test]
    fn usdc_is_a_dollar_and_cents_are_exact() {
        assert_eq!(
            usdc_cents(usdc(1_000_000)).expect("$1"),
            UsdCents::from_cents(100)
        );
        assert_eq!(
            usdc_cents(usdc(10_000_000)).expect("$10"),
            UsdCents::from_cents(1_000)
        );
        assert_eq!(
            usdc_cents(usdc(1_500_000)).expect("$1.50"),
            UsdCents::from_cents(150)
        );
    }

    #[test]
    fn rounding_below_a_cent_is_floored_and_refused() {
        // 9 999 base units = $0.009999 → 0 cents.
        assert!(matches!(
            usdc_cents(usdc(9_999)),
            Err(Error::ValueBelowCent)
        ));
        // 10 000 base units = $0.01 → 1 cent.
        assert_eq!(
            usdc_cents(usdc(10_000)).expect("cent"),
            UsdCents::from_cents(1)
        );
    }

    #[test]
    fn zero_other_tokens_and_overflow_are_refused() {
        assert!(matches!(usdc_cents(usdc(0)), Err(Error::ZeroAmount)));
        assert!(matches!(
            usdc_cents(eth(1_000_000)),
            Err(Error::TokenMismatch)
        ));
        assert!(matches!(
            usdc_cents(TokenAmount::from_base_units(Token::Usdc, U256::MAX)),
            Err(Error::Overflow)
        ));
    }

    #[test]
    fn eth_is_valued_through_its_quote() {
        assert_eq!(
            eth_cents(eth(1_000_000_000_000_000_000), usdc(4_681_369_352_700u64)).expect("value"),
            UsdCents::from_cents(468_136_935)
        );
        assert!(matches!(
            eth_cents(usdc(1), usdc(1_000_000)),
            Err(Error::TokenMismatch)
        ));
    }
}
