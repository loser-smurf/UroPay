//! Application configuration.
//!
//! Rules this module enforces, all of them tested:
//!
//! - **No secrets.** A private key, a Gemini API key and a keyed RPC URL belong in
//!   the macOS Keychain, never in a JSON file on disk. This type cannot hold them.
//! - **Sepolia only.** A file that names another chain is rejected on load, not
//!   "normalised" back to Sepolia: a silent correction hides a real mistake.
//! - **Safe defaults.** Missing file means conservative limits, 1% slippage, no
//!   RPC endpoint and English. Nothing that can move money is enabled by accident.
//! - **Atomic write.** Settings are written to a temporary file which is flushed
//!   and renamed over the target, so a crash leaves either the old file or the new
//!   one, never half of each.
//! - **Private permissions.** The config directory is `0700` and the file is `0600`.
//!   If loading finds a looser file, it tightens it or fails; it never carries on
//!   with a world-readable file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::chain::ChainId;
use crate::error::{Error, Result};
use crate::money::UsdCents;
use crate::op::MAX_SLIPPAGE_BPS;

/// Schema version written to and accepted from disk.
pub const CONFIG_VERSION: u32 = 1;

/// Name of the configuration file inside the app directory.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// Default slippage: 1%, as required for the MVP quote.
pub const DEFAULT_SLIPPAGE_BPS: u16 = 100;

/// Default per-payment limit: $5.00.
pub const DEFAULT_PER_PAYMENT_CENTS: u64 = 500;

/// Default daily limit: $20.00.
pub const DEFAULT_DAILY_CENTS: u64 = 2_000;

/// Interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    /// English (default).
    #[default]
    En,
    /// Russian.
    Ru,
}

/// Spending limits, in whole cents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum for a single operation.
    pub per_payment: UsdCents,
    /// Maximum across all operations within one day.
    pub daily: UsdCents,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_payment: UsdCents::from_cents(DEFAULT_PER_PAYMENT_CENTS),
            daily: UsdCents::from_cents(DEFAULT_DAILY_CENTS),
        }
    }
}

/// Application settings.
///
/// Deliberately free of secrets: if a field would hold a key or a URL with a key in
/// it, it does not belong here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Network. Only Sepolia can be constructed.
    pub chain: ChainId,
    /// Interface language.
    pub locale: Locale,
    /// Slippage tolerance in basis points, `1..=MAX_SLIPPAGE_BPS`.
    pub slippage_bps: u16,
    /// Spending limits.
    pub limits: Limits,
    /// RPC endpoint. `None` until the user configures one.
    pub rpc_url: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            chain: ChainId::SEPOLIA,
            locale: Locale::default(),
            slippage_bps: DEFAULT_SLIPPAGE_BPS,
            limits: Limits::default(),
            rpc_url: None,
        }
    }
}

impl Config {
    /// Loads the configuration from `path`.
    ///
    /// # Errors
    ///
    /// - [`Error::ConfigRead`] if the file cannot be read;
    /// - [`Error::ConfigParse`] if the JSON is malformed or has unknown fields;
    /// - [`Error::UnsupportedConfigVersion`], [`Error::UnsupportedNetwork`] or any
    ///   other validation error if the contents are not acceptable;
    /// - [`Error::ConfigPermissions`] if loose permissions could not be tightened.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = read_private(path)?;
        let wire: WireConfig =
            serde_json::from_slice(&bytes).map_err(|source| Error::ConfigParse {
                path: path.to_path_buf(),
                source,
            })?;
        Self::try_from(wire)
    }

    /// Loads the configuration, or returns safe defaults when the file is absent.
    ///
    /// A missing file is the normal first-run state and does not create anything:
    /// the file appears on the first [`Config::save`].
    ///
    /// # Errors
    ///
    /// Same as [`Config::load`], except that a missing file is not an error.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        match Self::load(path) {
            Err(Error::ConfigRead { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(Self::default())
            }
            other => other,
        }
    }

    /// Validates the configuration.
    ///
    /// # Errors
    ///
    /// - [`Error::SlippageZero`] for `0` bps, which would revert on any price move;
    /// - [`Error::SlippageTooHigh`] above [`MAX_SLIPPAGE_BPS`];
    /// - [`Error::ZeroAmount`] for a zero per-payment limit;
    /// - [`Error::LimitsInverted`] when the daily limit is below the per-payment one;
    /// - [`Error::InvalidRpcUrl`] for a non-HTTPS or credential-bearing endpoint.
    pub fn validate(&self) -> Result<()> {
        if self.slippage_bps == 0 {
            return Err(Error::SlippageZero);
        }
        if self.slippage_bps > MAX_SLIPPAGE_BPS {
            return Err(Error::SlippageTooHigh {
                bps: self.slippage_bps,
                max_bps: MAX_SLIPPAGE_BPS,
            });
        }
        if self.limits.per_payment == UsdCents::ZERO {
            return Err(Error::ZeroAmount);
        }
        if self.limits.daily < self.limits.per_payment {
            return Err(Error::LimitsInverted {
                per_payment_cents: self.limits.per_payment.as_cents(),
                daily_cents: self.limits.daily.as_cents(),
            });
        }
        if let Some(url) = self.rpc_url.as_deref() {
            validate_rpc_url(url)?;
        }
        Ok(())
    }

    /// Writes the configuration to `path` atomically and with private permissions.
    ///
    /// # Errors
    ///
    /// Returns the validation error if `self` is not acceptable, otherwise
    /// [`Error::ConfigWrite`], [`Error::ConfigPermissions`] or
    /// [`Error::ConfigPathInvalid`] if the filesystem refuses.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;

        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or(Error::ConfigPathInvalid)?;

        ensure_private_dir(parent)?;

        let mut bytes = serde_json::to_vec_pretty(&WireConfig::from(self)).map_err(|source| {
            Error::ConfigEncode {
                path: path.to_path_buf(),
                source,
            }
        })?;
        bytes.push(b'\n');

        write_atomic_private(path, &bytes)
    }
}

/// Path of the configuration file for the current user.
///
/// `~/Library/Application Support/UroPay/config.json` on macOS, which is where a
/// background menu-bar app is expected to keep its settings.
///
/// # Errors
///
/// Returns [`Error::ConfigHomeUnknown`] when `HOME` is not set.
pub fn default_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or(Error::ConfigHomeUnknown)?;
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join(crate::NAME)
        .join(CONFIG_FILE_NAME))
}

/// Accepts `https://…` or a plain-HTTP loopback endpoint, and nothing in between.
///
/// Credentials in the URL (`https://user:key@host`) are rejected: a keyed endpoint
/// is a secret and belongs in the Keychain.
fn validate_rpc_url(url: &str) -> Result<()> {
    if url.trim() != url || url.contains(char::is_whitespace) {
        return Err(Error::InvalidRpcUrl);
    }

    let rest = match url.strip_prefix("https://") {
        Some(rest) => rest,
        None => {
            let rest = url.strip_prefix("http://").ok_or(Error::InvalidRpcUrl)?;
            let loopback = rest.starts_with("127.0.0.1")
                || rest.starts_with("localhost")
                || rest.starts_with("[::1]");
            if !loopback {
                return Err(Error::InvalidRpcUrl);
            }
            rest
        }
    };

    if rest.is_empty() || rest.contains('@') {
        return Err(Error::InvalidRpcUrl);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Wire format
//
// The on-disk shape is a separate set of types from the domain ones so that the
// file format is explicit, versioned and validates before anything is trusted.
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WireConfig {
    version: u32,
    chain_id: u64,
    locale: Locale,
    slippage_bps: u16,
    limits: WireLimits,
    rpc_url: Option<String>,
}

impl Default for WireConfig {
    fn default() -> Self {
        Self::from(&Config::default())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WireLimits {
    per_payment_cents: u64,
    daily_cents: u64,
}

impl Default for WireLimits {
    fn default() -> Self {
        Self::from(&Limits::default())
    }
}

impl From<&Config> for WireConfig {
    fn from(config: &Config) -> Self {
        Self {
            version: CONFIG_VERSION,
            chain_id: config.chain.get(),
            locale: config.locale,
            slippage_bps: config.slippage_bps,
            limits: WireLimits::from(&config.limits),
            rpc_url: config.rpc_url.clone(),
        }
    }
}

impl From<&Limits> for WireLimits {
    fn from(limits: &Limits) -> Self {
        Self {
            per_payment_cents: limits.per_payment.as_cents(),
            daily_cents: limits.daily.as_cents(),
        }
    }
}

impl TryFrom<WireConfig> for Config {
    type Error = Error;

    fn try_from(wire: WireConfig) -> Result<Self> {
        if wire.version != CONFIG_VERSION {
            return Err(Error::UnsupportedConfigVersion {
                found: wire.version,
                supported: CONFIG_VERSION,
            });
        }

        let config = Self {
            chain: ChainId::ensure(wire.chain_id)?,
            locale: wire.locale,
            slippage_bps: wire.slippage_bps,
            limits: Limits {
                per_payment: UsdCents::from_cents(wire.limits.per_payment_cents),
                daily: UsdCents::from_cents(wire.limits.daily_cents),
            },
            rpc_url: wire.rpc_url,
        };

        config.validate()?;
        Ok(config)
    }
}

// ---------------------------------------------------------------------------
// Filesystem
//
// UroPay targets macOS. On other platforms the private-permission guarantees cannot
// be met, so the functions fail closed instead of writing a world-readable file.
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::create_dir_all(dir).map_err(|source| Error::ConfigWrite {
        path: dir.to_path_buf(),
        source,
    })?;

    let wanted: u32 = 0o700;
    let metadata = std::fs::metadata(dir).map_err(|source| Error::ConfigWrite {
        path: dir.to_path_buf(),
        source,
    })?;

    if metadata.permissions().mode() & 0o777 != wanted {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(wanted)).map_err(
            |source| Error::ConfigPermissions {
                path: dir.to_path_buf(),
                mode: wanted,
                source,
            },
        )?;
    }

    Ok(())
}

#[cfg(not(unix))]
fn ensure_private_dir(_dir: &Path) -> Result<()> {
    Err(Error::UnsupportedPlatform)
}

/// Reads the file and makes sure it is not readable by other users.
///
/// Fails closed: if the mode cannot be tightened, loading stops rather than
/// continuing with a file anybody on the machine can read.
#[cfg(unix)]
fn read_private(path: &Path) -> Result<Vec<u8>> {
    use std::os::unix::fs::PermissionsExt as _;

    let bytes = std::fs::read(path).map_err(|source| Error::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    let metadata = std::fs::metadata(path).map_err(|source| Error::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    let wanted: u32 = 0o600;
    if metadata.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(wanted)).map_err(
            |source| Error::ConfigPermissions {
                path: path.to_path_buf(),
                mode: wanted,
                source,
            },
        )?;
    }
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_private(path: &Path) -> Result<Vec<u8>> {
    let _ = path;
    Err(Error::UnsupportedPlatform)
}

/// Path of the temporary file placed next to `path`.
fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(
        || CONFIG_FILE_NAME.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

/// Writes bytes to `path` via a temporary file, so readers never see a partial file.
#[cfg(unix)]
fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let tmp = temp_path(path);

    // A leftover temp file can only come from a crashed run; the app is single-instance.
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => return Err(Error::ConfigWrite { path: tmp, source }),
    }

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|source| Error::ConfigWrite {
            path: tmp.clone(),
            source,
        })?;

    file.write_all(bytes).map_err(|source| Error::ConfigWrite {
        path: tmp.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| Error::ConfigWrite {
        path: tmp.clone(),
        source,
    })?;
    drop(file);

    std::fs::rename(&tmp, path).map_err(|source| Error::ConfigWrite {
        path: path.to_path_buf(),
        source,
    })?;

    // Best effort: makes the rename itself durable, not only the file contents.
    if let Ok(dir) = std::fs::File::open(path.parent().unwrap_or(path)) {
        let _ = dir.sync_all();
    }

    Ok(())
}

#[cfg(not(unix))]
fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let _ = (path, bytes);
    Err(Error::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{default_path, Config, Limits, Locale};
    use crate::error::Error;
    use crate::money::UsdCents;
    use crate::op::MAX_SLIPPAGE_BPS;
    use crate::SEPOLIA_CHAIN_ID;

    fn temp_config(dir: &TempDir) -> std::path::PathBuf {
        dir.path().join("uropay").join("config.json")
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn defaults_are_safe() {
        let config = Config::default();
        assert_eq!(config.chain.get(), SEPOLIA_CHAIN_ID);
        assert_eq!(config.locale, Locale::En);
        assert_eq!(config.slippage_bps, 100);
        assert_eq!(config.limits.per_payment, UsdCents::from_cents(500));
        assert_eq!(config.limits.daily, UsdCents::from_cents(2_000));
        assert!(
            config.rpc_url.is_none(),
            "no endpoint is configured by default"
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        let config = Config {
            locale: Locale::Ru,
            slippage_bps: 250,
            limits: Limits {
                per_payment: UsdCents::from_cents(500),
                daily: UsdCents::from_cents(50_000),
            },
            rpc_url: Some("https://rpc.example.org/sepolia".to_owned()),
            ..Config::default()
        };

        config.save(&path).expect("save");
        assert_eq!(Config::load(&path).expect("load"), config);
    }

    #[test]
    fn written_file_and_directory_are_private() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        Config::default().save(&path).expect("save");

        assert_eq!(mode_of(&path), 0o600, "config file must be owner-only");
        let parent = path.parent().expect("parent");
        assert_eq!(
            mode_of(parent),
            0o700,
            "config directory must be owner-only"
        );
    }

    #[test]
    fn loading_tightens_loose_permissions() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        Config::default().save(&path).expect("save");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

        Config::load(&path).expect("load");

        assert_eq!(mode_of(&path), 0o600, "loose mode is tightened on load");
    }

    #[test]
    fn no_temporary_file_is_left_behind() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        Config::default().save(&path).expect("save");
        Config::default().save(&path).expect("save again");

        let leftovers: Vec<_> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();

        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn overwriting_keeps_permissions_private() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        let mut config = Config::default();
        config.save(&path).expect("save");

        config.slippage_bps = 50;
        config.save(&path).expect("overwrite");

        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(Config::load(&path).expect("load").slippage_bps, 50);
    }

    #[test]
    fn missing_file_yields_defaults_without_creating_anything() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        let config = Config::load_or_default(&path).expect("defaults");

        assert_eq!(config, Config::default());
        assert!(!path.exists(), "load must not create the file");
    }

    #[test]
    fn another_chain_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        Config::default().save(&path).expect("save");
        let json = std::fs::read_to_string(&path)
            .expect("read")
            .replace("11155111", "1");
        std::fs::write(&path, json).expect("write");

        assert!(matches!(
            Config::load(&path),
            Err(Error::UnsupportedNetwork { chain_id: 1 })
        ));
    }

    #[test]
    fn unknown_fields_are_refused() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &path,
            r#"{ "version": 1, "chain_id": 11155111, "private_key": "0xdead" }"#,
        )
        .expect("write");

        assert!(matches!(
            Config::load(&path),
            Err(Error::ConfigParse { .. })
        ));
    }

    #[test]
    fn a_newer_schema_version_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, r#"{ "version": 99, "chain_id": 11155111 }"#).expect("write");

        assert!(matches!(
            Config::load(&path),
            Err(Error::UnsupportedConfigVersion {
                found: 99,
                supported: 1
            })
        ));
    }

    #[test]
    fn invalid_json_is_refused() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, "not json at all").expect("write");

        assert!(matches!(
            Config::load(&path),
            Err(Error::ConfigParse { .. })
        ));
    }

    #[test]
    fn slippage_is_bounded_on_both_sides() {
        let mut config = Config {
            slippage_bps: 0,
            ..Config::default()
        };

        assert!(matches!(config.validate(), Err(Error::SlippageZero)));

        config.slippage_bps = MAX_SLIPPAGE_BPS;
        assert!(config.validate().is_ok());

        config.slippage_bps = MAX_SLIPPAGE_BPS + 1;
        assert!(matches!(
            config.validate(),
            Err(Error::SlippageTooHigh { .. })
        ));
    }

    #[test]
    fn limits_must_be_positive_and_ordered() {
        let zero_per_payment = Config {
            limits: Limits {
                per_payment: UsdCents::ZERO,
                daily: UsdCents::from_cents(100),
            },
            ..Config::default()
        };
        assert!(matches!(
            zero_per_payment.validate(),
            Err(Error::ZeroAmount)
        ));

        let inverted = Config {
            limits: Limits {
                per_payment: UsdCents::from_cents(2_000),
                daily: UsdCents::from_cents(500),
            },
            ..Config::default()
        };
        assert!(matches!(
            inverted.validate(),
            Err(Error::LimitsInverted { .. })
        ));
    }

    #[test]
    fn rpc_url_must_be_https_or_loopback() {
        let with = |url: &str| Config {
            rpc_url: Some(url.to_owned()),
            ..Config::default()
        };

        assert!(with("https://rpc.example.org/sepolia").validate().is_ok());
        assert!(with("http://127.0.0.1:8545").validate().is_ok());

        for bad in [
            "http://rpc.example.org",
            "https://user:secret@rpc.example.org",
            "https://",
            "rpc.example.org",
            "https://rpc.example.org/ path",
        ] {
            assert!(
                matches!(with(bad).validate(), Err(Error::InvalidRpcUrl)),
                "expected rejection of {bad:?}"
            );
        }

        assert!(Config::default().validate().is_ok());
    }

    #[test]
    fn saving_an_invalid_config_is_refused_before_touching_the_disk() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);

        let config = Config {
            slippage_bps: 0,
            ..Config::default()
        };

        assert!(matches!(config.save(&path), Err(Error::SlippageZero)));
        assert!(!path.exists());
    }

    #[test]
    fn default_path_is_under_application_support() {
        let path = default_path().expect("HOME is set in the test environment");
        assert!(
            path.ends_with("UroPay/config.json"),
            "got {}",
            path.display()
        );
    }
}
