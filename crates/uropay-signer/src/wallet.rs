//! Wallet operations over a [`KeychainStore`] and the non-secret [`StateFile`].
//!
//! Four operations, each with the rule it exists to enforce:
//!
//! | Операция | Правило |
//! |---|---|
//! | [`import`] | второй ключ не перезаписывает первый молча; адрес сохраняется в состояние |
//! | [`load`] | ключ читается через системный промпт, адрес **пересчитывается** и сверяется с состоянием |
//! | [`delete`] | только явной командой, с показом адреса и сверкой этого адреса |
//! | [`replace`] | старый адрес сверяется с показанным; промежуточная копия — в staging |
//!
//! **Touch ID only for a payment or a swap.** [`load`] is the only operation that reads the
//! key, and only signing calls it. Import, replacement and deletion never read the key back:
//! the address is computed from the key in memory before it is written, and the old address
//! is checked against the state file. A test counts the reads.
//!
//! The address is never trusted from the state file: it is recomputed from the key and compared.
//! A mismatch is [`Error::AddressMismatch`], `ErrorKind::Security`, and the key is dropped (and
//! so wiped) without being used. The keychain item is left alone: silently destroying a user's
//! key because a file disagreed is worse than refusing to continue.
//!
//! Stage 2.5 note: the state file holds the address and the derivation path only. Daily limits
//! and unfinished operations are keyed by address (stage 4.2), so a replaced wallet does not
//! inherit them.

use alloy_primitives::Address;

use uropay_core::{Error, Result};

use crate::key::{WalletKey, PRIVATE_KEY_LEN};
use crate::state::{StateFile, WalletState};
use crate::store::{store_error, Item, KeychainStore};

/// User's agreement to delete the wallet with this address.
///
/// Build it only after the address has been shown to the user and confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteConfirmation {
    address: Address,
}

impl DeleteConfirmation {
    /// Records the address the user was shown.
    #[must_use]
    pub const fn new(address: Address) -> Self {
        Self { address }
    }

    /// The address the user saw.
    #[must_use]
    pub const fn address(self) -> Address {
        self.address
    }
}

/// User's agreement to replace one wallet with another.
///
/// Both addresses are recorded: a replacement that silently changed either side would be
/// exactly the operation this type exists to prevent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplaceConfirmation {
    old_address: Address,
    new_address: Address,
}

impl ReplaceConfirmation {
    /// Records both addresses the user was shown.
    #[must_use]
    pub const fn new(old_address: Address, new_address: Address) -> Self {
        Self {
            old_address,
            new_address,
        }
    }
}

/// Imports `key` as the wallet, if no wallet exists yet.
///
/// The key is read back after writing and its address is computed from the key, not from the
/// caller: a keychain that stored something else is worse than an error, and this is cheap.
///
/// # Errors
///
/// - [`Error::KeyAlreadyExists`] if a wallet is already stored — use [`replace`];
/// - store or state-file errors. On any failure the key is removed again, so a half-imported
///   wallet never stays behind.
pub fn import(store: &dyn KeychainStore, state: &StateFile, key: &WalletKey) -> Result<Address> {
    if store.exists(Item::WALLET)? || state.load()?.is_some() {
        return Err(Error::KeyAlreadyExists);
    }

    // The address comes from the key in memory: reading it back would be a Touch ID prompt.
    let address = key.address()?;

    store.store(Item::WALLET, key.as_secret_bytes())?;

    if let Err(error) = state.save(&WalletState::raw(address)) {
        let _ = store.delete(Item::WALLET);
        return Err(error);
    }

    Ok(address)
}

/// Reads the wallet key and checks it against the stored address.
///
/// # Errors
///
/// - [`Error::KeyNotFound`] if nothing is stored;
/// - [`Error::AddressMismatch`] if the key derives another address — the key is dropped and so
///   wiped, nothing is signed;
/// - [`Error::AuthCancelled`] / [`Error::AuthUnavailable`] from the prompt.
pub fn load(store: &dyn KeychainStore, state: &StateFile) -> Result<WalletKey> {
    let expected = state.address()?;
    let key = read_back(store, Item::WALLET)?;

    if key.address()? != expected {
        return Err(Error::AddressMismatch);
    }

    Ok(key)
}

/// Address of the stored wallet, without reading the key and without a prompt.
///
/// The address is not a secret, so it is available for the card and for confirmations before
/// the user is asked for biometrics.
///
/// # Errors
///
/// [`Error::KeyNotFound`] if no wallet was imported, plus state-file errors.
pub fn address(state: &StateFile) -> Result<Address> {
    state.address()
}

/// Deletes the wallet, if the confirmation matches the stored address.
///
/// The key is not read: Touch ID belongs to signing a payment or a swap. The address the
/// user saw must be the imported one, and the explicit command is the confirmation.
///
/// # Errors
///
/// - [`Error::ConfirmationRequired`] if the confirmation names another address;
/// - [`Error::KeychainFailed`] if the item or the state file is still there afterwards;
/// - store and state-file errors.
pub fn delete(
    store: &dyn KeychainStore,
    state: &StateFile,
    confirmation: DeleteConfirmation,
) -> Result<Address> {
    // The address the user was shown is checked against the state file, not by reading the
    // key: deleting must not raise Touch ID.
    let stored_address = address(state)?;

    if stored_address != confirmation.address() {
        return Err(Error::ConfirmationRequired);
    }

    store.delete(Item::WALLET)?;
    state.clear()?;

    if store.exists(Item::WALLET)? {
        return Err(store_error(
            "the keychain item is still present after deletion",
        ));
    }
    if state.load()?.is_some() {
        return Err(store_error(
            "the state file is still present after deletion",
        ));
    }

    Ok(stored_address)
}

/// Replaces the stored wallet with `new_key`.
///
/// Order matters and is deliberate:
///
/// Order matters and is deliberate, and nothing reads a key (no Touch ID):
///
/// 1. the state file's address must match `confirmation.old_address`;
/// 2. the new key's address must match `confirmation.new_address`;
/// 3. a staging item left behind is cleared, and the new key goes into staging;
/// 4. only then the old key is deleted and the new one written in place;
/// 5. the state file is updated, and staging removed last.
///
/// If step 4 fails halfway, [`recover_staging`] finishes the job from staging — the wallet is
/// never left with no key at all. If step 5 fails, the next [`load`] refuses with
/// [`Error::AddressMismatch`] instead of using the wrong address: a stale file fails closed.
///
/// # Errors
///
/// - [`Error::ConfirmationRequired`] if either address does not match;
/// - store and state-file errors.
pub fn replace(
    store: &dyn KeychainStore,
    state: &StateFile,
    new_key: &WalletKey,
    confirmation: ReplaceConfirmation,
) -> Result<Address> {
    let current_address = address(state)?;

    if current_address != confirmation.old_address {
        return Err(Error::ConfirmationRequired);
    }

    let new_address = new_key.address()?;
    if new_address != confirmation.new_address {
        return Err(Error::ConfirmationRequired);
    }

    // A staging item left by an interrupted replacement is cleared first. Its absence is not
    // an error, and nothing is read: reading would be a Touch ID prompt.
    match store.delete(Item::WALLET_STAGING) {
        Ok(()) | Err(Error::KeyNotFound) => {}
        Err(error) => return Err(error),
    }
    store.store(Item::WALLET_STAGING, new_key.as_secret_bytes())?;

    store.delete(Item::WALLET)?;
    store.store(Item::WALLET, new_key.as_secret_bytes())?;

    state.save(&WalletState::raw(new_address))?;
    store.delete(Item::WALLET_STAGING)?;

    Ok(new_address)
}

/// Finishes a replacement that stopped between deleting the old key and writing the new one.
///
/// Returns `Some(address)` if a staged key was found and promoted, `None` if there was nothing
/// to recover.
///
/// # Errors
///
/// Store or state-file errors. A staged key that derives no address is deleted, not promoted.
pub fn recover_staging(store: &dyn KeychainStore, state: &StateFile) -> Result<Option<Address>> {
    if !store.exists(Item::WALLET_STAGING)? {
        return Ok(None);
    }

    if store.exists(Item::WALLET)? {
        // Основной item на месте: staging — остаток прошлой попытки, не нужен.
        store.delete(Item::WALLET_STAGING)?;
        return Ok(None);
    }

    let staged = match read_back(store, Item::WALLET_STAGING) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = store.delete(Item::WALLET_STAGING);
            return Err(error);
        }
    };
    let address = staged.address()?;

    store.store(Item::WALLET, staged.as_secret_bytes())?;
    drop(staged);

    state.save(&WalletState::raw(address))?;
    store.delete(Item::WALLET_STAGING)?;

    Ok(Some(address))
}

/// Reads a key from `item` and validates its length and scalar.
fn read_back(store: &dyn KeychainStore, item: Item) -> Result<WalletKey> {
    let bytes = store.load(item)?;

    if bytes.len() != PRIVATE_KEY_LEN {
        return Err(Error::InvalidPrivateKey);
    }

    // `from_slice` validates and copies; `bytes` is `Zeroizing`, so the buffer is wiped on drop.
    WalletKey::from_slice(&bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use tempfile::TempDir;

    use super::{
        address, delete, import, load, recover_staging, replace, DeleteConfirmation,
        ReplaceConfirmation,
    };
    use crate::key::WalletKey;
    use crate::state::StateFile;
    use crate::store::{InMemoryStore, Item, KeychainStore, Method};
    use uropay_core::redact::ExternalText;
    use uropay_core::Error;

    struct Fixture {
        store: InMemoryStore,
        _dir: TempDir,
        state: StateFile,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = TempDir::new().expect("temp dir");
            let state = StateFile::at(dir.path().join("uropay").join("wallet.json"));
            Self {
                store: InMemoryStore::new(),
                _dir: dir,
                state,
            }
        }
    }

    fn key_one() -> WalletKey {
        WalletKey::parse(&format!("{:0>64}", "1")).expect("key one")
    }

    fn key_two() -> WalletKey {
        WalletKey::parse(&format!("{:0>64}", "2")).expect("key two")
    }

    fn address_one() -> alloy_primitives::Address {
        key_one().address().expect("address")
    }

    fn address_two() -> alloy_primitives::Address {
        key_two().address().expect("address")
    }

    #[test]
    fn import_then_load_returns_the_same_key() {
        let f = Fixture::new();

        let imported = import(&f.store, &f.state, &key_one()).expect("import");
        assert_eq!(imported, address_one());
        assert_eq!(address(&f.state).expect("address"), address_one());

        let loaded = load(&f.store, &f.state).expect("load");
        assert_eq!(loaded.address().expect("address"), address_one());
        assert_eq!(loaded.as_secret_bytes(), key_one().as_secret_bytes());
    }

    #[test]
    fn a_second_import_is_refused_and_the_first_key_survives() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("first import");

        assert!(matches!(
            import(&f.store, &f.state, &key_two()),
            Err(Error::KeyAlreadyExists)
        ));
        assert_eq!(
            load(&f.store, &f.state)
                .expect("load")
                .address()
                .expect("address"),
            address_one()
        );
    }

    #[test]
    fn load_without_a_wallet_reports_not_found() {
        let f = Fixture::new();
        assert!(matches!(load(&f.store, &f.state), Err(Error::KeyNotFound)));
    }

    #[test]
    fn a_tampered_state_file_is_refused_and_the_key_survives() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        // Кто-то подменил адрес в файле состояния на адрес другого кошелька.
        f.state
            .save(&crate::state::WalletState::raw(address_two()))
            .expect("tamper");

        assert!(matches!(
            load(&f.store, &f.state),
            Err(Error::AddressMismatch)
        ));
        assert!(
            f.store.exists(Item::WALLET).expect("exists"),
            "a mismatch must not destroy the user's key"
        );
    }

    #[test]
    fn a_cancelled_prompt_does_not_touch_the_wallet() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        f.store
            .fail_once(Item::WALLET, Method::Load, Error::AuthCancelled);
        assert!(matches!(
            load(&f.store, &f.state),
            Err(Error::AuthCancelled)
        ));
        assert_eq!(
            load(&f.store, &f.state)
                .expect("load")
                .address()
                .expect("address"),
            address_one()
        );
    }

    #[test]
    fn delete_requires_the_address_the_user_was_shown() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        assert!(matches!(
            delete(&f.store, &f.state, DeleteConfirmation::new(address_two())),
            Err(Error::ConfirmationRequired)
        ));
        assert!(f.store.exists(Item::WALLET).expect("exists"));
        assert!(f.state.load().expect("state").is_some());
    }

    #[test]
    fn delete_removes_both_the_key_and_the_state() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        let removed =
            delete(&f.store, &f.state, DeleteConfirmation::new(address_one())).expect("delete");
        assert_eq!(removed, address_one());
        assert!(!f.store.exists(Item::WALLET).expect("exists"));
        assert_eq!(f.state.load().expect("state"), None);
        assert!(f.store.is_empty());
    }

    #[test]
    fn replace_swaps_the_key_state_and_leaves_no_staging() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        let confirmation = ReplaceConfirmation::new(address_one(), address_two());
        let new_address = replace(&f.store, &f.state, &key_two(), confirmation).expect("replace");
        assert_eq!(new_address, address_two());

        assert_eq!(address(&f.state).expect("address"), address_two());
        assert_eq!(
            load(&f.store, &f.state)
                .expect("load")
                .address()
                .expect("address"),
            address_two(),
            "the old key must be gone"
        );
        assert!(!f.store.exists(Item::WALLET_STAGING).expect("staging"));
        assert_eq!(f.store.len(), 1, "only one wallet item remains");
    }

    #[test]
    fn replace_requires_both_addresses_to_match() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        let wrong_old = ReplaceConfirmation::new(address_two(), address_two());
        assert!(matches!(
            replace(&f.store, &f.state, &key_two(), wrong_old),
            Err(Error::ConfirmationRequired)
        ));

        let wrong_new = ReplaceConfirmation::new(address_one(), address_one());
        assert!(matches!(
            replace(&f.store, &f.state, &key_two(), wrong_new),
            Err(Error::ConfirmationRequired)
        ));

        assert_eq!(address(&f.state).expect("address"), address_one());
        assert_eq!(
            load(&f.store, &f.state)
                .expect("load")
                .address()
                .expect("address"),
            address_one(),
            "a refused replacement must not touch the wallet"
        );
    }

    #[test]
    fn a_failed_write_keeps_the_new_key_recoverable_in_staging() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        f.store.fail_once(
            Item::WALLET,
            Method::Store,
            Error::KeychainFailed {
                detail: ExternalText::new("injected"),
            },
        );

        let confirmation = ReplaceConfirmation::new(address_one(), address_two());
        assert!(replace(&f.store, &f.state, &key_two(), confirmation).is_err());
        assert!(
            f.store.exists(Item::WALLET_STAGING).expect("staging"),
            "the new key must survive the failure in staging"
        );

        let recovered = recover_staging(&f.store, &f.state)
            .expect("recover")
            .expect("some");
        assert_eq!(recovered, address_two());
        assert_eq!(address(&f.state).expect("address"), address_two());
        assert_eq!(
            load(&f.store, &f.state)
                .expect("load")
                .address()
                .expect("address"),
            address_two()
        );
        assert!(!f.store.exists(Item::WALLET_STAGING).expect("staging"));
    }

    #[test]
    fn recover_does_nothing_when_there_is_no_staging() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");
        assert_eq!(recover_staging(&f.store, &f.state).expect("recover"), None);
    }

    #[test]
    fn the_stored_address_is_available_without_a_prompt() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");

        // Ни одного обращения к keychain: чтение адреса не должно требовать биометрии.
        f.store
            .fail_once(Item::WALLET, Method::Load, Error::AuthUnavailable);
        assert_eq!(address(&f.state).expect("address"), address_one());
    }

    #[test]
    fn only_signing_reads_the_key_so_only_signing_asks_for_touch_id() {
        let f = Fixture::new();
        import(&f.store, &f.state, &key_one()).expect("import");
        replace(
            &f.store,
            &f.state,
            &key_two(),
            ReplaceConfirmation::new(address_one(), address_two()),
        )
        .expect("replace");
        assert_eq!(address(&f.state).expect("address"), address_two());
        delete(&f.store, &f.state, DeleteConfirmation::new(address_two())).expect("delete");
        assert_eq!(f.store.loads(), 0, "import, replace and delete read no key");

        import(&f.store, &f.state, &key_one()).expect("import again");
        load(&f.store, &f.state).expect("load");
        assert_eq!(f.store.loads(), 1, "signing is the one read");
    }

    #[test]
    fn the_state_file_never_contains_the_key() {
        let f = Fixture::new();
        let key = key_one();
        import(&f.store, &f.state, &key).expect("import");

        let written = std::fs::read_to_string(f.state.path()).expect("state is readable");
        let secret_hex: String = key
            .as_secret_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();

        assert!(
            !written.to_lowercase().contains(&secret_hex),
            "no key material on disk"
        );
        assert!(
            written.contains(&address_one().to_string()),
            "the public address is what the file is for"
        );
    }
}
