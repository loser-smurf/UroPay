//! `uropay tokens`: user-added tokens, stored only after a Sepolia contract check (9.4).
//!
//! Adding is deliberately hard:
//!
//! 1. the address must parse as a non-zero address and must not be a built-in;
//! 2. `eth_getCode` must return code, so an EOA or a typo is refused;
//! 3. `symbol()`, `name()` and `decimals()` are read from the contract, and absurd values
//!    are refused (empty symbol, non-printable name, decimals above 24);
//! 4. a symbol that collides with ETH/USDC or an existing token is refused: two tokens with
//!    one ticker would make every later confirmation ambiguous;
//! 5. what cannot be checked — transfer fees, limits, upgrades — is stated plainly and the
//!    token is labelled `unverified`, never "safe".
//!
//! Custom tokens are display-only: the swap planner still accepts only ETH and USDC, so a
//! custom token can never silently become a swap leg.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use uropay_chain::erc20;
use uropay_chain::ChainClient;
use uropay_core::custom::{collides_with_builtin, CustomToken, MAX_CUSTOM_TOKENS};
use uropay_core::secure_fs::{ensure_private_dir, read_private, write_atomic_private};
use uropay_core::{config, Address, Config, Error, Locale, Result, Token};

use crate::cli::TokensArgs;
use crate::rpc_url;

/// On-disk format version.
pub const VERSION: u32 = 1;
/// Default file name inside the app directory.
pub const TOKENS_FILE: &str = "tokens.json";
/// Upper bound on the file, so a damaged one cannot be read forever.
const MAX_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u32,
    tokens: Vec<CustomToken>,
}

/// The stored token list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tokens {
    tokens: Vec<CustomToken>,
}

impl Tokens {
    /// Loads the file; a missing file is an empty list.
    ///
    /// # Errors
    ///
    /// [`Error::ContactsRead`] / [`Error::ContactsParse`] for I/O problems (the token file
    /// uses the same private-file contract), [`Error::UnsupportedConfigVersion`] for a
    /// foreign version, and [`Error::ContactsInvalid`] for a malformed entry.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match read_private(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(source) => {
                return Err(Error::ContactsRead {
                    path: path.to_path_buf(),
                    source,
                })
            }
        };
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Error::ContactsInvalid {
                reason: "the token file is too large",
            });
        }
        let wire: Wire = serde_json::from_slice(&bytes).map_err(|source| Error::ContactsParse {
            path: path.to_path_buf(),
            source,
        })?;
        if wire.version != VERSION {
            return Err(Error::UnsupportedConfigVersion {
                found: wire.version,
                supported: VERSION,
            });
        }
        if wire.tokens.len() > MAX_CUSTOM_TOKENS {
            return Err(Error::ContactsInvalid {
                reason: "too many custom tokens",
            });
        }
        for token in &wire.tokens {
            // Re-validate the shape; metadata itself was checked when added.
            CustomToken::new(
                &token.address,
                &token.symbol,
                &token.name,
                token.decimals,
                token.added_unix,
            )?;
        }
        Ok(Self {
            tokens: wire.tokens,
        })
    }

    /// Writes the list atomically with mode `0600`.
    ///
    /// # Errors
    ///
    /// [`Error::ContactsWrite`] / [`Error::ConfigPermissions`] from the secure writer.
    pub fn save(&self, path: &Path) -> Result<()> {
        let Some(parent) = path.parent() else {
            return Err(Error::ConfigPathInvalid);
        };
        ensure_private_dir(parent).map_err(|source| Error::ConfigPermissions {
            path: parent.to_path_buf(),
            mode: 0o700,
            source,
        })?;
        let wire = Wire {
            version: VERSION,
            tokens: self.tokens.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&wire).map_err(|source| Error::ContactsParse {
            path: path.to_path_buf(),
            source,
        })?;
        write_atomic_private(path, &bytes).map_err(|source| Error::ContactsWrite {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Stored entries.
    #[must_use]
    pub fn tokens(&self) -> &[CustomToken] {
        &self.tokens
    }

    fn remove(&mut self, address: Address) -> Result<CustomToken> {
        let index = self
            .tokens
            .iter()
            .position(|token| {
                uropay_core::address::parse(&token.address)
                    .map(|parsed| parsed == address)
                    .unwrap_or(false)
            })
            .ok_or(Error::ContactNotFound)?;
        Ok(self.tokens.remove(index))
    }

    fn push(&mut self, token: CustomToken) -> Result<()> {
        if self
            .tokens
            .iter()
            .any(|existing| existing.symbol.eq_ignore_ascii_case(&token.symbol))
        {
            return Err(Error::UnknownToken);
        }
        if self.tokens.len() >= MAX_CUSTOM_TOKENS {
            return Err(Error::ContactsInvalid {
                reason: "too many custom tokens",
            });
        }
        self.tokens.push(token);
        Ok(())
    }
}

fn say(config: &Config, en: &str, ru: &str) {
    if config.locale == Locale::Ru {
        println!("{ru}");
    } else {
        println!("{en}");
    }
}

fn file_for(args: &TokensArgs) -> Result<PathBuf> {
    match &args.file {
        Some(path) => Ok(PathBuf::from(path)),
        None => Ok(config::default_data_dir()?.join(TOKENS_FILE)),
    }
}

/// Runs `uropay tokens`.
///
/// # Errors
///
/// [`Error::ConfirmationRequired`] when no action was asked for, [`Error::RpcNotConfigured`]
/// when adding without an endpoint, and the verification errors above.
pub async fn run(config: &Config, args: &TokensArgs) -> Result<()> {
    let available = uropay_portfolio_free_count(args);
    if available != 1 {
        return Err(Error::ConfirmationRequired);
    }
    let path = file_for(args)?;

    if args.list {
        for token in Token::ALL {
            println!(
                "{}\t{}\tbuilt-in\tbuilt-in",
                token.symbol(),
                if token.is_native() { "-" } else { "contract" }
            );
        }
        for token in Tokens::load(&path)?.tokens() {
            println!(
                "{}\t{}\t{}\t{}",
                token.symbol,
                token.name,
                token.address,
                token.risk.label()
            );
        }
        return Ok(());
    }

    if let Some(address) = &args.add {
        let address: Address = uropay_core::address::parse(address)?;
        let client = ChainClient::connect(rpc_url(config)?).await?;
        erc20::require_contract(&client, address).await?;
        let metadata = erc20::metadata(&client, address).await?;

        if collides_with_builtin(&metadata.symbol) {
            return Err(Error::UnknownToken);
        }

        let token = CustomToken::new(
            &address.to_checksum(None),
            &metadata.symbol,
            &metadata.name,
            metadata.decimals,
            crate::flow::now_unix(),
        )?;

        let mut tokens = Tokens::load(&path)?;
        tokens.push(token.clone())?;
        tokens.save(&path)?;

        say(
            config,
            &format!("Token added: {} ({})", token.symbol, token.name),
            &format!("Токен добавлен: {} ({})", token.symbol, token.name),
        );
        say(
            config,
            "Risk: unverified. Transfer fees, limits and upgradeability cannot be checked from one read; custom tokens are not tradable in UroPay.",
            "Риск: не проверен. Комиссии, лимиты и обновляемость контракта одним чтением не проверить; обмен пользовательских токенов в UroPay недоступен.",
        );
        return Ok(());
    }

    if let Some(address) = &args.remove {
        let address: Address = uropay_core::address::parse(address)?;
        let mut tokens = Tokens::load(&path)?;
        let removed = tokens.remove(address)?;
        tokens.save(&path)?;
        say(
            config,
            &format!("Token removed: {}", removed.symbol),
            &format!("Токен удалён: {}", removed.symbol),
        );
    }

    Ok(())
}

fn uropay_portfolio_free_count(args: &TokensArgs) -> usize {
    [args.add.is_some(), args.remove.is_some(), args.list]
        .into_iter()
        .filter(|chosen| *chosen)
        .count()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{Tokens, VERSION};
    use uropay_core::custom::CustomToken;

    fn address() -> String {
        "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf".to_owned()
    }

    #[test]
    fn a_list_round_trips_and_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tokens.json");

        let mut tokens = Tokens::default();
        tokens
            .push(CustomToken::new(&address(), "TEST", "Test Token", 18, 5).expect("token"))
            .expect("push");
        tokens.save(&path).expect("save");

        let loaded = Tokens::load(&path).expect("load");
        assert_eq!(loaded.tokens().len(), 1);
        assert_eq!(loaded.tokens()[0].symbol, "TEST");
        assert_eq!(loaded.tokens()[0].risk.label(), "unverified");
    }

    #[test]
    fn a_duplicate_symbol_or_address_is_refused() {
        let mut tokens = Tokens::default();
        tokens
            .push(CustomToken::new(&address(), "TEST", "Test", 18, 0).expect("token"))
            .expect("push");
        assert!(tokens
            .push(
                CustomToken::new(
                    "0x2B5AD5c4795c026514f8317c7a215E218DcCD6cF",
                    "test",
                    "Other",
                    6,
                    0
                )
                .expect("token")
            )
            .is_err());
    }

    #[test]
    fn a_foreign_version_or_broken_entry_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tokens.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({"version": VERSION + 1, "tokens": []}))
                .expect("json"),
        )
        .expect("write");
        assert!(Tokens::load(&path).is_err());

        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": VERSION,
                "tokens": [{
                    "address": "0x1234",
                    "symbol": "X",
                    "name": "X",
                    "decimals": 18,
                    "risk": "unverified",
                    "added_unix": 0
                }]
            }))
            .expect("json"),
        )
        .expect("write");
        assert!(Tokens::load(&path).is_err());
    }

    #[test]
    fn removal_is_exact_and_unknown_is_refused() {
        let mut tokens = Tokens::default();
        tokens
            .push(CustomToken::new(&address(), "TEST", "Test", 18, 0).expect("token"))
            .expect("push");
        let parsed = uropay_core::address::parse(&address()).expect("address");
        assert_eq!(tokens.remove(parsed).expect("remove").symbol, "TEST");
        assert!(tokens.remove(parsed).is_err());
    }
}
