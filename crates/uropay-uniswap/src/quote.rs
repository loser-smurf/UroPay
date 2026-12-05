//! Quoting on Uniswap v3 through QuoterV2.
//!
//! The chosen route is a single direct pool. Stage 3.4 checked all three fee tiers of
//! WETH/USDC on Sepolia with a live `eth_call`, and every one of them had liquidity:
//!
//! | fee tier | pool | liquidity() |
//! |---|---|---|
//! | 500 | `0x3289680d…8aeff1` | `0x3ebc2bb7bd7aa3` |
//! | 3000 | `0x6ce0896e…f59b50` | `0x1f4147941b3d1e` |
//! | 10000 | `0x6418eec7…b47c47` | `0x615de8dfd06e18` |
//!
//! The 1% pool (`10000`) gave the best quote for 1 ETH → USDC then, so [`FEE_TIER`] is
//! kept for valuation-free callers and tests. Planning uses [`crate::best_quote`]: pool
//! prices on a testnet drift, so every tier is quoted and the best one is pinned.
//!
//! The result is pinned into a [`Quote`]: amounts, tier and pool address. A quote is not
//! an authorization; it is the input to a plan, and it is re-checked before signing.

use alloy_primitives::{Address, U256};

use uropay_chain::{contracts, ChainClient};
use uropay_core::{Error, Result, Token, TokenAmount, MAX_SLIPPAGE_BPS};

use crate::abi;

/// The direct WETH/USDC pool UroPay quotes by default, in hundredths of a basis point.
pub const FEE_TIER: u32 = 10_000;

/// Fee tiers UroPay is willing to quote on Sepolia: every standard Uniswap v3 tier.
/// [`crate::best_quote`] tries all of them and keeps the one that pays the most.
pub const SUPPORTED_FEE_TIERS: [u32; 4] = [100, 500, 3_000, 10_000];

/// A quote from QuoterV2, pinned to one pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    token_in: Token,
    token_out: Token,
    amount_in: TokenAmount,
    amount_out: TokenAmount,
    fee_tier: u32,
    pool: Address,
    sqrt_price_x96_after: U256,
    initialized_ticks_crossed: u32,
    gas_estimate: U256,
}

impl Quote {
    /// Builds a quote. Real quotes come from [`quote_exact_input_single`]; this constructor
    /// exists so planning can be tested without a node.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        token_in: Token,
        token_out: Token,
        amount_in: TokenAmount,
        amount_out: TokenAmount,
        fee_tier: u32,
        pool: Address,
        sqrt_price_x96_after: U256,
        initialized_ticks_crossed: u32,
        gas_estimate: U256,
    ) -> Self {
        Self {
            token_in,
            token_out,
            amount_in,
            amount_out,
            fee_tier,
            pool,
            sqrt_price_x96_after,
            initialized_ticks_crossed,
            gas_estimate,
        }
    }

    /// Token sold.
    #[must_use]
    pub const fn token_in(self) -> Token {
        self.token_in
    }

    /// Token bought.
    #[must_use]
    pub const fn token_out(self) -> Token {
        self.token_out
    }

    /// Exact amount sold.
    #[must_use]
    pub const fn amount_in(self) -> TokenAmount {
        self.amount_in
    }

    /// Amount QuoterV2 says the pool would send.
    #[must_use]
    pub const fn amount_out(self) -> TokenAmount {
        self.amount_out
    }

    /// Fee tier of the pool that answered.
    #[must_use]
    pub const fn fee_tier(self) -> u32 {
        self.fee_tier
    }

    /// Pool the quote came from.
    #[must_use]
    pub const fn pool(self) -> Address {
        self.pool
    }

    /// Pool price after the swap.
    #[must_use]
    pub const fn sqrt_price_x96_after(self) -> U256 {
        self.sqrt_price_x96_after
    }

    /// How many initialized ticks the swap would cross.
    #[must_use]
    pub const fn initialized_ticks_crossed(self) -> u32 {
        self.initialized_ticks_crossed
    }

    /// Gas the swap itself would use, as estimated by the quoter.
    #[must_use]
    pub const fn gas_estimate(self) -> U256 {
        self.gas_estimate
    }
}

/// Address the router and the quoter use for `token`: WETH9 for native ETH.
#[must_use]
pub fn wrapped_address(token: Token) -> Address {
    match contracts::token_address(token) {
        Some(address) => address,
        None => contracts::WETH9,
    }
}

/// Quotes an exact-input swap through one direct pool.
///
/// # Errors
///
/// - [`Error::SameTokenSwap`] for equal sides;
/// - [`Error::TokenMismatch`] if the amount is denominated in another token;
/// - [`Error::ZeroAmount`] for a zero input or a zero output;
/// - [`Error::UnsupportedFeeTier`] outside [`SUPPORTED_FEE_TIERS`];
/// - [`Error::PoolNotFound`] when the factory has no pool for the pair and tier;
/// - RPC errors from the node; the endpoint never appears in them.
pub async fn quote_exact_input_single(
    client: &ChainClient,
    token_in: Token,
    token_out: Token,
    amount_in: TokenAmount,
    fee_tier: u32,
) -> Result<Quote> {
    if token_in == token_out {
        return Err(Error::SameTokenSwap);
    }
    if amount_in.token() != token_in {
        return Err(Error::TokenMismatch);
    }
    if amount_in.is_zero() {
        return Err(Error::ZeroAmount);
    }
    if !SUPPORTED_FEE_TIERS.contains(&fee_tier) {
        return Err(Error::UnsupportedFeeTier { fee: fee_tier });
    }

    let pool = pool_address(client, token_in, token_out, fee_tier).await?;

    let calldata = abi::quote_exact_input_single(
        wrapped_address(token_in),
        wrapped_address(token_out),
        amount_in.base_units(),
        fee_tier,
        U256::ZERO,
    );
    let raw = client
        .eth_call(None, contracts::QUOTER_V2, U256::ZERO, &calldata)
        .await?;
    let quoted = abi::decode_quote(&raw)?;

    if quoted.amount_out.is_zero() {
        // A pool that answers zero cannot fill even the smallest input: treat as no pool.
        return Err(Error::PoolNotFound { fee: fee_tier });
    }

    Ok(Quote {
        token_in,
        token_out,
        amount_in,
        amount_out: TokenAmount::from_base_units(token_out, quoted.amount_out),
        fee_tier,
        pool,
        sqrt_price_x96_after: quoted.sqrt_price_x96_after,
        initialized_ticks_crossed: quoted.initialized_ticks_crossed,
        gas_estimate: quoted.gas_estimate,
    })
}

/// Address of the direct pool for the pair and tier, refusing a missing one.
///
/// # Errors
///
/// [`Error::PoolNotFound`] when `getPool` returns the zero address, plus RPC errors.
pub async fn pool_address(
    client: &ChainClient,
    token_a: Token,
    token_b: Token,
    fee_tier: u32,
) -> Result<Address> {
    let mut calldata = Vec::with_capacity(4 + 3 * 32);
    calldata.extend_from_slice(&abi::selector("getPool(address,address,uint24)"));
    calldata.extend_from_slice(&abi::word_address(wrapped_address(token_a)));
    calldata.extend_from_slice(&abi::word_address(wrapped_address(token_b)));
    calldata.extend_from_slice(&abi::word_u32(fee_tier));

    let raw = client
        .eth_call(None, contracts::UNISWAP_V3_FACTORY, U256::ZERO, &calldata)
        .await?;
    let word = abi::decode_u256(&raw)?.to_be_bytes::<32>();
    let address = Address::from_slice(&word[12..]);

    if address.is_zero() {
        return Err(Error::PoolNotFound { fee: fee_tier });
    }

    Ok(address)
}

/// `amountOutMinimum` for a quote at `slippage_bps`, rounded down.
///
/// Rounding down is the safe direction: the user is guaranteed at least this much, and a
/// smaller floor can only make the swap revert more easily, never send less than promised.
///
/// # Errors
///
/// - [`Error::SlippageZero`] for `0` bps, which would revert on any price move;
/// - [`Error::SlippageTooHigh`] above [`MAX_SLIPPAGE_BPS`];
/// - [`Error::Overflow`] if the multiplication does not fit in 256 bits;
/// - [`Error::ZeroMinimumOut`] when rounding leaves no floor at all.
pub fn min_amount_out(quote: &Quote, slippage_bps: u16) -> Result<TokenAmount> {
    if slippage_bps == 0 {
        return Err(Error::SlippageZero);
    }
    if slippage_bps > MAX_SLIPPAGE_BPS {
        return Err(Error::SlippageTooHigh {
            bps: slippage_bps,
            max_bps: MAX_SLIPPAGE_BPS,
        });
    }

    let kept = U256::from(10_000u32 - u32::from(slippage_bps));
    let floor = quote
        .amount_out
        .base_units()
        .checked_mul(kept)
        .ok_or(Error::Overflow)?
        / U256::from(10_000u32);

    if floor.is_zero() {
        return Err(Error::ZeroMinimumOut);
    }

    Ok(TokenAmount::from_base_units(quote.token_out, floor))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{min_amount_out, wrapped_address};
    use crate::quote::{Quote, FEE_TIER, SUPPORTED_FEE_TIERS};
    use uropay_chain::contracts;
    use uropay_core::{Error, Token, TokenAmount, MAX_SLIPPAGE_BPS};

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    fn quote(amount_out: TokenAmount) -> Quote {
        Quote::new(
            Token::Eth,
            Token::Usdc,
            TokenAmount::from_base_units(Token::Eth, U256::from(1_000_000_000_000_000_000u64)),
            amount_out,
            FEE_TIER,
            Address::from_slice(&[0x11; 20]),
            U256::ZERO,
            0,
            U256::from(100_000u64),
        )
    }

    #[test]
    fn min_out_keeps_99_percent_at_one_percent_slippage() {
        let q = quote(usdc(1_000_000));
        assert_eq!(
            min_amount_out(&q, 100).expect("min out"),
            usdc(990_000),
            "1% slippage keeps 99%"
        );
        assert_eq!(min_amount_out(&q, 1).expect("min out"), usdc(999_900));
    }

    #[test]
    fn min_out_rounds_down_and_refuses_an_empty_floor() {
        // 10 001 * 9 999 / 10 000 = 9 999.999 9 → 9 999.
        let q = quote(usdc(10_001));
        assert_eq!(min_amount_out(&q, 1).expect("min out"), usdc(9_999));

        // 1 * 9 999 / 10 000 = 0.999 9 → 0: no price floor, refuse.
        let q = quote(usdc(1));
        assert!(matches!(min_amount_out(&q, 1), Err(Error::ZeroMinimumOut)));
        assert!(matches!(
            min_amount_out(&q, 100),
            Err(Error::ZeroMinimumOut)
        ));
    }

    #[test]
    fn slippage_bounds_are_enforced() {
        let q = quote(usdc(1_000_000));
        assert!(matches!(min_amount_out(&q, 0), Err(Error::SlippageZero)));
        assert!(matches!(
            min_amount_out(&q, MAX_SLIPPAGE_BPS + 1),
            Err(Error::SlippageTooHigh { .. })
        ));
        assert!(min_amount_out(&q, MAX_SLIPPAGE_BPS).is_ok());
    }

    #[test]
    fn native_eth_is_quoted_as_weth9() {
        assert_eq!(wrapped_address(Token::Eth), contracts::WETH9);
        assert_eq!(wrapped_address(Token::Usdc), contracts::USDC);
    }

    #[test]
    fn the_default_tier_is_supported() {
        assert!(SUPPORTED_FEE_TIERS.contains(&FEE_TIER));
        assert_eq!(FEE_TIER, 10_000);
    }
}
