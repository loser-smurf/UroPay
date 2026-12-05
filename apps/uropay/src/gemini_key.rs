//! The Gemini key: read without Touch ID (ADR 0017), and moved off Touch ID once if an older
//! build stored it with one.
//!
//! Keychain access flags cannot be changed in place, and reading them back is not exposed by
//! the safe API. So a marker file (`gemini-key-v2`, empty, mode `0600`) records that the item
//! was written by a build that stores it without presence. Without the marker, the first read
//! — which may still ask for Touch ID one last time — rewrites the item with the current policy
//! and leaves the marker. The wallet key is never touched here: its Touch ID stays.

use std::path::PathBuf;

use zeroize::Zeroizing;

use uropay_core::{config, secure_fs, Error, Result};
use uropay_signer::macos::MacKeychain;
use uropay_signer::{Item, KeychainStore};

/// Marker: the Gemini item was written without Touch ID. Holds no secret.
const MARKER: &str = "gemini-key-v2";

fn marker() -> Result<PathBuf> {
    Ok(config::default_data_dir()?.join(MARKER))
}

/// Records that the Gemini item was just written with the current policy.
///
/// # Errors
///
/// [`Error::StateWrite`] when the marker cannot be written.
pub fn mark_current() -> Result<()> {
    let path = marker()?;
    if let Some(dir) = path.parent() {
        secure_fs::ensure_private_dir(dir).map_err(|source| Error::StateWrite {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    secure_fs::write_atomic_private(&path, b"").map_err(|source| Error::StateWrite { path, source })
}

/// Stores a Gemini key (no Touch ID) and marks it current. An existing key is replaced:
/// typing a new key and pressing save is the confirmation, and this key guards no funds.
///
/// # Errors
///
/// The Keychain errors of `store` and `delete`; the marker errors of [`mark_current`].
pub fn store(secret: &[u8]) -> Result<()> {
    let keychain = MacKeychain::new();
    if keychain.exists(Item::GEMINI_KEY)? {
        keychain.delete(Item::GEMINI_KEY)?;
    }
    // The old key is gone and the new one is in memory: one retry before giving up, so a
    // transient error does not leave the user without any key.
    if keychain.store(Item::GEMINI_KEY, secret).is_err() {
        keychain.store(Item::GEMINI_KEY, secret)?;
    }
    mark_current()
}

/// Reads the Gemini key. If an older build stored it behind Touch ID, this read is the last
/// prompt: the key is rewritten without presence right after it.
///
/// # Errors
///
/// [`Error::GeminiNotConfigured`]-style Keychain errors from `load`. A failed rewrite is
/// logged and does not fail the command: the key that was read is still returned.
pub fn load() -> Result<Zeroizing<Vec<u8>>> {
    let keychain = MacKeychain::new();
    let key = keychain.load(Item::GEMINI_KEY)?;
    let migrated = marker().map(|path| path.is_file()).unwrap_or(true);
    if !migrated {
        if let Err(error) = rewrite(&keychain, &key) {
            tracing::warn!(kind = %error.kind(), "could not move the Gemini key off Touch ID");
        }
    }
    Ok(key)
}

fn rewrite(keychain: &MacKeychain, key: &[u8]) -> Result<()> {
    keychain.delete(Item::GEMINI_KEY)?;
    // The key is in memory; if the second write fails, retry once before giving up so the
    // user is not left without a key because of a transient error.
    if keychain.store(Item::GEMINI_KEY, key).is_err() {
        keychain.store(Item::GEMINI_KEY, key)?;
    }
    mark_current()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    #[test]
    fn only_the_gemini_item_is_rewritten() {
        let source = include_str!("gemini_key.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(!production.contains("Item::WALLET"));
        assert!(uropay_signer::macos::requires_presence(
            uropay_signer::Item::WALLET
        ));
        assert!(!uropay_signer::macos::requires_presence(
            uropay_signer::Item::GEMINI_KEY
        ));
    }
}
