//! Transaction planning: a validated action plus chain context becomes an immutable plan.
//!
//! Planning is pure. It takes the user's action and a snapshot of the chain — balances,
//! nonce, EIP-1559 fees — and either produces a [`TransferPlan`] or refuses with a typed
//! error. Nothing here reads the key, signs or sends; that is stage 4.6 and only after
//! Touch ID.
//!
//! Two shapes of transfer exist and they differ in who pays the fee:
//!
//! - **ETH**: the amount and the fee come out of the same balance, so the check is
//!   `amount + fee_ceiling <= eth_balance`. The calldata is empty.
//! - **USDC**: the amount comes out of the token balance, the fee out of ETH, so the
//!   checks are separate. The calldata is `transfer(address,uint256)`.
//!
//! The fee is pinned as a **ceiling** (`gas_limit * max_fee_per_gas`), not as an estimate:
//! the user authorizes the most that can be spent, never less.
//!
//! Stage 3.10 note: the plan does not yet carry an operation ID, expiry or the token
//! contract address. Those are pinned in 3.7/3.10, together with the swap calldata.

use std::fmt;

use alloy_primitives::{keccak256, Address, U256};

use crate::address::Recipient;
use crate::chain::ChainId;
use crate::error::{Error, Result};
use crate::money::TokenAmount;
use crate::op::{OperationId, TransferAction};
use crate::token::Token;

/// Gas used by a plain ETH transfer: no calldata, no contract, exactly 21000.
pub const ETH_TRANSFER_GAS: u64 = 21_000;

/// Gas floor for an ERC-20 `transfer`, and the limit when the node gave no estimate.
///
/// Not enough on its own: Sepolia USDC measured 54 644 to an existing holder but 154 139 to
/// an address that never held it. So the plan takes the node's estimate plus a quarter
/// ([`transfer_gas_limit`]) and never goes below this floor.
pub const ERC20_TRANSFER_GAS: u64 = 65_000;

/// Most gas an ERC-20 `transfer` may be given. Unused gas is refunded; the cap only bounds
/// the fee ceiling the user is shown.
pub const ERC20_TRANSFER_GAS_CEILING: u64 = 300_000;

/// Longest life a transfer plan may have: five minutes.
///
/// Balances, fees and the nonce move; a plan older than that is not what the user saw.
pub const MAX_TRANSFER_LIFETIME_SECS: u64 = 300;

/// 4-byte selector of `transfer(address,uint256)`.
///
/// Derived, not guessed: a unit test hashes the signature and compares.
pub const TRANSFER_SELECTOR: [u8; 4] = [0xa9, 0x05, 0x9c, 0xbb];

/// What the planner needs from the chain at the moment of planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainSnapshot {
    /// Network the plan is bound to, always Sepolia.
    pub chain: ChainId,
    /// Sender's balance of the token being sent.
    pub balance: TokenAmount,
    /// Sender's native ETH balance: it pays the fee in every case.
    pub eth_balance: TokenAmount,
    /// Next nonce of the sender.
    pub nonce: u64,
    /// EIP-1559 fee ceiling per gas.
    pub max_fee_per_gas: U256,
    /// EIP-1559 tip per gas.
    pub max_priority_fee_per_gas: U256,
    /// Unix time the plan is built at.
    pub now_unix: u64,
    /// The node's `eth_estimateGas` for the token transfer; `None` for ETH or when there is
    /// no estimate. See [`transfer_gas_limit`].
    pub token_gas_estimate: Option<u64>,
}

/// A planned transfer. Immutable once built.
///
/// Fields are private and there are no setters: a plan that could change after the user
/// saw it would be a plan the user did not authorize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPlan {
    id: OperationId,
    chain: ChainId,
    sender: Address,
    recipient: Recipient,
    token: Token,
    amount: TokenAmount,
    nonce: u64,
    gas_limit: u64,
    max_fee_per_gas: U256,
    max_priority_fee_per_gas: U256,
    fee_ceiling: U256,
    calldata: Vec<u8>,
    eth_value: U256,
    created_at_unix: u64,
    expires_at_unix: u64,
}

/// Builds a transfer plan, refusing anything that cannot be executed as asked.
///
/// # Errors
///
/// - [`Error::ZeroSender`] for the zero address, which no key controls;
/// - [`Error::ZeroAmount`] / [`Error::TokenMismatch`] from [`TransferAction::validate`];
/// - [`Error::TokenMismatch`] if the snapshot is for another token, or its ETH part is
///   not ETH;
/// - [`Error::NotEnoughFunds`] if the token balance is below the amount;
/// - [`Error::NotEnoughForGas`] if the ETH balance cannot cover the fee ceiling (for ETH
///   that means amount plus fee);
/// - [`Error::FeeInconsistent`] if the tip exceeds the fee ceiling;
/// - [`Error::Overflow`] if the fee ceiling does not fit in 256 bits.
pub fn plan_transfer(
    action: TransferAction,
    sender: Address,
    snapshot: &ChainSnapshot,
) -> Result<TransferPlan> {
    if sender.is_zero() {
        return Err(Error::ZeroSender);
    }

    action.validate()?;

    if snapshot.balance.token() != action.token || snapshot.eth_balance.token() != Token::Eth {
        return Err(Error::TokenMismatch);
    }

    if snapshot.max_priority_fee_per_gas > snapshot.max_fee_per_gas {
        return Err(Error::FeeInconsistent);
    }

    let gas_limit = transfer_gas_limit(action.token, snapshot.token_gas_estimate);
    let fee_ceiling = U256::from(gas_limit)
        .checked_mul(snapshot.max_fee_per_gas)
        .ok_or(Error::Overflow)?;

    let amount = action.amount.base_units();
    let eth = snapshot.eth_balance.base_units();

    if action.token.is_native() {
        // Amount and fee share one balance.
        if amount > eth {
            return Err(Error::NotEnoughFunds { token: Token::Eth });
        }
        if amount.checked_add(fee_ceiling).ok_or(Error::Overflow)? > eth {
            return Err(Error::NotEnoughForGas);
        }
    } else {
        // The amount is the token's business, the fee is ETH's.
        if amount > snapshot.balance.base_units() {
            return Err(Error::NotEnoughFunds {
                token: action.token,
            });
        }
        if fee_ceiling > eth {
            return Err(Error::NotEnoughForGas);
        }
    }

    let (calldata, eth_value) = if action.token.is_native() {
        (Vec::new(), amount)
    } else {
        (transfer_calldata(action.to, amount), U256::ZERO)
    };

    let expires_at_unix = snapshot
        .now_unix
        .checked_add(MAX_TRANSFER_LIFETIME_SECS)
        .ok_or(Error::Overflow)?;
    let id = derive_id(sender, &action, snapshot.nonce, expires_at_unix);

    Ok(TransferPlan {
        id,
        chain: snapshot.chain,
        sender,
        recipient: action.to,
        token: action.token,
        amount: action.amount,
        nonce: snapshot.nonce,
        gas_limit,
        max_fee_per_gas: snapshot.max_fee_per_gas,
        max_priority_fee_per_gas: snapshot.max_priority_fee_per_gas,
        fee_ceiling,
        calldata,
        eth_value,
        created_at_unix: snapshot.now_unix,
        expires_at_unix,
    })
}

/// Operation ID derived from the plan's own immutable parameters.
///
/// Deterministic, not random: two plans with the same sender, recipient, amount, token,
/// nonce and expiry are identical on chain, so they get the same ID. The nonce is what
/// makes it unique in practice, exactly as it does for a transaction hash.
fn derive_id(
    sender: Address,
    action: &TransferAction,
    nonce: u64,
    expires_at_unix: u64,
) -> OperationId {
    let mut material = Vec::with_capacity(20 + 20 + 8 + 32 + 8 + 8);
    material.extend_from_slice(sender.as_slice());
    material.extend_from_slice(action.to.address().as_slice());
    material.extend_from_slice(action.token.symbol().as_bytes());
    material.extend_from_slice(&action.amount.base_units().to_be_bytes::<32>());
    material.extend_from_slice(&nonce.to_be_bytes());
    material.extend_from_slice(&expires_at_unix.to_be_bytes());

    let digest = keccak256(&material);
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    OperationId::from_bytes(id)
}

/// Gas limit for a transfer of `token`: exactly 21 000 for ETH; for a token the estimate
/// plus a quarter, at least [`ERC20_TRANSFER_GAS`] and at most
/// [`ERC20_TRANSFER_GAS_CEILING`].
#[must_use]
pub const fn transfer_gas_limit(token: Token, estimate: Option<u64>) -> u64 {
    if token.is_native() {
        return ETH_TRANSFER_GAS;
    }
    let Some(estimate) = estimate else {
        return ERC20_TRANSFER_GAS;
    };
    let padded = estimate.saturating_add(estimate / 4);
    if padded < ERC20_TRANSFER_GAS {
        ERC20_TRANSFER_GAS
    } else if padded > ERC20_TRANSFER_GAS_CEILING {
        ERC20_TRANSFER_GAS_CEILING
    } else {
        padded
    }
}

/// Gas ceiling for a transfer of `token` without an estimate.
#[must_use]
pub const fn gas_limit(token: Token) -> u64 {
    if token.is_native() {
        ETH_TRANSFER_GAS
    } else {
        ERC20_TRANSFER_GAS
    }
}

impl TransferPlan {
    /// Unique ID of this plan.
    #[must_use]
    pub const fn id(&self) -> OperationId {
        self.id
    }

    /// When this plan stops being current.
    #[must_use]
    pub const fn expires_at_unix(&self) -> u64 {
        self.expires_at_unix
    }

    /// When this plan was built.
    #[must_use]
    pub const fn created_at_unix(&self) -> u64 {
        self.created_at_unix
    }

    /// Whether the plan is expired at `now_unix`.
    #[must_use]
    pub const fn is_expired(&self, now_unix: u64) -> bool {
        now_unix >= self.expires_at_unix
    }

    /// Network this plan is bound to.
    #[must_use]
    pub const fn chain(&self) -> ChainId {
        self.chain
    }

    /// Account the funds leave.
    #[must_use]
    pub const fn sender(&self) -> Address {
        self.sender
    }

    /// Where the funds go.
    #[must_use]
    pub const fn recipient(&self) -> Recipient {
        self.recipient
    }

    /// Token being sent.
    #[must_use]
    pub const fn token(&self) -> Token {
        self.token
    }

    /// Amount being sent, in base units.
    #[must_use]
    pub const fn amount(&self) -> TokenAmount {
        self.amount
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

    /// Call data: empty for ETH, `transfer(address,uint256)` for a token.
    #[must_use]
    pub fn calldata(&self) -> &[u8] {
        &self.calldata
    }

    /// Wei sent with the call: the amount for ETH, zero for a token.
    #[must_use]
    pub const fn eth_value(&self) -> U256 {
        self.eth_value
    }
}

impl fmt::Display for TransferPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fee = TokenAmount::from_base_units(Token::Eth, self.fee_ceiling);
        write!(
            f,
            "Transfer {} → {}; fee ceiling {fee}, nonce {}",
            self.amount, self.recipient, self.nonce
        )
    }
}

/// ABI calldata for `transfer(address,uint256)`.
#[must_use]
pub fn transfer_calldata(to: Recipient, amount: U256) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + 32 + 32);
    bytes.extend_from_slice(&TRANSFER_SELECTOR);
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(to.address().as_slice());
    bytes.extend_from_slice(&amount.to_be_bytes::<32>());
    bytes
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{
        gas_limit, plan_transfer, ChainSnapshot, ERC20_TRANSFER_GAS, ETH_TRANSFER_GAS,
        MAX_TRANSFER_LIFETIME_SECS, TRANSFER_SELECTOR,
    };
    use crate::address::Recipient;
    use crate::error::Error;
    use crate::money::TokenAmount;
    use crate::op::TransferAction;
    use crate::token::Token;

    const SENDER: &str = "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf";
    const RECIPIENT: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
    const MAX_FEE_PER_GAS: u64 = 1_000_000_000;

    fn sender() -> Address {
        SENDER.parse().expect("valid sender")
    }

    fn recipient() -> Recipient {
        RECIPIENT.parse().expect("valid recipient")
    }

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    fn eth_wei(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Eth, U256::from(raw))
    }

    fn action(token: Token, amount: TokenAmount) -> TransferAction {
        TransferAction {
            token,
            to: recipient(),
            amount,
        }
    }

    fn snapshot(balance: TokenAmount, eth_balance: TokenAmount) -> ChainSnapshot {
        ChainSnapshot {
            chain: crate::chain::ChainId::SEPOLIA,
            balance,
            eth_balance,
            nonce: 7,
            max_fee_per_gas: U256::from(MAX_FEE_PER_GAS),
            max_priority_fee_per_gas: U256::from(1u64),
            now_unix: 1_700_000_000,
            token_gas_estimate: None,
        }
    }

    #[test]
    fn the_token_gas_follows_the_estimate_within_bounds() {
        use super::{transfer_gas_limit, ERC20_TRANSFER_GAS_CEILING};
        // Sepolia USDC to an address that never held it: 154 139 measured.
        assert_eq!(transfer_gas_limit(Token::Usdc, Some(154_139)), 192_673);
        // To an existing holder: 54 644 → the floor.
        assert_eq!(transfer_gas_limit(Token::Usdc, Some(54_644)), 68_305);
        assert_eq!(transfer_gas_limit(Token::Usdc, Some(10_000)), 65_000);
        assert_eq!(transfer_gas_limit(Token::Usdc, None), 65_000);
        assert_eq!(
            transfer_gas_limit(Token::Usdc, Some(u64::MAX)),
            ERC20_TRANSFER_GAS_CEILING
        );
        // ETH is exactly 21 000 whatever the node says.
        assert_eq!(transfer_gas_limit(Token::Eth, Some(500_000)), 21_000);
    }

    #[test]
    fn the_selector_matches_the_signature_hash() {
        let digest = alloy_primitives::keccak256(b"transfer(address,uint256)");
        assert_eq!(&digest[..4], &TRANSFER_SELECTOR);
    }

    #[test]
    fn a_usdc_plan_has_transfer_calldata_and_no_eth_value() {
        let plan = plan_transfer(
            action(Token::Usdc, usdc(10_000_000)),
            sender(),
            &snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");

        assert_eq!(plan.token(), Token::Usdc);
        assert_eq!(plan.amount(), usdc(10_000_000));
        assert_eq!(plan.recipient(), recipient());
        assert_eq!(plan.sender(), sender());
        assert_eq!(plan.chain(), crate::chain::ChainId::SEPOLIA);
        assert_eq!(plan.nonce(), 7);
        assert_eq!(plan.gas_limit(), ERC20_TRANSFER_GAS);
        assert_eq!(
            plan.fee_ceiling(),
            U256::from(ERC20_TRANSFER_GAS) * U256::from(MAX_FEE_PER_GAS)
        );
        assert_eq!(plan.eth_value(), U256::ZERO);

        let calldata = plan.calldata();
        assert_eq!(&calldata[..4], &TRANSFER_SELECTOR, "selector");
        assert_eq!(calldata.len(), 4 + 32 + 32, "selector and two words");
        assert_eq!(&calldata[4..16], &[0u8; 12], "12-byte left padding");
        assert_eq!(&calldata[16..36], recipient().address().as_slice());
        assert_eq!(
            &calldata[36..68],
            &U256::from(10_000_000u64).to_be_bytes::<32>()
        );
    }

    #[test]
    fn an_eth_plan_has_no_calldata_and_sends_the_value() {
        let plan = plan_transfer(
            action(Token::Eth, eth_wei(1_000_000_000_000_000_000)),
            sender(),
            &snapshot(
                eth_wei(2_000_000_000_000_000_000),
                eth_wei(2_000_000_000_000_000_000),
            ),
        )
        .expect("plan");

        assert_eq!(plan.gas_limit(), ETH_TRANSFER_GAS);
        assert!(plan.calldata().is_empty(), "plain ETH has no calldata");
        assert_eq!(plan.eth_value(), U256::from(1_000_000_000_000_000_000u64));
        assert_eq!(plan.token(), Token::Eth);
    }

    #[test]
    fn eth_transfer_reserves_the_fee_out_of_the_same_balance() {
        // Ровно хватает: amount + fee == balance.
        let amount = eth_wei(1_000_000_000_000_000_000);
        let fee = U256::from(ETH_TRANSFER_GAS) * U256::from(MAX_FEE_PER_GAS);
        let exact = amount.base_units() + fee;
        let exact_balance = TokenAmount::from_base_units(Token::Eth, exact);

        assert!(plan_transfer(
            action(Token::Eth, amount),
            sender(),
            &snapshot(exact_balance, exact_balance)
        )
        .is_ok());

        // На один wei меньше — и на газ не хватает.
        let short = TokenAmount::from_base_units(Token::Eth, exact - U256::from(1u64));
        assert!(matches!(
            plan_transfer(
                action(Token::Eth, amount),
                sender(),
                &snapshot(short, short)
            ),
            Err(Error::NotEnoughForGas)
        ));
    }

    #[test]
    fn a_usdc_plan_needs_eth_only_for_the_fee() {
        let amount = usdc(5_000_000);
        let fee = U256::from(ERC20_TRANSFER_GAS) * U256::from(MAX_FEE_PER_GAS);

        // ETH ровно на комиссию — план возможен.
        let exact = TokenAmount::from_base_units(Token::Eth, fee);
        assert!(plan_transfer(
            action(Token::Usdc, amount),
            sender(),
            &snapshot(amount, exact)
        )
        .is_ok());

        let short = TokenAmount::from_base_units(Token::Eth, fee - U256::from(1u64));
        assert!(matches!(
            plan_transfer(
                action(Token::Usdc, amount),
                sender(),
                &snapshot(amount, short)
            ),
            Err(Error::NotEnoughForGas)
        ));
    }

    #[test]
    fn the_token_balance_must_cover_the_amount() {
        assert!(matches!(
            plan_transfer(
                action(Token::Usdc, usdc(10_000_000)),
                sender(),
                &snapshot(usdc(9_999_999), eth_wei(1_000_000_000_000_000_000))
            ),
            Err(Error::NotEnoughFunds { token: Token::Usdc })
        ));
    }

    #[test]
    fn zero_sender_and_zero_amount_are_refused() {
        assert!(matches!(
            plan_transfer(
                action(Token::Usdc, usdc(1)),
                Address::ZERO,
                &snapshot(usdc(1), eth_wei(1_000_000_000_000_000_000))
            ),
            Err(Error::ZeroSender)
        ));

        assert!(matches!(
            plan_transfer(
                action(Token::Usdc, usdc(0)),
                sender(),
                &snapshot(usdc(1), eth_wei(1_000_000_000_000_000_000))
            ),
            Err(Error::ZeroAmount)
        ));
    }

    #[test]
    fn a_snapshot_for_another_token_is_refused() {
        // Актив собираются отправить USDC, а в снимке баланс ETH.
        assert!(matches!(
            plan_transfer(
                action(Token::Usdc, usdc(1)),
                sender(),
                &snapshot(
                    eth_wei(1_000_000_000_000_000_000),
                    eth_wei(1_000_000_000_000_000_000)
                )
            ),
            Err(Error::TokenMismatch)
        ));
    }

    #[test]
    fn the_fee_ceiling_must_fit_in_256_bits() {
        let mut context = snapshot(usdc(1), eth_wei(1_000_000_000_000_000_000));
        context.max_fee_per_gas = U256::MAX;
        context.max_priority_fee_per_gas = U256::ZERO;

        assert!(matches!(
            plan_transfer(action(Token::Usdc, usdc(1)), sender(), &context),
            Err(Error::Overflow)
        ));
    }

    #[test]
    fn a_tip_above_the_fee_ceiling_is_refused() {
        let mut context = snapshot(usdc(1), eth_wei(1_000_000_000_000_000_000));
        context.max_priority_fee_per_gas = U256::from(MAX_FEE_PER_GAS + 1);

        assert!(matches!(
            plan_transfer(action(Token::Usdc, usdc(1)), sender(), &context),
            Err(Error::FeeInconsistent)
        ));
    }

    #[test]
    fn decimals_are_carried_as_base_units_without_rounding() {
        // 0.000001 USDC — минимальная единица, и в calldata попадает ровно 1.
        let amount = TokenAmount::parse(Token::Usdc, "0.000001").expect("valid");
        let plan = plan_transfer(
            action(Token::Usdc, amount),
            sender(),
            &snapshot(usdc(1), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");

        assert_eq!(
            &plan.calldata()[36..68],
            &U256::from(1u64).to_be_bytes::<32>()
        );

        let one_eth = TokenAmount::parse(Token::Eth, "1").expect("valid");
        assert_eq!(
            one_eth.base_units(),
            U256::from(10u8).pow(U256::from(18u8)),
            "18 decimals, exact"
        );
    }

    #[test]
    fn display_is_human_readable_and_shows_the_recipient() {
        let plan = plan_transfer(
            action(Token::Usdc, usdc(10_000_000)),
            sender(),
            &snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");

        let text = plan.to_string();
        assert!(text.contains("10 USDC"), "{text}");
        assert!(
            text.contains(RECIPIENT),
            "the card must name the recipient: {text}"
        );
        assert!(text.contains("fee ceiling"), "{text}");
        assert!(text.contains("USDC"), "{text}");
    }

    #[test]
    fn gas_limits_are_the_documented_constants() {
        assert_eq!(gas_limit(Token::Eth), 21_000);
        assert_eq!(gas_limit(Token::Usdc), 65_000);
    }

    #[test]
    fn the_id_is_stable_and_changes_with_the_nonce() {
        let amount = usdc(10_000_000);
        let first = plan_transfer(
            action(Token::Usdc, amount),
            sender(),
            &snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");
        let second = plan_transfer(
            action(Token::Usdc, amount),
            sender(),
            &snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");
        assert_eq!(first.id(), second.id(), "same inputs, same id");

        let mut other = snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000));
        other.nonce = 8;
        let third = plan_transfer(action(Token::Usdc, amount), sender(), &other).expect("plan");
        assert_ne!(first.id(), third.id(), "the nonce must change the id");
    }

    #[test]
    fn the_plan_expires_after_five_minutes() {
        let plan = plan_transfer(
            action(Token::Usdc, usdc(10_000_000)),
            sender(),
            &snapshot(usdc(10_000_000), eth_wei(1_000_000_000_000_000_000)),
        )
        .expect("plan");

        assert_eq!(
            plan.expires_at_unix(),
            plan.created_at_unix() + MAX_TRANSFER_LIFETIME_SECS
        );
        assert!(!plan.is_expired(plan.expires_at_unix() - 1));
        assert!(plan.is_expired(plan.expires_at_unix()));
    }
}
