//! UroPay uniswap: quoting, swap planning and simulation for Uniswap v3 on Sepolia.
//!
//! What lives here and what does not:
//!
//! - quoting through QuoterV2 on one direct pool ([`quote_exact_input_single`]), and the
//!   best pool across every supported fee tier ([`best_quote`]);
//! - `amountOutMinimum` from a quote and the slippage cap ([`min_amount_out`]);
//! - calldata for SwapRouter02, including the exact approve and the deadline-bound
//!   multicall ([`plan_swap`], [`swap_calldata`]);
//! - an immutable [`SwapPlan`] with an operation ID and a five-minute expiry;
//! - read-only simulation with an honest "approve required" answer ([`simulate()`]).
//!
//! Nothing here signs, sends, touches the key or reads the model's output. The plan is a
//! value, and stage 4 is the only place that may turn it into a transaction.

pub mod abi;
pub mod plan;
pub mod quote;
pub mod route;
pub mod simulate;

pub use plan::{
    plan_swap, swap_calldata, Call, SwapPlan, SwapSnapshot, MAX_SWAP_LIFETIME_SECS, SWAP_GAS_LIMIT,
};
pub use quote::{
    min_amount_out, pool_address, quote_exact_input_single, wrapped_address, Quote, FEE_TIER,
    SUPPORTED_FEE_TIERS,
};
pub use route::{best_quote, Route};
pub use simulate::{gas_limit, simulate, Simulation};
