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

/// Default per-payment limit: $15.00.
///
/// Chosen together with the demo scenario, not against it: the demo transfers
/// $10 USDC, and a $5 cap would reject UroPay's own scenario on a clean config.
/// Fifteen dollars is still conservative for a test wallet on Sepolia.
pub const DEFAULT_PER_PAYMENT_CENTS: u64 = 1_500;

/// Default daily limit: $50.00.
pub const DEFAULT_DAILY_CENTS: u64 = 5_000;

/// Default limit for one swap, in cents ($50). Swaps have their own limits: a swap keeps
/// the value in the wallet, a payment sends it away.
pub const DEFAULT_SWAP_PER_CENTS: u64 = 5_000;

/// Default daily limit for swaps, in cents ($200).
pub const DEFAULT_SWAP_DAILY_CENTS: u64 = 20_000;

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

/// The language spoken commands are recognized in, on this Mac (ADR 0029).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechLanguage {
    /// Both models; the one that heard a wallet command wins (default).
    #[default]
    Auto,
    /// Only the Russian model.
    Ru,
    /// Only the English model.
    En,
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

impl Limits {
    /// The default swap limits: [`DEFAULT_SWAP_PER_CENTS`] per swap,
    /// [`DEFAULT_SWAP_DAILY_CENTS`] per day.
    #[must_use]
    pub const fn swap_default() -> Self {
        Self {
            per_payment: UsdCents::from_cents(DEFAULT_SWAP_PER_CENTS),
            daily: UsdCents::from_cents(DEFAULT_SWAP_DAILY_CENTS),
        }
    }

    fn validate(self) -> Result<()> {
        if self.per_payment == UsdCents::ZERO {
            return Err(Error::ZeroAmount);
        }
        if self.daily < self.per_payment {
            return Err(Error::LimitsInverted {
                per_payment_cents: self.per_payment.as_cents(),
                daily_cents: self.daily.as_cents(),
            });
        }
        Ok(())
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
    /// Spending limits for payments (transfers).
    pub limits: Limits,
    /// Separate limits for swaps: `per_payment` is the limit for one swap. Swaps keep their
    /// own daily count (`swap_limits.json`), apart from payments.
    pub swap_limits: Limits,
    /// The user's RPC endpoint. `None` means [`DEFAULT_RPC_URL`].
    pub rpc_url: Option<String>,
    /// Preferred microphone name (case-insensitive substring). `None` means the default.
    pub voice_device: Option<String>,
    /// Whether UroPay speaks short statuses aloud. Never amounts and never addresses.
    pub voice_responses: bool,
    /// Whether system output volume is lowered while the microphone records.
    pub sound_ducking: bool,
    /// Gemini model name. `None` means the built-in default of the intent engine.
    pub gemini_model: Option<String>,
    /// Language of spoken commands; picks the local speech model.
    pub speech_language: SpeechLanguage,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            chain: ChainId::SEPOLIA,
            locale: Locale::default(),
            slippage_bps: DEFAULT_SLIPPAGE_BPS,
            limits: Limits::default(),
            swap_limits: Limits::swap_default(),
            rpc_url: None,
            voice_device: None,
            voice_responses: true,
            sound_ducking: true,
            gemini_model: None,
            speech_language: SpeechLanguage::Auto,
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
        self.limits.validate()?;
        self.swap_limits.validate()?;
        if let Some(url) = self.rpc_url.as_deref() {
            validate_rpc_url(url)?;
        }
        if let Some(model) = self.gemini_model.as_deref() {
            validate_model_name(model)?;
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
    Ok(default_data_dir()?.join(CONFIG_FILE_NAME))
}

/// Directory of every local UroPay file for the current user.
///
/// `~/Library/Application Support/UroPay` on macOS: one place for settings and wallet state,
/// so permissions are enforced on a single directory.
///
/// # Errors
///
/// Returns [`Error::ConfigHomeUnknown`] when `HOME` is not set.
pub fn default_data_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or(Error::ConfigHomeUnknown)?;
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join(crate::NAME))
}

/// A Gemini model name goes into the request URL path: ASCII letters, digits, `-` and `.`,
/// 1..=64 bytes, and nothing that could change the path.
///
/// # Errors
///
/// [`Error::SettingInvalid`] for anything else.
pub fn validate_model_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        && !name.contains("..");
    if ok {
        Ok(())
    } else {
        Err(Error::SettingInvalid {
            reason: "the Gemini model name must be letters, digits, '-' and '.', up to 64",
        })
    }
}

/// Sepolia endpoint used when the user has not set one: PublicNode's free public node, no
/// account and no key. `ChainClient::connect` still checks that it answers chain ID
/// `11155111`, so a default can never move UroPay to another network.
pub const DEFAULT_RPC_URL: &str = "https://ethereum-sepolia-rpc.publicnode.com";

impl Config {
    /// The endpoint to use: the user's, or [`DEFAULT_RPC_URL`].
    #[must_use]
    pub fn rpc_endpoint(&self) -> &str {
        self.rpc_url.as_deref().unwrap_or(DEFAULT_RPC_URL)
    }
}

/// Accepts `https://…` or a plain-HTTP loopback endpoint, and nothing in between.
///
/// Credentials in the URL (`https://user:key@host`) are rejected: a keyed endpoint
/// is a secret and belongs in the Keychain.
pub fn validate_rpc_url(url: &str) -> Result<()> {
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

/// Whether `url` is a block explorer rather than a JSON-RPC node: `sepolia.etherscan.io`
/// answers every request with a web page. Checked when the URL is set, so a file already
/// holding one still loads and the error says what is wrong.
#[must_use]
pub fn rpc_url_is_explorer(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = rest
        .split(['/', ':', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    const EXPLORERS: [&str; 4] = [
        "etherscan.io",
        "blockscout.com",
        "routescan.io",
        "otterscan.io",
    ];
    EXPLORERS
        .iter()
        .any(|explorer| host == *explorer || host.ends_with(&format!(".{explorer}")))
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
    swap_limits: WireSwapLimits,
    rpc_url: Option<String>,
    voice_device: Option<String>,
    voice_responses: bool,
    sound_ducking: bool,
    gemini_model: Option<String>,
    speech_language: SpeechLanguage,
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

/// Swap limits on disk; absent in older files, which then get the defaults.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WireSwapLimits {
    per_swap_cents: u64,
    daily_cents: u64,
}

impl Default for WireSwapLimits {
    fn default() -> Self {
        Self::from(&Limits::swap_default())
    }
}

impl From<&Limits> for WireSwapLimits {
    fn from(limits: &Limits) -> Self {
        Self {
            per_swap_cents: limits.per_payment.as_cents(),
            daily_cents: limits.daily.as_cents(),
        }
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
            swap_limits: WireSwapLimits::from(&config.swap_limits),
            rpc_url: config.rpc_url.clone(),
            voice_device: config.voice_device.clone(),
            voice_responses: config.voice_responses,
            sound_ducking: config.sound_ducking,
            gemini_model: config.gemini_model.clone(),
            speech_language: config.speech_language,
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
            swap_limits: Limits {
                per_payment: UsdCents::from_cents(wire.swap_limits.per_swap_cents),
                daily: UsdCents::from_cents(wire.swap_limits.daily_cents),
            },
            rpc_url: wire.rpc_url,
            voice_device: wire.voice_device,
            voice_responses: wire.voice_responses,
            sound_ducking: wire.sound_ducking,
            gemini_model: wire.gemini_model,
            speech_language: wire.speech_language,
        };

        config.validate()?;
        Ok(config)
    }
}

// ---------------------------------------------------------------------------
// Filesystem
//
// Реализация живёт в `secure_fs`, чтобы настройки и состояние кошелька не разошлись
// в требованиях к правам и атомарности. Здесь только перевод ошибок в доменные.
// ---------------------------------------------------------------------------

fn ensure_private_dir(dir: &Path) -> Result<()> {
    crate::secure_fs::ensure_private_dir(dir).map_err(|source| write_error(dir, source))
}

fn read_private(path: &Path) -> Result<Vec<u8>> {
    crate::secure_fs::read_private(path).map_err(|source| read_error(path, source))
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::secure_fs::write_atomic_private(path, bytes).map_err(|source| write_error(path, source))
}

fn read_error(path: &Path, source: std::io::Error) -> Error {
    if source.kind() == std::io::ErrorKind::PermissionDenied {
        Error::ConfigPermissions {
            path: path.to_path_buf(),
            mode: crate::secure_fs::FILE_MODE,
            source,
        }
    } else {
        Error::ConfigRead {
            path: path.to_path_buf(),
            source,
        }
    }
}

fn write_error(path: &Path, source: std::io::Error) -> Error {
    if source.kind() == std::io::ErrorKind::PermissionDenied {
        Error::ConfigPermissions {
            path: path.to_path_buf(),
            mode: crate::secure_fs::DIR_MODE,
            source,
        }
    } else {
        Error::ConfigWrite {
            path: path.to_path_buf(),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{default_path, Config, Limits, Locale, SpeechLanguage};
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
        assert_eq!(config.limits.per_payment, UsdCents::from_cents(1_500));
        assert_eq!(config.limits.daily, UsdCents::from_cents(5_000));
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
                per_payment: UsdCents::from_cents(1_500),
                daily: UsdCents::from_cents(50_000),
            },
            rpc_url: Some("https://rpc.example.org/sepolia".to_owned()),
            speech_language: SpeechLanguage::En,
            ..Config::default()
        };

        config.save(&path).expect("save");
        assert_eq!(Config::load(&path).expect("load"), config);
    }

    #[test]
    fn an_older_file_without_a_speech_language_listens_to_both() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);
        Config::default().save(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        let older = text.replace(",\n  \"speech_language\": \"auto\"", "");
        assert!(!older.contains("speech_language"), "{older}");
        std::fs::write(&path, older).expect("write");
        assert_eq!(
            Config::load(&path).expect("load").speech_language,
            SpeechLanguage::Auto
        );
        std::fs::write(&path, text.replace("\"auto\"", "\"de\"")).expect("write");
        assert!(
            Config::load(&path).is_err(),
            "an unknown language is refused"
        );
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
    fn swap_limits_are_separate_round_trip_and_default_for_older_files() {
        let dir = TempDir::new().expect("temp dir");
        let path = temp_config(&dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");

        // A file written before swap limits existed.
        std::fs::write(
            &path,
            r#"{ "version": 1, "chain_id": 11155111, "limits": { "per_payment_cents": 1500, "daily_cents": 5000 } }"#,
        )
        .expect("write");
        let config = Config::load(&path).expect("older file");
        assert_eq!(config.swap_limits, Limits::swap_default());
        assert_eq!(config.limits, Limits::default());

        let mut config = Config {
            swap_limits: Limits {
                per_payment: UsdCents::from_cents(50_000),
                daily: UsdCents::from_cents(100_000),
            },
            ..Config::default()
        };
        config.save(&path).expect("save");
        assert_eq!(
            Config::load(&path).expect("load").swap_limits,
            config.swap_limits
        );
        assert_eq!(Config::load(&path).expect("load").limits, Limits::default());

        config.swap_limits.daily = UsdCents::from_cents(1);
        assert!(matches!(
            config.validate(),
            Err(Error::LimitsInverted { .. })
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
    fn the_default_endpoint_is_valid_and_a_user_endpoint_wins() {
        super::validate_rpc_url(super::DEFAULT_RPC_URL).unwrap();
        let mut config = Config::default();
        assert!(config.rpc_url.is_none());
        assert_eq!(config.rpc_endpoint(), super::DEFAULT_RPC_URL);
        config.rpc_url = Some("https://rpc.example.org/sepolia".to_owned());
        assert_eq!(config.rpc_endpoint(), "https://rpc.example.org/sepolia");
    }

    #[test]
    fn block_explorers_are_not_rpc_nodes() {
        use super::rpc_url_is_explorer;
        assert!(rpc_url_is_explorer("https://sepolia.etherscan.io"));
        assert!(rpc_url_is_explorer("https://Sepolia.Etherscan.io/tx/0x1"));
        assert!(rpc_url_is_explorer("https://eth-sepolia.blockscout.com/"));
        assert!(!rpc_url_is_explorer(super::DEFAULT_RPC_URL));
        assert!(!rpc_url_is_explorer("https://rpc.example.org/sepolia"));
        assert!(!rpc_url_is_explorer("https://notetherscan.io"));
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
