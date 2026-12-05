//! Route choice: the best direct pool among every supported fee tier, and the Uniswap v3
//! path encoding for multi-hop routes.
//!
//! UroPay swaps only ETH ⇄ USDC, and one side is always WETH9, so a route through WETH
//! never has a second hop: the best route is the direct pool that pays the most. Each tier
//! is quoted concurrently; a tier without a pool (or with a pool that pays nothing) is
//! skipped. The chosen tier is pinned into the [`Quote`] and from there into the plan, and
//! the freshness check before signing re-quotes that same pool.
//!
//! [`Route`] keeps the general path format (token · fee · token …) for `exactInput`; it is
//! not used by the planner yet, because no supported pair needs two hops.

use alloy_primitives::Address;

use uropay_chain::ChainClient;
use uropay_core::{Error, Result, Token, TokenAmount};

use crate::quote::{quote_exact_input_single, Quote, SUPPORTED_FEE_TIERS};

/// Tokens of a route and the pool fee between each pair, in hundredths of a basis point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    tokens: Vec<Address>,
    fees: Vec<u32>,
}

impl Route {
    /// A route of `tokens` joined by pools of `fees`.
    ///
    /// # Errors
    ///
    /// [`Error::UnsupportedFeeTier`] for a fee that does not fit in `uint24`;
    /// [`Error::PoolNotFound`] (fee `0`) when the counts do not describe a path: `tokens`
    /// must be exactly one longer than `fees`, with at least one hop.
    pub fn new(tokens: Vec<Address>, fees: Vec<u32>) -> Result<Self> {
        if fees.is_empty() || tokens.len() != fees.len() + 1 {
            return Err(Error::PoolNotFound { fee: 0 });
        }
        if let Some(&fee) = fees.iter().find(|&&fee| fee >= 1 << 24) {
            return Err(Error::UnsupportedFeeTier { fee });
        }
        Ok(Self { tokens, fees })
    }

    /// Uniswap v3 path for `exactInput`: token (20 bytes) · fee (3 bytes) · token …
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(20 + 23 * self.fees.len());
        for (index, token) in self.tokens.iter().enumerate() {
            out.extend_from_slice(token.as_slice());
            if let Some(fee) = self.fees.get(index) {
                out.extend_from_slice(&fee.to_be_bytes()[1..]);
            }
        }
        out
    }

    /// Path for `exactOutput`: the same route read from the output token back.
    #[must_use]
    pub fn encode_reversed(&self) -> Vec<u8> {
        let mut tokens = self.tokens.clone();
        tokens.reverse();
        let mut fees = self.fees.clone();
        fees.reverse();
        Self { tokens, fees }.encode()
    }

    /// Total pool fee in parts per million, compounded over the hops (rounded down at each
    /// hop, so the result never understates the fee).
    #[must_use]
    pub fn fee_ppm(&self) -> u64 {
        let kept = self.fees.iter().fold(1_000_000u64, |kept, &fee| {
            kept * (1_000_000 - u64::from(fee)) / 1_000_000
        });
        1_000_000 - kept
    }

    /// Number of pools on the route.
    #[must_use]
    pub fn hops(&self) -> usize {
        self.fees.len()
    }
}

/// Quotes every supported fee tier at once and keeps the one that pays the most.
///
/// # Errors
///
/// The validation errors of [`quote_exact_input_single`] (same token, wrong denomination,
/// zero amount). When no tier can quote, the first RPC error if there was one, otherwise
/// [`Error::PoolNotFound`]: "no pool" is never reported for a node that did not answer.
pub async fn best_quote(
    client: &ChainClient,
    token_in: Token,
    token_out: Token,
    amount_in: TokenAmount,
) -> Result<Quote> {
    let [a, b, c, d] = SUPPORTED_FEE_TIERS;
    let quote = |fee| quote_exact_input_single(client, token_in, token_out, amount_in, fee);
    let (a, b, c, d) = tokio::join!(quote(a), quote(b), quote(c), quote(d));
    pick_best([a, b, c, d])
}

/// The quote with the largest output. Validation errors are the same for every tier, so the
/// first one is returned as is; a missing pool only matters when every tier is missing.
fn pick_best(results: impl IntoIterator<Item = Result<Quote>>) -> Result<Quote> {
    let mut best: Option<Quote> = None;
    let mut first_failure: Option<Error> = None;
    let mut pool_missing: Option<Error> = None;
    for result in results {
        match result {
            Ok(quote) => {
                if best.is_none_or(|best| {
                    quote.amount_out().base_units() > best.amount_out().base_units()
                }) {
                    best = Some(quote);
                }
            }
            Err(error @ Error::PoolNotFound { .. }) => {
                pool_missing.get_or_insert(error);
            }
            Err(
                error @ (Error::SameTokenSwap
                | Error::TokenMismatch
                | Error::ZeroAmount
                | Error::UnsupportedFeeTier { .. }),
            ) => return Err(error),
            Err(error) => {
                first_failure.get_or_insert(error);
            }
        }
    }
    match (best, first_failure, pool_missing) {
        (Some(best), _, _) => Ok(best),
        (None, Some(error), _) | (None, None, Some(error)) => Err(error),
        (None, None, None) => Err(Error::PoolNotFound { fee: 0 }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{pick_best, Route};
    use uropay_chain::contracts;
    use uropay_core::{Error, Token, TokenAmount};

    use crate::quote::Quote;

    fn quote(fee: u32, out: u64) -> Quote {
        Quote::new(
            Token::Eth,
            Token::Usdc,
            TokenAmount::from_base_units(Token::Eth, U256::from(10u64.pow(16))),
            TokenAmount::from_base_units(Token::Usdc, U256::from(out)),
            fee,
            Address::repeat_byte(0x11),
            U256::ZERO,
            0,
            U256::from(100_000u64),
        )
    }

    #[test]
    fn the_path_is_token_fee_token() {
        let a = Address::repeat_byte(0xaa);
        let b = Address::repeat_byte(0xbb);
        let route = Route::new(vec![a, contracts::WETH9, b], vec![3_000, 500]).expect("route");
        let path = route.encode();
        assert_eq!(path.len(), 20 * 3 + 3 * 2);
        assert_eq!(&path[..20], a.as_slice());
        assert_eq!(&path[20..23], &[0x00, 0x0b, 0xb8]); // 3000
        assert_eq!(&path[23..43], contracts::WETH9.as_slice());
        assert_eq!(&path[43..46], &[0x00, 0x01, 0xf4]); // 500
        assert_eq!(&path[46..], b.as_slice());
        assert_eq!(route.hops(), 2);

        let reversed = route.encode_reversed();
        assert_eq!(&reversed[..20], b.as_slice());
        assert_eq!(&reversed[20..23], &[0x00, 0x01, 0xf4]);
    }

    #[test]
    fn the_fee_compounds_over_hops() {
        let one = Route::new(vec![Address::ZERO, Address::ZERO], vec![3_000]).expect("one");
        assert_eq!(one.fee_ppm(), 3_000);
        let two = Route::new(vec![Address::ZERO; 3], vec![3_000, 500]).expect("two"); // 1 − 0.997·0.9995
        assert_eq!(two.fee_ppm(), 3_499);
    }

    #[test]
    fn a_malformed_route_is_refused() {
        assert!(Route::new(vec![Address::ZERO], vec![]).is_err());
        assert!(Route::new(vec![Address::ZERO; 3], vec![500]).is_err());
        assert!(matches!(
            Route::new(vec![Address::ZERO; 2], vec![1 << 24]),
            Err(Error::UnsupportedFeeTier { .. })
        ));
    }

    #[test]
    fn the_tier_that_pays_most_wins_and_missing_pools_are_skipped() {
        let best = pick_best([
            Err(Error::PoolNotFound { fee: 100 }),
            Ok(quote(500, 24_000_000)),
            Ok(quote(3_000, 25_100_000)),
            Ok(quote(10_000, 25_000_000)),
        ])
        .expect("a quote");
        assert_eq!(best.fee_tier(), 3_000);
    }

    #[test]
    fn no_pool_is_reported_only_when_every_tier_is_missing() {
        let missing = pick_best([
            Err(Error::PoolNotFound { fee: 100 }),
            Err(Error::PoolNotFound { fee: 500 }),
        ]);
        assert!(matches!(missing, Err(Error::PoolNotFound { fee: 100 })));

        // A node that did not answer is not "no pool".
        let offline = pick_best([
            Err(Error::PoolNotFound { fee: 100 }),
            Err(Error::RpcUnavailable),
        ]);
        assert!(matches!(offline, Err(Error::RpcUnavailable)));

        let invalid = pick_best([Err(Error::ZeroAmount), Ok(quote(500, 1))]);
        assert!(matches!(invalid, Err(Error::ZeroAmount)));
    }
}
