//! UroPay chain.
//!
//! Read-only Sepolia access: addresses, chain ID check, balances, nonce, EIP-1559 fees.
//! Nothing in this crate signs, sends or stores a key — signing is `uropay-signer` plus
//! stage 4.6.
//!
//! Правила (см. `AGENTS.md`, раздел 3):
//! - только Sepolia: [`ChainClient::connect`] падает на любой другой chain ID;
//! - текст ошибок узла скрабится, URL эндпоинта не печатается никогда;
//! - сетевые тесты помечены `#[ignore]` и запускаются только явно.

pub mod client;
pub mod contracts;
pub mod erc20;

pub use client::{ChainClient, Fees, Holdings, Receipt};
pub use erc20::{metadata, Metadata};
pub mod ens;
