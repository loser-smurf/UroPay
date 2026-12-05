//! Simulating a swap plan before anyone signs it.
//!
//! Two questions, deliberately answered separately:
//!
//! 1. **Is the approve done?** For an ERC-20 input the router cannot pull funds without an
//!    allowance. If it is missing, the answer is [`Simulation::ApproveRequired`] and **no
//!    swap simulation is attempted**: reporting "simulated" while a precondition is unmet
//!    would be a partial check passed off as a whole one (roadmap 3.9).
//! 2. **Would the swap itself succeed?** Only then: `eth_call` with the real sender, value
//!    and calldata, followed by `eth_estimateGas`. A revert propagates as
//!    [`uropay_core::Error::RpcRejected`] with scrubbed text.
//!
//! Simulation is read-only and spends nothing. It does not replace the re-check before
//! signing (stage 4.5): a node that simulated fine can still disagree a minute later.

use alloy_primitives::U256;

use uropay_chain::ChainClient;
use uropay_core::{Error, Result, SwapAction, TokenAmount};

use crate::abi;
use crate::plan::{SwapPlan, SWAP_GAS_LIMIT};
use crate::quote::Quote;

/// What simulation could establish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Simulation {
    /// The whole plan was simulated: the node accepted it and gave a gas estimate.
    Ready {
        /// Gas the node estimates for the router call.
        gas_estimate: u64,
    },
    /// The approve has not happened yet; the swap itself was **not** simulated.
    ApproveRequired {
        /// Allowance the plan can currently spend.
        allowance: TokenAmount,
        /// Allowance the plan needs.
        required: TokenAmount,
    },
}

/// Simulates `plan`, refusing to call the swap a success if the approve is missing.
///
/// # Errors
///
/// [`Error::RpcRejected`] / [`Error::RpcMalformed`] when the swap would revert or the node
/// answers nonsense, plus transport errors. Nothing is signed or sent.
pub async fn simulate(client: &ChainClient, plan: &SwapPlan) -> Result<Simulation> {
    if let Some(approve) = plan.approve() {
        let calldata = abi::allowance(plan.sender(), plan.router());
        let raw = client
            .eth_call(None, approve.to(), U256::ZERO, &calldata)
            .await?;
        let allowance = TokenAmount::from_base_units(plan.token_in(), abi::decode_u256(&raw)?);

        if allowance.base_units() < plan.amount_in().base_units() {
            return Ok(Simulation::ApproveRequired {
                allowance,
                required: plan.amount_in(),
            });
        }
    }

    let call = plan.call();
    client
        .eth_call(Some(plan.sender()), call.to(), call.value(), call.data())
        .await?;
    let gas_estimate = client
        .eth_estimate_gas(plan.sender(), call.to(), call.value(), call.data())
        .await?;

    Ok(Simulation::Ready { gas_estimate })
}

/// Most gas a swap may be given, whatever the estimate.
pub const SWAP_GAS_CEILING: u64 = 600_000;

/// An estimate plus a quarter, at most [`SWAP_GAS_CEILING`].
#[must_use]
pub const fn with_margin(estimate: u64) -> u64 {
    let padded = estimate.saturating_add(estimate / 4);
    if padded > SWAP_GAS_CEILING {
        SWAP_GAS_CEILING
    } else {
        padded
    }
}

/// Gas ceiling for the swap, or [`SWAP_GAS_LIMIT`] when it cannot be estimated yet.
///
/// An ERC-20 input without allowance makes the node reject `eth_estimateGas`, because the
/// call would revert. That is not a successful simulation: it only means the ceiling has to
/// be conservative until the approve lands. [`simulate`] reports the precondition honestly.
///
/// # Errors
///
/// RPC errors other than a revert of an ERC-20 swap, which is the expected not-approved case.
pub async fn gas_limit(
    client: &ChainClient,
    sender: alloy_primitives::Address,
    recipient: alloy_primitives::Address,
    action: &SwapAction,
    quote: &Quote,
) -> Result<u64> {
    let (_, call) = crate::plan::build_calls(
        action,
        recipient,
        action.min_amount_out.base_units(),
        quote.fee_tier(),
    );

    match client
        .eth_estimate_gas(sender, call.to(), call.value(), call.data())
        .await
    {
        // The estimate is for the state right now; the swap lands a block or two later and
        // may cross another tick. A quarter on top, never above the hard ceiling.
        Ok(gas) => Ok(with_margin(gas)),
        Err(Error::RpcRejected { .. }) if !action.token_in.is_native() => Ok(SWAP_GAS_LIMIT),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{with_margin, SWAP_GAS_CEILING};

    #[test]
    fn the_swap_gas_has_a_margin_and_a_ceiling() {
        // Sepolia USDC → ETH through the 0.01 % pool: 293 452 estimated.
        assert_eq!(with_margin(293_452), 366_815);
        assert_eq!(with_margin(u64::MAX), SWAP_GAS_CEILING);
    }
}
