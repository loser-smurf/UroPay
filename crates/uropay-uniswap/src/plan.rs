//! A swap plan: an immutable description of exactly one Uniswap v3 swap.
//!
//! Planning mixes a validated [`SwapAction`], a [`Quote`] and a snapshot of the chain. The
//! result pins every value that matters — network, sender, recipient, tokens, amounts,
//! contracts, calldata, fee ceiling, deadline, operation ID — so that the card the user
//! approves and the bytes that get signed cannot drift apart.
//!
//! Deadline: SwapRouter02's `exactInputSingle` has no `deadline` field, so the deadline is
//! enforced by `multicall(uint256,bytes[])`, which reverts after it. The plan therefore
//! sends a multicall even for one inner call.
//!
//! ETH handling (3.8): native input becomes `msg.value` and the router wraps it into WETH
//! itself. Native output is paid by the pool to the router (`ROUTER_SELF`) and unwrapped to
//! the user by a second inner call, `unwrapWETH9`, in the same
//! multicall. Because the value is exactly the input amount, `refundETH` is not attached:
//! there is nothing to refund, and an unused call would only cost gas.

use alloy_primitives::{keccak256, Address, U256};

use uropay_chain::contracts;
use uropay_core::{Error, OperationId, Result, SwapAction, Token, TokenAmount};

use crate::abi;
use crate::quote::{min_amount_out, wrapped_address, Quote};

/// Longest life a swap plan may have: five minutes.
pub const MAX_SWAP_LIFETIME_SECS: u64 = 300;

/// Conservative gas ceiling used when the swap cannot be estimated yet.
///
/// The usual case is an ERC-20 input without a sufficient allowance: the node rejects an
/// `eth_estimateGas` that would revert, so the plan starts with this ceiling and the
/// simulation reports [`crate::simulate::Simulation::ApproveRequired`] instead of
/// pretending the whole plan was simulated.
pub const SWAP_GAS_LIMIT: u64 = 300_000;

/// One contract call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    to: Address,
    data: Vec<u8>,
    value: U256,
}

impl Call {
    /// Destination contract.
    #[must_use]
    pub const fn to(&self) -> Address {
        self.to
    }

    /// Calldata.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Wei sent with the call.
    #[must_use]
    pub const fn value(&self) -> U256 {
        self.value
    }
}

/// What the planner needs from the chain at the moment of planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapSnapshot {
    /// Network the plan is bound to, always Sepolia.
    pub chain: uropay_core::ChainId,
    /// Sender's balance of `token_in`.
    pub token_in_balance: TokenAmount,
    /// Sender's native ETH balance: it pays the fee in every case.
    pub eth_balance: TokenAmount,
    /// Next nonce of the sender.
    pub nonce: u64,
    /// Gas ceiling, from `eth_estimateGas` or [`SWAP_GAS_LIMIT`].
    pub gas_limit: u64,
    /// EIP-1559 fee ceiling per gas.
    pub max_fee_per_gas: U256,
    /// EIP-1559 tip per gas.
    pub max_priority_fee_per_gas: U256,
    /// Unix time the plan is built at, for the deadline check.
    pub now_unix: u64,
    /// Spending limits current at planning time, pinned for the card.
    ///
    /// They are bound into the plan so what the user sees matches what was configured;
    /// the actual check is the policy engine (stage 4.1–4.2), not the planner.
    pub limits: uropay_core::Limits,
}

/// An immutable swap plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapPlan {
    id: OperationId,
    chain: uropay_core::ChainId,
    sender: Address,
    recipient: Address,
    token_in: Token,
    token_out: Token,
    amount_in: TokenAmount,
    amount_out_min: TokenAmount,
    fee_tier: u32,
    router: Address,
    pool: Address,
    nonce: u64,
    gas_limit: u64,
    max_fee_per_gas: U256,
    max_priority_fee_per_gas: U256,
    fee_ceiling: U256,
    deadline_unix: u64,
    expires_at_unix: u64,
    approve: Option<Call>,
    call: Call,
    limits: uropay_core::Limits,
}

/// SwapRouter02's `ADDRESS_THIS` (`address(2)`): "pay the router itself". For ETH output
/// the pool must pay WETH9 to the router, so that `unwrapWETH9` in the same multicall has
/// something to unwrap and sends ETH to the user. Paying the user directly leaves the
/// router empty and the multicall reverts with "Insufficient WETH9" (seen on Sepolia,
/// 2026-12-05, nonce 16).
pub const ROUTER_SELF: Address =
    Address::new([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);

/// Calldata for the swap itself: a deadline-bound multicall around `exactInputSingle`.
#[must_use]
pub fn swap_calldata(
    token_in: Token,
    token_out: Token,
    fee_tier: u32,
    recipient: Address,
    amount_in: U256,
    amount_out_min: U256,
    deadline_unix: u64,
) -> Vec<u8> {
    // ETH out: WETH9 goes to the router first, then `unwrapWETH9` pays the user in ETH.
    let pool_pays = if token_out == Token::Eth {
        ROUTER_SELF
    } else {
        recipient
    };
    let inner = abi::exact_input_single(
        wrapped_address(token_in),
        wrapped_address(token_out),
        fee_tier,
        pool_pays,
        amount_in,
        amount_out_min,
        U256::ZERO,
    );

    let mut calls = vec![inner];
    if token_out == Token::Eth {
        // The pool pays WETH9; the user asked for ETH.
        calls.push(abi::unwrap_weth9(amount_out_min, recipient));
    }

    abi::multicall_with_deadline(deadline_unix, &calls)
}

/// The router call plus the approve it needs, if any.
pub(crate) fn build_calls(
    action: &SwapAction,
    recipient: Address,
    amount_out_min: U256,
    fee_tier: u32,
) -> (Option<Call>, Call) {
    let data = swap_calldata(
        action.token_in,
        action.token_out,
        fee_tier,
        recipient,
        action.amount_in.base_units(),
        amount_out_min,
        action.deadline_unix,
    );

    let value = if action.token_in.is_native() {
        action.amount_in.base_units()
    } else {
        U256::ZERO
    };
    let call = Call {
        to: contracts::SWAP_ROUTER_02,
        data,
        value,
    };

    let approve = if action.token_in.is_native() {
        None
    } else {
        Some(Call {
            to: wrapped_address(action.token_in),
            data: abi::approve(contracts::SWAP_ROUTER_02, action.amount_in.base_units()),
            value: U256::ZERO,
        })
    };

    (approve, call)
}

/// Builds a swap plan, refusing anything that cannot be executed as asked.
///
/// # Errors
///
/// - [`Error::ZeroSender`] / [`Error::ZeroRecipient`] for zero addresses;
/// - [`Error::SameTokenSwap`], [`Error::TokenMismatch`], [`Error::ZeroAmount`],
///   [`Error::SlippageZero`], [`Error::SlippageTooHigh`] from the action;
/// - [`Error::DeadlineExpired`] / [`Error::DeadlineTooFar`] for a deadline outside the
///   five-minute window;
/// - [`Error::TokenMismatch`] if the quote is for other tokens or another input amount;
/// - [`Error::NotEnoughFunds`] if the input balance is below the amount;
/// - [`Error::NotEnoughForGas`] if ETH cannot cover the fee ceiling;
/// - [`Error::FeeInconsistent`] if the tip exceeds the fee ceiling;
/// - [`Error::Overflow`] if the fee ceiling does not fit in 256 bits.
pub fn plan_swap(
    action: SwapAction,
    sender: Address,
    recipient: Address,
    snapshot: &SwapSnapshot,
    quote: &Quote,
) -> Result<SwapPlan> {
    if sender.is_zero() {
        return Err(Error::ZeroSender);
    }
    if recipient.is_zero() {
        return Err(Error::ZeroRecipient);
    }
    action.validate()?;

    if quote.token_in() != action.token_in
        || quote.token_out() != action.token_out
        || quote.amount_in() != action.amount_in
    {
        return Err(Error::TokenMismatch);
    }

    // The floor in the action must be the floor the quote and slippage imply.
    if action.min_amount_out != min_amount_out(quote, action.slippage_bps)? {
        return Err(Error::ConfirmationRequired);
    }

    if action.deadline_unix <= snapshot.now_unix {
        return Err(Error::DeadlineExpired);
    }
    if action.deadline_unix - snapshot.now_unix > MAX_SWAP_LIFETIME_SECS {
        return Err(Error::DeadlineTooFar {
            max_seconds: MAX_SWAP_LIFETIME_SECS,
        });
    }

    if snapshot.token_in_balance.token() != action.token_in
        || snapshot.eth_balance.token() != Token::Eth
    {
        return Err(Error::TokenMismatch);
    }

    if snapshot.max_priority_fee_per_gas > snapshot.max_fee_per_gas {
        return Err(Error::FeeInconsistent);
    }

    let fee_ceiling = U256::from(snapshot.gas_limit)
        .checked_mul(snapshot.max_fee_per_gas)
        .ok_or(Error::Overflow)?;

    let amount_in = action.amount_in.base_units();
    let eth = snapshot.eth_balance.base_units();

    if action.token_in.is_native() {
        if amount_in > eth {
            return Err(Error::NotEnoughFunds { token: Token::Eth });
        }
        if amount_in.checked_add(fee_ceiling).ok_or(Error::Overflow)? > eth {
            return Err(Error::NotEnoughForGas);
        }
    } else {
        if amount_in > snapshot.token_in_balance.base_units() {
            return Err(Error::NotEnoughFunds {
                token: action.token_in,
            });
        }
        if fee_ceiling > eth {
            return Err(Error::NotEnoughForGas);
        }
    }

    let (approve, call) = build_calls(
        &action,
        recipient,
        action.min_amount_out.base_units(),
        quote.fee_tier(),
    );

    Ok(SwapPlan {
        id: derive_id(&action, sender, snapshot, quote),
        chain: snapshot.chain,
        sender,
        recipient,
        token_in: action.token_in,
        token_out: action.token_out,
        amount_in: action.amount_in,
        amount_out_min: action.min_amount_out,
        fee_tier: quote.fee_tier(),
        router: contracts::SWAP_ROUTER_02,
        pool: quote.pool(),
        nonce: snapshot.nonce,
        gas_limit: snapshot.gas_limit,
        max_fee_per_gas: snapshot.max_fee_per_gas,
        max_priority_fee_per_gas: snapshot.max_priority_fee_per_gas,
        fee_ceiling,
        deadline_unix: action.deadline_unix,
        expires_at_unix: action.deadline_unix,
        approve,
        call,
        limits: snapshot.limits,
    })
}

/// Operation ID derived from the plan's own immutable parameters.
///
/// Deterministic, not random: two different plans for the same sender, amount, nonce and
/// deadline are indistinguishable on chain, so they should get the same ID. The nonce is
/// what makes it unique in practice, exactly as it does for a transaction hash.
fn derive_id(
    action: &SwapAction,
    sender: Address,
    snapshot: &SwapSnapshot,
    quote: &Quote,
) -> OperationId {
    let mut material = Vec::with_capacity(20 + 2 * 32 + 8 + 8 + 20);
    material.extend_from_slice(sender.as_slice());
    material.extend_from_slice(&abi::word_u256(action.amount_in.base_units()));
    material.extend_from_slice(&abi::word_u256(action.min_amount_out.base_units()));
    material.extend_from_slice(&snapshot.nonce.to_be_bytes());
    material.extend_from_slice(&action.deadline_unix.to_be_bytes());
    material.extend_from_slice(quote.pool().as_slice());

    let digest = keccak256(&material);
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    OperationId::from_bytes(id)
}

impl SwapPlan {
    /// Unique ID of this plan.
    #[must_use]
    pub const fn id(&self) -> OperationId {
        self.id
    }

    /// Network this plan is bound to.
    #[must_use]
    pub const fn chain(&self) -> uropay_core::ChainId {
        self.chain
    }

    /// Account the input comes from.
    #[must_use]
    pub const fn sender(&self) -> Address {
        self.sender
    }

    /// Account the output goes to.
    #[must_use]
    pub const fn recipient(&self) -> Address {
        self.recipient
    }

    /// Token sold.
    #[must_use]
    pub const fn token_in(&self) -> Token {
        self.token_in
    }

    /// Token bought.
    #[must_use]
    pub const fn token_out(&self) -> Token {
        self.token_out
    }

    /// Exact input amount.
    #[must_use]
    pub const fn amount_in(&self) -> TokenAmount {
        self.amount_in
    }

    /// Floor on the output amount.
    #[must_use]
    pub const fn amount_out_min(&self) -> TokenAmount {
        self.amount_out_min
    }

    /// Fee tier of the pool.
    #[must_use]
    pub const fn fee_tier(&self) -> u32 {
        self.fee_tier
    }

    /// Router the call goes to.
    #[must_use]
    pub const fn router(&self) -> Address {
        self.router
    }

    /// Pool the quote came from.
    #[must_use]
    pub const fn pool(&self) -> Address {
        self.pool
    }

    /// Nonce pinned into the plan.
    #[must_use]
    pub const fn nonce(&self) -> u64 {
        self.nonce
    }

    /// Gas ceiling.
    #[must_use]
    pub const fn gas_limit(&self) -> u64 {
        self.gas_limit
    }

    /// Fee ceiling per gas.
    #[must_use]
    pub const fn max_fee_per_gas(&self) -> U256 {
        self.max_fee_per_gas
    }

    /// Tip per gas.
    #[must_use]
    pub const fn max_priority_fee_per_gas(&self) -> U256 {
        self.max_priority_fee_per_gas
    }

    /// The most this operation can cost in fees, in wei.
    #[must_use]
    pub const fn fee_ceiling(&self) -> U256 {
        self.fee_ceiling
    }

    /// Deadline passed to the router.
    #[must_use]
    pub const fn deadline_unix(&self) -> u64 {
        self.deadline_unix
    }

    /// When this plan stops being current.
    #[must_use]
    pub const fn expires_at_unix(&self) -> u64 {
        self.expires_at_unix
    }

    /// Whether the plan is expired at `now_unix`.
    #[must_use]
    pub const fn is_expired(&self, now_unix: u64) -> bool {
        now_unix >= self.expires_at_unix
    }

    /// The approve this plan needs first, if any.
    #[must_use]
    pub const fn approve(&self) -> Option<&Call> {
        self.approve.as_ref()
    }

    /// The router call.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.call
    }

    /// Spending limits pinned into the plan.
    #[must_use]
    pub const fn limits(&self) -> uropay_core::Limits {
        self.limits
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{plan_swap, swap_calldata, SwapSnapshot, MAX_SWAP_LIFETIME_SECS, SWAP_GAS_LIMIT};
    use crate::abi;
    use crate::quote::{Quote, FEE_TIER};
    use uropay_chain::contracts;
    use uropay_core::{ChainId, Error, SwapAction, Token, TokenAmount};

    const SENDER: &str = "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf";
    const RECIPIENT: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
    const MAX_FEE_PER_GAS: u64 = 1_000_000_000;
    const NOW: u64 = 1_700_000_000;
    const POOL: &str = "0x6418eec70f50913ff0d756b48d32ce7c02b47c47";

    fn sender() -> Address {
        SENDER.parse().expect("valid sender")
    }

    fn recipient() -> Address {
        RECIPIENT.parse().expect("valid recipient")
    }

    fn eth_wei(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Eth, U256::from(raw))
    }

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    fn pool() -> Address {
        POOL.parse().expect("valid pool")
    }

    fn quote(
        token_in: Token,
        token_out: Token,
        amount_in: TokenAmount,
        amount_out: TokenAmount,
    ) -> Quote {
        Quote::new(
            token_in,
            token_out,
            amount_in,
            amount_out,
            FEE_TIER,
            pool(),
            U256::ZERO,
            0,
            U256::from(120_000u64),
        )
    }

    fn eth_to_usdc() -> (Quote, SwapAction) {
        let amount_in = eth_wei(1_000_000_000_000_000_000);
        let q = quote(Token::Eth, Token::Usdc, amount_in, usdc(46_800_000_000));
        let action = SwapAction {
            token_in: Token::Eth,
            token_out: Token::Usdc,
            amount_in,
            min_amount_out: crate::quote::min_amount_out(&q, 100).expect("min out"),
            slippage_bps: 100,
            deadline_unix: NOW + MAX_SWAP_LIFETIME_SECS,
        };
        (q, action)
    }

    fn snapshot(
        token_in: Token,
        token_in_balance: TokenAmount,
        eth_balance: TokenAmount,
    ) -> SwapSnapshot {
        let _ = token_in;
        SwapSnapshot {
            chain: ChainId::SEPOLIA,
            token_in_balance,
            eth_balance,
            nonce: 3,
            gas_limit: SWAP_GAS_LIMIT,
            max_fee_per_gas: U256::from(MAX_FEE_PER_GAS),
            max_priority_fee_per_gas: U256::from(1u64),
            now_unix: NOW,
            limits: uropay_core::Limits::default(),
        }
    }

    #[test]
    fn an_eth_swap_pins_value_instead_of_an_approve() {
        let (q, action) = eth_to_usdc();
        let plan = plan_swap(
            action,
            sender(),
            recipient(),
            &snapshot(
                Token::Eth,
                eth_wei(2_000_000_000_000_000_000),
                eth_wei(2_000_000_000_000_000_000),
            ),
            &q,
        )
        .expect("plan");

        assert!(plan.approve().is_none(), "native input needs no approve");
        assert_eq!(plan.call().to(), contracts::SWAP_ROUTER_02);
        assert_eq!(plan.call().value(), action.amount_in.base_units());
        assert_eq!(plan.chain(), ChainId::SEPOLIA);
        assert_eq!(plan.deadline_unix(), action.deadline_unix);
        assert_eq!(plan.expires_at_unix(), action.deadline_unix);
        assert_eq!(plan.pool(), pool());
        assert!(!plan.is_expired(NOW));
        assert!(plan.is_expired(action.deadline_unix));
    }

    #[test]
    fn a_usdc_swap_adds_an_exact_approve() {
        let amount_in = usdc(10_000_000);
        let q = quote(
            Token::Usdc,
            Token::Eth,
            amount_in,
            eth_wei(215_000_000_000_000),
        );
        let action = SwapAction {
            token_in: Token::Usdc,
            token_out: Token::Eth,
            amount_in,
            min_amount_out: crate::quote::min_amount_out(&q, 100).expect("min out"),
            slippage_bps: 100,
            deadline_unix: NOW + 300,
        };
        let plan = plan_swap(
            action,
            sender(),
            recipient(),
            &snapshot(Token::Usdc, amount_in, eth_wei(1_000_000_000_000_000_000)),
            &q,
        )
        .expect("plan");

        let approve = plan.approve().expect("approve");
        assert_eq!(approve.to(), contracts::USDC);
        assert_eq!(approve.value(), U256::ZERO);
        let data = approve.data();
        assert_eq!(&data[..4], &abi::selector("approve(address,uint256)"));
        assert_eq!(
            &data[36..68],
            &abi::word_u256(amount_in.base_units()),
            "approve is exact, not infinite"
        );

        assert_eq!(
            plan.call().value(),
            U256::ZERO,
            "no ETH is sent with a token swap"
        );
    }

    #[test]
    fn an_eth_output_is_unwrapped_in_the_same_multicall() {
        let calldata = swap_calldata(
            Token::Usdc,
            Token::Eth,
            FEE_TIER,
            recipient(),
            U256::from(10_000_000u64),
            U256::from(210_000_000_000_000u64),
            NOW + 300,
        );
        assert_eq!(
            &calldata[..4],
            &abi::selector("multicall(uint256,bytes[])"),
            "deadline needs the multicall wrapper"
        );
        assert_eq!(
            &calldata[68..100],
            &abi::word_u256(U256::from(2u8)),
            "swap plus unwrapWETH9"
        );
        // The pool pays the router, and the router pays the user.
        let swap_at = calldata
            .windows(4)
            .position(|window| window == abi::exact_input_single_selector())
            .expect("exactInputSingle inside");
        let pool_pays = &calldata[swap_at + 4 + 3 * 32..swap_at + 4 + 4 * 32];
        assert_eq!(pool_pays, &abi::word_address(super::ROUTER_SELF));
        let unwrap_at = calldata
            .windows(4)
            .position(|window| window == abi::selector("unwrapWETH9(uint256,address)"))
            .expect("unwrapWETH9 inside");
        let user = &calldata[unwrap_at + 4 + 32..unwrap_at + 4 + 64];
        assert_eq!(user, &abi::word_address(recipient()));

        let calldata = swap_calldata(
            Token::Eth,
            Token::Usdc,
            FEE_TIER,
            recipient(),
            U256::from(1_000_000_000_000_000_000u64),
            U256::from(46_000_000_000u64),
            NOW + 300,
        );
        assert_eq!(
            &calldata[68..100],
            &abi::word_u256(U256::from(1u8)),
            "no unwrap when the output is already USDC"
        );
        let swap_at = calldata
            .windows(4)
            .position(|window| window == abi::exact_input_single_selector())
            .expect("exactInputSingle inside");
        assert_eq!(
            &calldata[swap_at + 4 + 3 * 32..swap_at + 4 + 4 * 32],
            &abi::word_address(recipient()),
            "a token output goes straight to the user"
        );
    }

    #[test]
    fn the_id_is_stable_and_changes_with_the_nonce_or_deadline() {
        let (q, action) = eth_to_usdc();
        let snap = snapshot(
            Token::Eth,
            eth_wei(2_000_000_000_000_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );

        let first = plan_swap(action, sender(), recipient(), &snap, &q).expect("plan");
        let second = plan_swap(action, sender(), recipient(), &snap, &q).expect("plan");
        assert_eq!(first.id(), second.id(), "same inputs, same id");

        let mut other_nonce = snap;
        other_nonce.nonce = 4;
        let third = plan_swap(action, sender(), recipient(), &other_nonce, &q).expect("plan");
        assert_ne!(first.id(), third.id(), "the nonce must change the id");
    }

    #[test]
    fn a_deadline_outside_the_five_minute_window_is_refused() {
        let (q, action) = eth_to_usdc();
        let snap = snapshot(
            Token::Eth,
            eth_wei(2_000_000_000_000_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );

        let mut expired = action;
        expired.deadline_unix = NOW;
        assert!(matches!(
            plan_swap(expired, sender(), recipient(), &snap, &q),
            Err(Error::DeadlineExpired)
        ));

        let mut too_far = action;
        too_far.deadline_unix = NOW + MAX_SWAP_LIFETIME_SECS + 1;
        assert!(matches!(
            plan_swap(too_far, sender(), recipient(), &snap, &q),
            Err(Error::DeadlineTooFar { .. })
        ));
    }

    #[test]
    fn the_floor_must_match_the_quote_and_slippage() {
        let (q, mut action) = eth_to_usdc();
        let snap = snapshot(
            Token::Eth,
            eth_wei(2_000_000_000_000_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );

        action.min_amount_out = usdc(1);
        assert!(matches!(
            plan_swap(action, sender(), recipient(), &snap, &q),
            Err(Error::ConfirmationRequired)
        ));
    }

    #[test]
    fn a_quote_for_another_amount_is_refused() {
        let (_q, action) = eth_to_usdc();
        let snap = snapshot(
            Token::Eth,
            eth_wei(2_000_000_000_000_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );

        let other = quote(
            Token::Eth,
            Token::Usdc,
            eth_wei(500_000_000_000_000_000),
            usdc(23_000_000_000),
        );
        assert!(matches!(
            plan_swap(action, sender(), recipient(), &snap, &other),
            Err(Error::TokenMismatch)
        ));
    }

    #[test]
    fn balances_and_gas_are_checked() {
        let (q, action) = eth_to_usdc();

        assert!(matches!(
            plan_swap(
                action,
                sender(),
                recipient(),
                &snapshot(Token::Eth, eth_wei(1), eth_wei(1)),
                &q
            ),
            Err(Error::NotEnoughFunds { token: Token::Eth })
        ));

        // Ровно сумма + потолок комиссии не покрыты на 1 wei.
        let fee = U256::from(SWAP_GAS_LIMIT) * U256::from(MAX_FEE_PER_GAS);
        let short = action.amount_in.base_units() + fee - U256::from(1u64);
        let short = TokenAmount::from_base_units(Token::Eth, short);
        assert!(matches!(
            plan_swap(
                action,
                sender(),
                recipient(),
                &snapshot(Token::Eth, short, short),
                &q
            ),
            Err(Error::NotEnoughForGas)
        ));
    }

    #[test]
    fn zero_addresses_are_refused() {
        let (q, action) = eth_to_usdc();
        let snap = snapshot(
            Token::Eth,
            eth_wei(2_000_000_000_000_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );

        assert!(matches!(
            plan_swap(action, Address::ZERO, recipient(), &snap, &q),
            Err(Error::ZeroSender)
        ));
        assert!(matches!(
            plan_swap(action, sender(), Address::ZERO, &snap, &q),
            Err(Error::ZeroRecipient)
        ));
    }

    #[test]
    fn the_fee_ceiling_covers_the_whole_gas_limit() {
        let (q, action) = eth_to_usdc();
        let sweeps = SwapSnapshot {
            gas_limit: SWAP_GAS_LIMIT,
            ..snapshot(
                Token::Eth,
                eth_wei(2_000_000_000_000_000_000),
                eth_wei(2_000_000_000_000_000_000),
            )
        };
        let plan = plan_swap(action, sender(), recipient(), &sweeps, &q).expect("plan");
        assert_eq!(
            plan.fee_ceiling(),
            U256::from(SWAP_GAS_LIMIT) * U256::from(MAX_FEE_PER_GAS)
        );
        assert_eq!(plan.nonce(), 3);
        assert_eq!(plan.router(), contracts::SWAP_ROUTER_02);
        assert_eq!(plan.fee_tier(), FEE_TIER);
        assert_eq!(plan.limits(), uropay_core::Limits::default());
    }

    #[test]
    fn a_bad_snapshot_is_refused() {
        let (q, action) = eth_to_usdc();
        let wrong = snapshot(
            Token::Eth,
            usdc(2_000_000),
            eth_wei(2_000_000_000_000_000_000),
        );
        assert!(matches!(
            plan_swap(action, sender(), recipient(), &wrong, &q),
            Err(Error::TokenMismatch)
        ));
    }
}
