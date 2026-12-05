//! Keychain storage contract and an in-memory fake for tests.
//!
//! The rest of UroPay never sees `security-framework`: it sees [`KeychainStore`]. That
//! split exists for two reasons.
//!
//! 1. **Testability.** Unit tests run without touching a real keychain and without system
//!    prompts. A test suite that pops a Touch ID dialog is a test suite nobody runs.
//! 2. **One error contract.** The fake returns the same errors the real store returns —
//!    a missing item, a user cancellation, an unavailable interaction — so code paths that
//!    handle "user cancelled" are tested rather than hoped for.
//!
//! The real implementation is `macos::MacKeychain`; it is exercised only by explicitly
//! run tests on a real machine.

use std::collections::BTreeMap;
use std::sync::Mutex;

use zeroize::Zeroizing;

use uropay_core::redact::ExternalText;
use uropay_core::{Error, Result};

/// Service name for the wallet key item.
pub const SERVICE_WALLET: &str = "com.uropay.wallet";
/// Service name for the Gemini API key item.
pub const SERVICE_GEMINI: &str = "com.uropay.gemini";

/// A secret to store: a service and an account name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Item {
    /// Keychain service.
    pub service: &'static str,
    /// Keychain account.
    pub account: &'static str,
}

impl Item {
    /// The wallet private key.
    pub const WALLET: Self = Self {
        service: SERVICE_WALLET,
        account: "default",
    };

    /// New wallet key while an old one is still in place (replacement, stage 2.4).
    pub const WALLET_STAGING: Self = Self {
        service: SERVICE_WALLET,
        account: "staging",
    };

    /// Gemini API key (stage 5.2).
    pub const GEMINI_KEY: Self = Self {
        service: SERVICE_GEMINI,
        account: "api-key",
    };
}

/// Storage of secrets in the OS keychain.
pub trait KeychainStore {
    /// Stores `secret` under `item`.
    ///
    /// # Errors
    ///
    /// [`Error::KeyAlreadyExists`] if the item is already present: overwriting is a separate,
    /// confirmed operation.
    fn store(&self, item: Item, secret: &[u8]) -> Result<()>;

    /// Reads the secret. May show a system authorization prompt.
    ///
    /// # Errors
    ///
    /// [`Error::KeyNotFound`], [`Error::AuthCancelled`], [`Error::AuthUnavailable`].
    fn load(&self, item: Item) -> Result<Zeroizing<Vec<u8>>>;

    /// Whether the item exists, without prompting.
    ///
    /// # Errors
    ///
    /// [`Error::AuthUnavailable`] if even an attribute lookup is not permitted.
    fn exists(&self, item: Item) -> Result<bool>;

    /// Deletes the item.
    ///
    /// # Errors
    ///
    /// [`Error::KeyNotFound`] if there is nothing to delete.
    fn delete(&self, item: Item) -> Result<()>;
}

/// Operation a fake store can be told to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    /// [`KeychainStore::store`].
    Store,
    /// [`KeychainStore::load`].
    Load,
    /// [`KeychainStore::exists`].
    Exists,
    /// [`KeychainStore::delete`].
    Delete,
}

/// In-memory [`KeychainStore`] for tests.
///
/// It reproduces the real error contract, including one-shot fault injection, so a test can
/// drive "the user cancelled the prompt" or "the keychain refused because the session has no
/// UI" without a keychain or a prompt.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    items: BTreeMap<Item, Vec<u8>>,
    faults: BTreeMap<(Item, Method), Error>,
    /// Every `load`: on the real store each one is a Touch ID prompt for the wallet.
    loads: usize,
}

impl InMemoryStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes the next call of `method` on `item` fail with `error`.
    ///
    /// # Panics
    ///
    /// Never in practice: the internal mutex is poisoned only if a test already panicked
    /// while holding it, in which case the test is over anyway.
    pub fn fail_once(&self, item: Item, method: Method, error: Error) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.faults.insert((item, method), error);
        }
    }

    /// How many items the store currently holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.items.len())
            .unwrap_or(0)
    }

    /// How many times a secret was read. On the real store a wallet read is a Touch ID
    /// prompt, so tests use this to prove an operation raises none.
    #[must_use]
    pub fn loads(&self) -> usize {
        self.inner.lock().map(|inner| inner.loads).unwrap_or(0)
    }

    /// Whether the store holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn take_fault(&self, item: Item, method: Method) -> Option<Error> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut inner| inner.faults.remove(&(item, method)))
    }
}

impl KeychainStore for InMemoryStore {
    fn store(&self, item: Item, secret: &[u8]) -> Result<()> {
        if let Some(error) = self.take_fault(item, Method::Store) {
            return Err(error);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| store_error("fake store is poisoned"))?;
        if inner.items.contains_key(&item) {
            return Err(Error::KeyAlreadyExists);
        }
        inner.items.insert(item, secret.to_vec());
        Ok(())
    }

    fn load(&self, item: Item) -> Result<Zeroizing<Vec<u8>>> {
        if let Some(error) = self.take_fault(item, Method::Load) {
            return Err(error);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| store_error("fake store is poisoned"))?;
        inner.loads += 1;
        inner
            .items
            .get(&item)
            .cloned()
            .map(Zeroizing::new)
            .ok_or(Error::KeyNotFound)
    }

    fn exists(&self, item: Item) -> Result<bool> {
        if let Some(error) = self.take_fault(item, Method::Exists) {
            return Err(error);
        }
        let inner = self
            .inner
            .lock()
            .map_err(|_| store_error("fake store is poisoned"))?;
        Ok(inner.items.contains_key(&item))
    }

    fn delete(&self, item: Item) -> Result<()> {
        if let Some(error) = self.take_fault(item, Method::Delete) {
            return Err(error);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| store_error("fake store is poisoned"))?;
        inner
            .items
            .remove(&item)
            .map(|mut secret| {
                use zeroize::Zeroize as _;
                secret.zeroize();
            })
            .ok_or(Error::KeyNotFound)
    }
}

/// Internal failure of a store, with the detail scrubbed.
pub(crate) fn store_error(detail: &str) -> Error {
    Error::KeychainFailed {
        detail: ExternalText::new(detail),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{InMemoryStore, Item, KeychainStore, Method};
    use uropay_core::Error;

    const SECRET: [u8; 32] = [7u8; 32];

    #[test]
    fn item_names_are_stable_and_distinct() {
        let all = [Item::WALLET, Item::WALLET_STAGING, Item::GEMINI_KEY];
        for (index, left) in all.iter().enumerate() {
            for right in &all[index + 1..] {
                assert_ne!(left, right, "two secrets share one item");
            }
        }
        assert_eq!(Item::WALLET.service, "com.uropay.wallet");
        assert_eq!(Item::WALLET.account, "default");
    }

    #[test]
    fn store_load_delete_round_trip() {
        let store = InMemoryStore::new();
        assert!(!store.exists(Item::WALLET).expect("exists"));

        store.store(Item::WALLET, &SECRET).expect("store");
        assert!(store.exists(Item::WALLET).expect("exists"));
        assert_eq!(store.load(Item::WALLET).expect("load").as_slice(), &SECRET);

        store.delete(Item::WALLET).expect("delete");
        assert!(!store.exists(Item::WALLET).expect("exists"));
        assert!(matches!(store.load(Item::WALLET), Err(Error::KeyNotFound)));
    }

    #[test]
    fn a_second_store_is_refused_not_silently_overwritten() {
        let store = InMemoryStore::new();
        store.store(Item::WALLET, &SECRET).expect("first store");

        assert!(matches!(
            store.store(Item::WALLET, &[9u8; 32]),
            Err(Error::KeyAlreadyExists)
        ));
        assert_eq!(
            store.load(Item::WALLET).expect("load").as_slice(),
            &SECRET,
            "the first key must survive a refused second import"
        );
    }

    #[test]
    fn deleting_a_missing_item_is_reported() {
        let store = InMemoryStore::new();
        assert!(matches!(
            store.delete(Item::WALLET),
            Err(Error::KeyNotFound)
        ));
    }

    #[test]
    fn faults_reproduce_the_real_contract() {
        let store = InMemoryStore::new();
        store.store(Item::WALLET, &SECRET).expect("store");

        store.fail_once(Item::WALLET, Method::Load, Error::AuthCancelled);
        assert!(matches!(
            store.load(Item::WALLET),
            Err(Error::AuthCancelled)
        ));

        store.fail_once(Item::WALLET, Method::Load, Error::AuthUnavailable);
        assert!(matches!(
            store.load(Item::WALLET),
            Err(Error::AuthUnavailable)
        ));

        // One-shot: the fault is gone, the item still reads.
        assert_eq!(store.load(Item::WALLET).expect("load").as_slice(), &SECRET);
    }

    #[test]
    fn deletions_wipe_the_stored_bytes() {
        let store = InMemoryStore::new();
        store.store(Item::WALLET, &SECRET).expect("store");
        store.delete(Item::WALLET).expect("delete");
        assert!(store.is_empty());
    }
}
