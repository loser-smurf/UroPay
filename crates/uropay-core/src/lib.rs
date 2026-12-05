//! UroPay core.
//!
//! Shared types, errors and invariants for the local voice DeFi agent.
//!
//! Layering rules (see `AGENTS.md`):
//! - this crate knows nothing about Gemini, the microphone or the macOS UI;
//! - secrets never enter it: private keys live in the `signer` module only;
//! - money is always an integer (USD in cents, tokens in base units).

pub mod address;
pub mod chain;
pub mod config;
pub mod custom;
pub mod error;
pub mod money;
pub mod op;
pub mod plan;
pub mod redact;
pub mod secure_fs;
pub mod token;

pub use address::{Address, Recipient};
pub use chain::ChainId;
pub use config::{Config, Limits, Locale, SpeechLanguage};
pub use custom::{CustomToken, Risk};
pub use error::{Error, ErrorKind, Result};
pub use money::{TokenAmount, UsdCents};
pub use op::{Action, OperationId, SwapAction, TransferAction, MAX_SLIPPAGE_BPS};
pub use plan::{
    gas_limit, plan_transfer, ChainSnapshot, TransferPlan, ERC20_TRANSFER_GAS, ETH_TRANSFER_GAS,
    TRANSFER_SELECTOR,
};
pub use redact::ExternalText;
pub use token::Token;

/// Ethereum Sepolia chain ID.
///
/// UroPay talks to this network and no other. Mainnet and every other chain are
/// rejected before any balance is read and again before any transaction is signed.
pub const SEPOLIA_CHAIN_ID: u64 = 11_155_111;

/// Public name of the project, used in logs and user-facing text.
pub const NAME: &str = "UroPay";

#[cfg(test)]
mod tests {
    use super::{ChainId, SEPOLIA_CHAIN_ID};

    #[test]
    fn sepolia_chain_id_is_pinned() {
        assert_eq!(SEPOLIA_CHAIN_ID, 0xaa36a7);
    }

    #[test]
    fn the_only_constructible_chain_is_sepolia() {
        assert_eq!(ChainId::SEPOLIA.get(), SEPOLIA_CHAIN_ID);
    }
}
