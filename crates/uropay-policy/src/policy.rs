//! The policy engine: what UroPay is allowed to execute.
//!
//! One function, one answer. [`Policy::evaluate`] takes the facts of a plan — network,
//! token, amounts, fee, contracts called, USD value, expiry — plus today's spending state,
//! and either allows the plan or stops it with a typed error.
//!
//! The rules, in order:
//!
//! 1. **Sepolia only.** Mainnet and every other chain are refused before anything else.
//! 2. **The plan is current.** An expired plan is not what the user saw.
//! 3. **Allowed contracts only.** A plan may call USDC, WETH9 and the Uniswap router and
//!    nothing else; an arbitrary `to` with calldata is exactly the class of operation this
//!    allowlist exists to stop.
//! 4. **The fee fits.** There must be enough ETH for the fee ceiling.
//! 5. **The balance fits.** The token amount, plus the fee for native ETH.
//! 6. **The limits fit.** Per payment, then daily with reserved amounts counted.
//! 7. **The value is visible.** A spend worth less than one cent cannot be accounted for.

use alloy_primitives::{Address, U256};

use uropay_chain::contracts;
use uropay_core::{ChainId, Error, Limits, Result, Token, UsdCents};

use crate::limits::{day_of, DayState};

/// Kind of operation the policy can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A transfer of ETH or USDC.
    Transfer,
    /// An exact-input swap on Uniswap v3.
    Swap,
}

impl Kind {
    /// Stable lowercase name for the journal and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transfer => "transfer",
            Self::Swap => "swap",
        }
    }

    /// Parses the name written by [`Kind::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "transfer" => Some(Self::Transfer),
            "swap" => Some(Self::Swap),
            _ => None,
        }
    }
}

/// Contracts a UroPay plan may call.
///
/// The router calls USDC and WETH9 through the pool; the approve calls USDC. Anything
/// outside this list is refused, so a plan cannot be talked into an arbitrary call.
pub const ALLOWED_CONTRACTS: [Address; 4] = [
    contracts::USDC,
    contracts::WETH9,
    contracts::SWAP_ROUTER_02,
    contracts::QUOTER_V2,
];

/// Everything the policy needs to know about one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyFacts {
    /// Operation kind.
    pub kind: Kind,
    /// Network, always Sepolia.
    pub chain: ChainId,
    /// Token being spent.
    pub token: Token,
    /// Sender's balance of `token`.
    pub token_balance: U256,
    /// Sender's native ETH balance.
    pub eth_balance: U256,
    /// Amount being spent, in base units.
    pub amount: U256,
    /// Most the operation can pay in fees, in wei.
    pub fee_ceiling: U256,
    /// Value of the spend in whole cents.
    pub usd_value: UsdCents,
    /// Contracts the plan calls with calldata. Empty for a native ETH transfer.
    pub call_targets: Vec<Address>,
    /// When the plan stops being current.
    pub expires_at_unix: u64,
    /// Current unix time.
    pub now_unix: u64,
}

/// A policy with the user's spending limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    limits: Limits,
}

impl Policy {
    /// A policy over `limits`.
    #[must_use]
    pub const fn new(limits: Limits) -> Self {
        Self { limits }
    }

    /// The limits this policy enforces.
    #[must_use]
    pub const fn limits(self) -> Limits {
        self.limits
    }

    /// Decides whether the plan may be shown and, later, signed.
    ///
    /// # Errors
    ///
    /// - [`Error::UnsupportedNetwork`] for anything but Sepolia;
    /// - [`Error::PlanExpired`] for a plan past its lifetime;
    /// - [`Error::ContractNotAllowed`] for a call target outside the allowlist;
    /// - [`Error::ZeroAmount`] / [`Error::ValueBelowCent`] for spends limits cannot see;
    /// - [`Error::NotEnoughForGas`] / [`Error::NotEnoughFunds`] for balances;
    /// - [`Error::LimitExceededPayment`] / [`Error::LimitExceededDaily`] for payment limits,
    ///   [`Error::SwapLimitExceeded`] / [`Error::SwapLimitExceededDaily`] for a swap;
    /// - [`Error::StateInvalid`] if `day` is not today's state;
    /// - [`Error::Overflow`] if a sum does not fit in 256 bits.
    pub fn evaluate(&self, facts: &PolicyFacts, day: DayState) -> Result<()> {
        if facts.chain != ChainId::SEPOLIA {
            return Err(Error::UnsupportedNetwork {
                chain_id: facts.chain.get(),
            });
        }

        if facts.amount.is_zero() {
            return Err(Error::ZeroAmount);
        }

        if facts.now_unix >= facts.expires_at_unix {
            return Err(Error::PlanExpired);
        }

        for target in &facts.call_targets {
            if !ALLOWED_CONTRACTS.contains(target) {
                return Err(Error::ContractNotAllowed);
            }
        }

        if facts.fee_ceiling > facts.eth_balance {
            return Err(Error::NotEnoughForGas);
        }

        if facts.token.is_native() {
            if facts.amount > facts.token_balance {
                return Err(Error::NotEnoughFunds { token: Token::Eth });
            }
            let total = facts
                .amount
                .checked_add(facts.fee_ceiling)
                .ok_or(Error::Overflow)?;
            if total > facts.eth_balance {
                return Err(Error::NotEnoughForGas);
            }
        } else if facts.amount > facts.token_balance {
            return Err(Error::NotEnoughFunds { token: facts.token });
        }

        if day.day != day_of(facts.now_unix) {
            return Err(Error::StateInvalid {
                reason: "limits are for another day",
            });
        }

        if facts.usd_value.as_cents() == 0 {
            return Err(Error::ValueBelowCent);
        }

        // A swap is checked against the swap limits the caller passed in, and says so.
        let (over_one, over_day) = match facts.kind {
            Kind::Transfer => (Error::LimitExceededPayment, Error::LimitExceededDaily),
            Kind::Swap => (Error::SwapLimitExceeded, Error::SwapLimitExceededDaily),
        };
        if facts.usd_value > self.limits.per_payment {
            return Err(over_one);
        }

        let used = day.spent.checked_add(day.reserved)?;
        let available = match self.limits.daily.checked_sub(used) {
            Ok(available) => available,
            Err(_) => return Err(over_day),
        };
        if facts.usd_value > available {
            return Err(over_day);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::{Address, U256};

    use super::{Kind, Policy, PolicyFacts, ALLOWED_CONTRACTS};
    use crate::limits::{day_of, DayState};
    use uropay_core::{ChainId, Error, Limits, Token, UsdCents};

    const NOW: u64 = 1_700_000_000;
    const MAX_FEE_PER_GAS: u64 = 1_000_000_000;

    fn usd(cents: u64) -> UsdCents {
        UsdCents::from_cents(cents)
    }

    fn limits() -> Limits {
        Limits {
            per_payment: usd(1_500),
            daily: usd(5_000),
        }
    }

    fn policy() -> Policy {
        Policy::new(limits())
    }

    fn day() -> DayState {
        DayState::empty(day_of(NOW))
    }

    fn facts() -> PolicyFacts {
        PolicyFacts {
            kind: Kind::Transfer,
            chain: ChainId::SEPOLIA,
            token: Token::Usdc,
            token_balance: U256::from(10_000_000u64),
            eth_balance: U256::from(1_000_000_000_000_000_000u64),
            amount: U256::from(5_000_000u64),
            fee_ceiling: U256::from(65_000u64) * U256::from(MAX_FEE_PER_GAS),
            usd_value: usd(500),
            call_targets: vec![ALLOWED_CONTRACTS[0]],
            expires_at_unix: NOW + 300,
            now_unix: NOW,
        }
    }

    #[test]
    fn a_plain_usdc_transfer_within_limits_is_allowed() {
        assert!(policy().evaluate(&facts(), day()).is_ok());
    }

    #[test]
    fn a_swap_calling_the_router_is_allowed() {
        let mut facts = facts();
        facts.kind = Kind::Swap;
        facts.token = Token::Eth;
        facts.token_balance = U256::from(2_000_000_000_000_000_000u64);
        facts.eth_balance = U256::from(2_000_000_000_000_000_000u64);
        facts.amount = U256::from(1_000_000_000_000_000_000u64);
        facts.call_targets = vec![ALLOWED_CONTRACTS[2]];
        facts.usd_value = usd(1_400);
        assert!(policy().evaluate(&facts, day()).is_ok());
    }

    #[test]
    fn any_other_contract_is_refused() {
        let mut facts = facts();
        facts.call_targets = vec![Address::from_slice(&[0x11; 20])];
        assert!(matches!(
            policy().evaluate(&facts, day()),
            Err(Error::ContractNotAllowed)
        ));
    }

    #[test]
    fn an_expired_plan_is_refused() {
        let mut facts = facts();
        facts.expires_at_unix = NOW;
        assert!(matches!(
            policy().evaluate(&facts, day()),
            Err(Error::PlanExpired)
        ));
    }

    #[test]
    fn the_per_payment_limit_is_enforced() {
        let mut facts = facts();
        facts.usd_value = usd(1_501);
        assert!(matches!(
            policy().evaluate(&facts, day()),
            Err(Error::LimitExceededPayment)
        ));
    }

    #[test]
    fn a_swap_is_held_to_the_swap_limits_and_says_so() {
        let swap_policy = Policy::new(Limits::swap_default());
        let mut facts = facts();
        facts.kind = Kind::Swap;
        facts.call_targets = vec![ALLOWED_CONTRACTS[2]];

        // $40: above the payment limit, within the default swap limit.
        facts.usd_value = usd(4_000);
        assert!(swap_policy.evaluate(&facts, day()).is_ok());

        facts.usd_value = usd(5_001);
        assert!(matches!(
            swap_policy.evaluate(&facts, day()),
            Err(Error::SwapLimitExceeded)
        ));

        let mut busy = day();
        busy.spent = usd(18_000);
        facts.usd_value = usd(2_500);
        assert!(matches!(
            swap_policy.evaluate(&facts, busy),
            Err(Error::SwapLimitExceededDaily)
        ));
    }

    #[test]
    fn reserved_money_counts_towards_the_daily_limit() {
        let mut day = day();
        day.reserved = usd(4_000);
        let mut facts = facts();
        facts.usd_value = usd(1_001);

        assert!(matches!(
            policy().evaluate(&facts, day),
            Err(Error::LimitExceededDaily)
        ));

        facts.usd_value = usd(1_000);
        assert!(policy().evaluate(&facts, day).is_ok());
    }

    #[test]
    fn a_lowered_limit_below_spending_still_refuses() {
        let mut day = day();
        day.spent = usd(6_000);
        assert!(matches!(
            policy().evaluate(&facts(), day),
            Err(Error::LimitExceededDaily)
        ));
    }

    #[test]
    fn balances_and_fees_are_checked_again() {
        let mut poor_token = facts();
        poor_token.token_balance = U256::from(4_999_999u64);
        assert!(matches!(
            policy().evaluate(&poor_token, day()),
            Err(Error::NotEnoughFunds { token: Token::Usdc })
        ));

        let mut poor_eth = facts();
        poor_eth.eth_balance = poor_eth.fee_ceiling - U256::from(1u64);
        assert!(matches!(
            policy().evaluate(&poor_eth, day()),
            Err(Error::NotEnoughForGas)
        ));

        // ETH: сумма и комиссия делят один баланс.
        let mut eth_spend = facts();
        eth_spend.token = Token::Eth;
        eth_spend.token_balance = U256::from(1_000_000_000_000_000_000u64);
        eth_spend.amount = U256::from(1_000_000_000_000_000_000u64);
        eth_spend.eth_balance = U256::from(1_000_000_000_000_000_000u64);
        assert!(matches!(
            policy().evaluate(&eth_spend, day()),
            Err(Error::NotEnoughForGas)
        ));
    }

    #[test]
    fn zero_value_and_zero_amount_are_refused() {
        let mut zero_amount = facts();
        zero_amount.amount = U256::ZERO;
        assert!(matches!(
            policy().evaluate(&zero_amount, day()),
            Err(Error::ZeroAmount)
        ));

        let mut zero_value = facts();
        zero_value.usd_value = UsdCents::ZERO;
        assert!(matches!(
            policy().evaluate(&zero_value, day()),
            Err(Error::ValueBelowCent)
        ));
    }

    #[test]
    fn limits_from_another_day_are_refused_not_reused() {
        let yesterday = DayState::empty(day_of(NOW) - 1);
        assert!(matches!(
            policy().evaluate(&facts(), yesterday),
            Err(Error::StateInvalid { .. })
        ));
    }
}
