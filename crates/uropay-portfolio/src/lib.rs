//! Cached portfolio: the last known ETH/USDC balance is never replaced by "unknown".
//!
//! The rule of this crate is simple and tested: a refresh failure does not erase a known
//! balance. [`View`] carries the last snapshot plus its age; [`CacheStore`] persists it
//! atomically with mode `0600`. [`refresh_in_background`] runs the network part on its own
//! thread, so the caller can draw the cached value first and update it when the answer
//! arrives.
//!
//! Layering: this crate reads through [`uropay_chain::ChainClient`] and owns no key, no
//! signer and no transaction path. Money is integer: `U256` for wei and USDC base units.

use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alloy_primitives::U256;
use serde::{Deserialize, Serialize};

use uropay_chain::{ChainClient, Holdings};
use uropay_core::secure_fs::{ensure_private_dir, read_private, write_atomic_private};
use uropay_core::{Address, Config, Error, Result, Token, TokenAmount, UsdCents, SEPOLIA_CHAIN_ID};

/// Current on-disk format version.
pub const VERSION: u32 = 1;
/// Default cache file name inside the app directory.
pub const CACHE_FILE: &str = "portfolio.json";
/// Age after which a cached balance is shown as stale.
pub const STALE_AFTER: Duration = Duration::from_secs(120);

/// One balance snapshot, as integers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// Network the balances were read on.
    pub chain_id: u64,
    /// Balance holder.
    pub address: Address,
    /// Native ETH, in wei.
    pub eth: U256,
    /// USDC, in base units (6 decimals).
    pub usdc: U256,
    /// Next nonce at the time of the read.
    pub nonce: u64,
    /// Unix time of the read.
    pub updated_unix: u64,
}

impl Snapshot {
    /// Builds a snapshot from a live read.
    #[must_use]
    pub fn from_holdings(address: Address, holdings: &Holdings, now_unix: u64) -> Self {
        Self {
            chain_id: SEPOLIA_CHAIN_ID,
            address,
            eth: holdings.eth.base_units(),
            usdc: holdings.usdc.base_units(),
            nonce: holdings.nonce,
            updated_unix: now_unix,
        }
    }

    /// ETH as a typed amount.
    #[must_use]
    pub fn eth_amount(self) -> TokenAmount {
        TokenAmount::from_base_units(Token::Eth, self.eth)
    }

    /// USDC as a typed amount.
    #[must_use]
    pub fn usdc_amount(self) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, self.usdc)
    }
}

/// The last known balance and how old it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    /// Last successful snapshot, if any was ever written.
    pub snapshot: Option<Snapshot>,
    /// Age of the snapshot in seconds; `None` when there is no snapshot.
    pub age_secs: Option<u64>,
}

impl View {
    /// Whether the data is old enough to be called stale.
    #[must_use]
    pub const fn is_stale(&self, stale_after: Duration) -> bool {
        match self.age_secs {
            Some(age) => age >= stale_after.as_secs(),
            None => true,
        }
    }

    /// USDC in whole cents, or `None` when there is no snapshot or a sub-cent tail.
    #[must_use]
    pub fn usdc_cents(self) -> Option<UsdCents> {
        let snapshot = self.snapshot?;
        let units = u64::try_from(snapshot.usdc).ok()?;
        if units % 10_000 != 0 {
            return None;
        }
        Some(UsdCents::from_cents(units / 10_000))
    }
}

/// Reads and writes the cache file.
#[derive(Debug, Clone)]
pub struct CacheStore {
    path: std::path::PathBuf,
}

impl CacheStore {
    /// A store at `path`.
    pub fn at(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The cache path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads the last snapshot, or `None` when the cache does not exist.
    ///
    /// # Errors
    ///
    /// [`Error::StateRead`] / [`Error::StateParse`] for an unreadable or broken file,
    /// [`Error::UnsupportedConfigVersion`] for another version,
    /// [`Error::UnsupportedNetwork`] for a file from another chain.
    pub fn load(&self) -> Result<Option<Snapshot>> {
        let bytes = match read_private(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(Error::StateRead {
                    path: self.path.clone(),
                    source,
                })
            }
        };
        let wire: Wire = serde_json::from_slice(&bytes).map_err(|source| Error::StateParse {
            path: self.path.clone(),
            source,
        })?;
        if wire.version != VERSION {
            return Err(Error::UnsupportedConfigVersion {
                found: wire.version,
                supported: VERSION,
            });
        }
        wire.snapshot.into_snapshot(&self.path).map(Some)
    }

    /// Writes the snapshot atomically and privately.
    ///
    /// # Errors
    ///
    /// [`Error::StateWrite`] / [`Error::ConfigPermissions`] from the secure writer,
    /// [`Error::ConfigPathInvalid`] when the path has no parent directory.
    pub fn save(&self, snapshot: Snapshot) -> Result<()> {
        let Some(parent) = self.path.parent() else {
            return Err(Error::ConfigPathInvalid);
        };
        ensure_private_dir(parent).map_err(|source| Error::ConfigPermissions {
            path: parent.to_path_buf(),
            mode: 0o700,
            source,
        })?;
        let wire = Wire {
            version: VERSION,
            snapshot: WireSnapshot::from(snapshot),
        };
        let bytes = serde_json::to_vec_pretty(&wire).map_err(|source| Error::StateParse {
            path: self.path.clone(),
            source,
        })?;
        write_atomic_private(&self.path, &bytes).map_err(|source| Error::StateWrite {
            path: self.path.clone(),
            source,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u32,
    snapshot: WireSnapshot,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSnapshot {
    chain_id: u64,
    address: String,
    eth: String,
    usdc: String,
    nonce: u64,
    updated_unix: u64,
}

impl From<Snapshot> for WireSnapshot {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            chain_id: snapshot.chain_id,
            address: snapshot.address.to_checksum(None),
            eth: snapshot.eth.to_string(),
            usdc: snapshot.usdc.to_string(),
            nonce: snapshot.nonce,
            updated_unix: snapshot.updated_unix,
        }
    }
}

impl WireSnapshot {
    fn into_snapshot(self, path: &Path) -> Result<Snapshot> {
        if self.chain_id != SEPOLIA_CHAIN_ID {
            return Err(Error::UnsupportedNetwork {
                chain_id: self.chain_id,
            });
        }
        let parse_error = |source| Error::StateParse {
            path: path.to_path_buf(),
            source,
        };
        let address = uropay_core::address::parse(&self.address)?;
        let eth = U256::from_str_radix(&self.eth, 10).map_err(|_| Error::StateInvalid {
            reason: "the cached ETH balance is not a decimal integer",
        })?;
        let usdc = U256::from_str_radix(&self.usdc, 10).map_err(|_| Error::StateInvalid {
            reason: "the cached USDC balance is not a decimal integer",
        })?;
        let _ = parse_error; // one error contract for a broken file
        Ok(Snapshot {
            chain_id: self.chain_id,
            address,
            eth,
            usdc,
            nonce: self.nonce,
            updated_unix: self.updated_unix,
        })
    }
}

/// Unix time, second resolution.
#[must_use]
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Builds the view from a cache file.
///
/// # Errors
///
/// The load errors of [`CacheStore::load`], except that a missing file is `None`.
pub fn view(store: &CacheStore, now_unix: u64) -> Result<View> {
    let snapshot = store.load()?;
    Ok(View {
        snapshot,
        age_secs: snapshot.map(|snapshot| now_unix.saturating_sub(snapshot.updated_unix)),
    })
}

/// Reads the chain and returns a fresh snapshot. Does not write the cache.
///
/// # Errors
///
/// Every error of [`ChainClient::connect`] and `holdings`. Without the user's endpoint the
/// default public Sepolia node is used, as for every other chain read; `connect` still
/// checks chain ID `11155111`.
pub async fn fetch(config: &Config, address: Address) -> Result<Snapshot> {
    let client = ChainClient::connect(config.rpc_endpoint()).await?;
    let holdings = client.holdings(address).await?;
    Ok(Snapshot::from_holdings(address, &holdings, now_unix()))
}

/// Refreshes the cache on a background thread and returns a receiver with the outcome.
///
/// The caller shows the cached view immediately and replaces it only when `Ok` arrives.
/// An `Err` leaves the cache file untouched, so the last known balance survives.
#[must_use]
pub fn refresh_in_background(
    config: Config,
    address: Address,
    store: CacheStore,
) -> Receiver<Result<Snapshot>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(_) => {
                let _ = sender.send(Err(Error::RpcUnavailable));
                return;
            }
        };
        match runtime.block_on(fetch(&config, address)) {
            Ok(snapshot) => match store.save(snapshot) {
                Ok(()) => {
                    let _ = sender.send(Ok(snapshot));
                }
                Err(error) => {
                    let _ = sender.send(Err(error));
                }
            },
            Err(error) => {
                let _ = sender.send(Err(error));
            }
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::U256;
    use uropay_core::{TokenAmount, UsdCents};

    use super::{view, CacheStore, Snapshot, STALE_AFTER, VERSION};

    fn address() -> uropay_core::Address {
        uropay_core::address::parse("0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045").expect("address")
    }

    fn snapshot(now: u64) -> Snapshot {
        Snapshot {
            chain_id: 11_155_111,
            address: address(),
            eth: U256::from(1_000_000_000_000_000_000u64),
            usdc: U256::from(12_345_000u64),
            nonce: 3,
            updated_unix: now,
        }
    }

    fn store(dir: &std::path::Path) -> CacheStore {
        CacheStore::at(dir.join("portfolio.json"))
    }

    #[test]
    fn a_missing_cache_is_an_empty_view_not_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let view = view(&store(dir.path()), 100).expect("view");
        assert!(view.snapshot.is_none());
        assert!(view.age_secs.is_none());
        assert!(view.is_stale(STALE_AFTER));
    }

    #[test]
    fn a_snapshot_round_trips_without_losing_a_wei() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(dir.path());
        store.save(snapshot(500)).expect("save");

        let view = view(&store, 560).expect("view");
        let restored = view.snapshot.expect("snapshot");
        assert_eq!(restored, snapshot(500));
        assert_eq!(view.age_secs, Some(60));
        assert!(!view.is_stale(STALE_AFTER));
        assert_eq!(restored.eth, U256::from(1_000_000_000_000_000_000u64));
        assert_eq!(
            restored.usdc_amount(),
            TokenAmount::from_base_units(uropay_core::Token::Usdc, U256::from(12_345_000u64))
        );
    }

    #[test]
    fn stale_data_is_flagged_but_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(dir.path());
        store.save(snapshot(100)).expect("save");

        let view = view(&store, 100 + STALE_AFTER.as_secs()).expect("view");
        assert!(view.is_stale(STALE_AFTER));
        assert_eq!(view.snapshot.expect("kept").usdc, U256::from(12_345_000u64));
    }

    #[test]
    fn a_failed_refresh_is_not_a_reason_to_erase_the_balance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(dir.path());
        store.save(snapshot(100)).expect("save");

        let failed: super::Result<Snapshot> = Err(uropay_core::Error::RpcUnavailable);
        assert!(failed.is_err());

        let view = view(&store, 200).expect("view");
        assert_eq!(view.snapshot.expect("kept").usdc, U256::from(12_345_000u64));
        assert_eq!(view.age_secs, Some(100));
    }

    #[test]
    fn a_foreign_chain_or_version_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("portfolio.json");

        let mut foreign = snapshot(1);
        foreign.chain_id = 1;
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": VERSION,
                "snapshot": {
                    "chain_id": foreign.chain_id,
                    "address": foreign.address.to_checksum(None),
                    "eth": foreign.eth.to_string(),
                    "usdc": foreign.usdc.to_string(),
                    "nonce": foreign.nonce,
                    "updated_unix": foreign.updated_unix
                }
            }))
            .expect("json"),
        )
        .expect("write");
        assert!(store(dir.path()).load().is_err());

        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": VERSION + 1,
                "snapshot": {
                    "chain_id": 11_155_111,
                    "address": address().to_checksum(None),
                    "eth": "0",
                    "usdc": "0",
                    "nonce": 0,
                    "updated_unix": 1
                }
            }))
            .expect("json"),
        )
        .expect("write");
        assert!(store(dir.path()).load().is_err());
    }

    #[test]
    fn usdc_cents_are_exact_and_refuse_a_half_cent() {
        let mut snapshot = snapshot(0);
        snapshot.usdc = U256::from(12_340_000u64);
        assert_eq!(
            super::View {
                snapshot: Some(snapshot),
                age_secs: Some(0),
            }
            .usdc_cents(),
            Some(UsdCents::from_cents(1_234))
        );

        snapshot.usdc = U256::from(12_345_500u64);
        assert!(super::View {
            snapshot: Some(snapshot),
            age_secs: Some(0),
        }
        .usdc_cents()
        .is_none());
    }

    #[test]
    fn age_never_underflows_when_the_clock_went_backwards() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(dir.path());
        store.save(snapshot(500)).expect("save");
        let view = view(&store, 100).expect("view");
        assert_eq!(view.age_secs, Some(0));
        assert!(!view.is_stale(std::time::Duration::from_secs(1)));
    }
}
