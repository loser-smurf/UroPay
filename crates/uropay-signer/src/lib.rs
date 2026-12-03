//! UroPay signer.
//!
//! The only crate allowed to see a private key. Everything that could move funds lives here
//! and is reachable only through this interface, so the rest of the program — including the
//! model and the voice listener — has no way to obtain a key.
//!
//! Layering (см. `AGENTS.md`, раздел 5):
//! - `intent`, `voice` и `uniswap` не импортируют этот крейт;
//! - хранилище за трейтом [`KeychainStore`]: ядро не зависит от `security-framework`;
//! - unit-тесты идут на [`InMemoryStore`] — без Keychain и без системных промптов;
//! - секреты не печатаются, не клонируются и стираются при дропе.

pub mod key;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod mnemonic;
pub mod state;
pub mod store;
pub mod tx;
pub mod wallet;

pub use key::{WalletKey, PRIVATE_KEY_HEX_LEN, PRIVATE_KEY_LEN};
pub use mnemonic::{derive as derive_mnemonic, ETH_DERIVATION_PATH};
pub use state::{StateFile, WalletState, WALLET_STATE_FILE, WALLET_STATE_VERSION};
pub use store::{InMemoryStore, Item, KeychainStore, Method};
pub use tx::{SignedTx, UnsignedTx, EIP1559_TYPE};
pub use wallet::{DeleteConfirmation, ReplaceConfirmation};
