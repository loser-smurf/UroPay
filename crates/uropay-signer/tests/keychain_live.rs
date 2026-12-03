//! Real macOS Keychain round-trip.
//!
//! This is the only test group that touches the real keychain and raises system prompts,
//! so it is `#[ignore]` by design: `cargo test` stays network-free and prompt-free.
//!
//! Run explicitly on a Mac with a logged-in session:
//!
//! ```text
//! cargo test -p uropay-signer --test keychain_live -- --ignored
//! ```
//!
//! It uses a dedicated service (`com.uropay.wallet.test`) and never touches the user's
//! real wallet item. The test key is the published vector `k = 1` — no real funds.

#![cfg(target_os = "macos")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use uropay_core::Error;
use uropay_signer::macos::MacKeychain;
use uropay_signer::{Item, KeychainStore, WalletKey};

/// A keychain item that belongs to the tests only.
const TEST_ITEM: Item = Item {
    service: "com.uropay.wallet.test",
    account: "wallet",
};

fn test_key() -> WalletKey {
    WalletKey::parse(&format!("{:0>64}", "1")).expect("valid vector")
}

#[test]
#[ignore = "touches the real Keychain and raises Touch ID prompts; run explicitly"]
fn the_real_keychain_stores_reads_and_deletes_the_wallet_item() {
    let store = MacKeychain::new();

    // A previous failed run must not break this one; "not found" is the expected state.
    match store.delete(TEST_ITEM) {
        Ok(()) | Err(Error::KeyNotFound) => {}
        Err(error) => panic!("cannot clean the test item: {error}"),
    }

    let key = test_key();
    store
        .store(TEST_ITEM, key.as_secret_bytes())
        .expect("store in the real keychain");
    assert!(store.exists(TEST_ITEM).expect("exists"));

    // Second store must not silently overwrite: errSecDuplicateItem maps to this error.
    assert!(matches!(
        store.store(TEST_ITEM, key.as_secret_bytes()),
        Err(Error::KeyAlreadyExists)
    ));

    let loaded = store.load(TEST_ITEM).expect("load from the real keychain");
    let read_back = WalletKey::from_slice(&loaded).expect("valid key");
    assert_eq!(
        read_back.address().expect("address"),
        key.address().expect("address"),
        "the key read back must derive the same address"
    );

    store.delete(TEST_ITEM).expect("delete from the real keychain");
    assert!(!store.exists(TEST_ITEM).expect("exists"));
    assert!(matches!(store.load(TEST_ITEM), Err(Error::KeyNotFound)));
    assert!(matches!(
        store.delete(TEST_ITEM),
        Err(Error::KeyNotFound)
    ));
}
