//! Real macOS Keychain implementation of [`KeychainStore`].
//!
//! Rules this file exists to enforce (ADR 0006):
//!
//! - the wallet item is created with `SecAccessControl` + `USER_PRESENCE`, so the **OS**
//!   requires the user to be present; a read without authorization is refused by macOS, not by
//!   our code;
//! - the wallet item is `AccessibleWhenPasscodeSetThisDeviceOnly`: not synced to iCloud, not
//!   in device backups, only on this machine with a passcode set;
//! - other items (the Gemini key) are `AccessibleWhenUnlockedThisDeviceOnly` **without**
//!   presence (ADR 0017): they are read for every voice command, and Touch ID belongs to
//!   signing a payment, not to asking a model what was said. Still this device only, never
//!   synced, and only for this signed app's access group;
//! - errors are mapped from `errSec*` codes, so "the user cancelled" stays distinguishable from
//!   "the keychain is broken";
//! - nothing here prints a secret or an endpoint;
//! - every operation targets the **data-protection keychain** explicitly
//!   (`kSecUseDataProtectionKeychain`): items with access control live there, so store, load,
//!   exists and delete must all look in the same place. That keychain requires the binary to
//!   be signed with a `keychain-access-groups` entitlement; an ad-hoc `cargo build` gets
//!   `errSecMissingEntitlement` (-34018), reported as such (ADR 0016, `scripts/build_app.sh`).
//!
//! What is deliberately not here yet: wiring a caller-supplied `LAContext` so the prompt names
//! the operation (stage 4.4). Until then the prompt uses the system default text.

use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::item::{ItemClass, ItemSearchOptions};
use security_framework::passwords::{
    delete_generic_password_options, generic_password, set_generic_password_options,
    AccessControlOptions, PasswordOptions,
};
use zeroize::Zeroizing;

use uropay_core::{Error, Result};

use crate::store::{store_error, Item, KeychainStore, SERVICE_WALLET};

/// `errSecItemNotFound`.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
/// `errSecDuplicateItem`.
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
/// `errSecUserCanceled` — the user dismissed the prompt.
const ERR_SEC_USER_CANCELED: i32 = -128;
/// `errSecAuthFailed` — biometry or passcode did not match.
const ERR_SEC_AUTH_FAILED: i32 = -25293;
/// `errSecInteractionNotAllowed` — no UI available in this session (headless, SSH).
const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;
/// `errSecMissingEntitlement` — the binary is not signed with a keychain access group.
const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;

/// Options for one item in the data-protection keychain.
fn item_options(item: Item) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password(item.service, item.account);
    options.use_protected_keychain();
    options
}

/// Whether reading `item` needs the user to be present (Touch ID or the device passcode).
///
/// Only the wallet key: reading it is the moment a transaction gets signed (ADR 0006).
/// The Gemini key is read for every voice command and stays without a prompt (ADR 0017).
#[must_use]
pub fn requires_presence(item: Item) -> bool {
    item.service == SERVICE_WALLET
}

/// Protection class and access-control flags for a new item.
fn access_policy(item: Item) -> (ProtectionMode, AccessControlOptions) {
    if requires_presence(item) {
        // Presence: biometry or the device passcode. Not `BIOMETRY_CURRENT_SET`, so a new
        // fingerprint enrollment does not destroy the key (ADR 0006).
        (
            ProtectionMode::AccessibleWhenPasscodeSetThisDeviceOnly,
            AccessControlOptions::USER_PRESENCE,
        )
    } else {
        (
            ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly,
            AccessControlOptions::empty(),
        )
    }
}

/// The user's login keychain.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacKeychain;

impl MacKeychain {
    /// A handle to the login keychain.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl KeychainStore for MacKeychain {
    fn store(&self, item: Item, secret: &[u8]) -> Result<()> {
        if self.exists(item)? {
            return Err(Error::KeyAlreadyExists);
        }

        let mut options = item_options(item);
        let (protection, flags) = access_policy(item);
        let access = SecAccessControl::create_with_protection(Some(protection), flags.bits())
            .map_err(|error| map_error(error.code()))?;
        options.set_access_control(access);
        options.set_label("UroPay");
        options.set_access_synchronized(Some(false));

        set_generic_password_options(secret, options).map_err(|error| map_error(error.code()))
    }

    fn load(&self, item: Item) -> Result<Zeroizing<Vec<u8>>> {
        generic_password(item_options(item))
            .map(Zeroizing::new)
            .map_err(|error| map_error(error.code()))
    }

    fn exists(&self, item: Item) -> Result<bool> {
        let mut options = ItemSearchOptions::new();
        options
            .class(ItemClass::generic_password())
            .service(item.service)
            .account(item.account)
            // Attributes only, never the secret. Without any `load_*` flag
            // `SecItemCopyMatching` succeeds with no result, and the search reports an empty
            // list even when the item is there.
            .load_attributes(true)
            .load_data(false)
            .limit(1)
            .ignore_legacy_keychains()
            // An item behind Touch ID raises the system prompt even for an attribute
            // lookup when the process has a window (seen in the settings window). For such
            // items the lookup skips them and never prompts: their presence is told by the
            // state file (`wallet.json`), not by the Keychain. Existence is not access.
            .skip_authenticated_items(requires_presence(item));

        match options.search() {
            Ok(results) => Ok(!results.is_empty()),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(false),
            Err(error) => Err(map_error(error.code())),
        }
    }

    fn delete(&self, item: Item) -> Result<()> {
        delete_generic_password_options(item_options(item)).map_err(|error| map_error(error.code()))
    }
}

/// Maps a `errSec*` status to the store contract.
fn map_error(code: i32) -> Error {
    match code {
        ERR_SEC_ITEM_NOT_FOUND => Error::KeyNotFound,
        ERR_SEC_DUPLICATE_ITEM => Error::KeyAlreadyExists,
        ERR_SEC_USER_CANCELED | ERR_SEC_AUTH_FAILED => Error::AuthCancelled,
        ERR_SEC_INTERACTION_NOT_ALLOWED => Error::AuthUnavailable,
        ERR_SEC_MISSING_ENTITLEMENT => store_error(
            "this build is not signed with a keychain entitlement; run the signed UroPay.app \
             (scripts/build_app.sh)",
        ),
        other => store_error(&format!("security framework status {other}")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{access_policy, map_error, requires_presence};
    use crate::store::Item;
    use security_framework::passwords::AccessControlOptions;
    use uropay_core::Error;

    #[test]
    fn only_the_wallet_key_needs_touch_id() {
        assert!(requires_presence(Item::WALLET));
        assert!(requires_presence(Item::WALLET_STAGING));
        assert!(!requires_presence(Item::GEMINI_KEY));
        assert_eq!(
            access_policy(Item::WALLET).1,
            AccessControlOptions::USER_PRESENCE
        );
        assert!(access_policy(Item::GEMINI_KEY).1.is_empty());
    }

    #[test]
    fn status_codes_map_to_the_store_contract() {
        assert!(matches!(map_error(-25300), Error::KeyNotFound));
        assert!(matches!(map_error(-25299), Error::KeyAlreadyExists));
        assert!(matches!(map_error(-128), Error::AuthCancelled));
        assert!(matches!(map_error(-25293), Error::AuthCancelled));
        assert!(matches!(map_error(-25308), Error::AuthUnavailable));
        assert!(matches!(map_error(-34018), Error::KeychainFailed { .. }));
    }

    #[test]
    fn a_missing_entitlement_says_how_to_fix_it() {
        let error = map_error(-34018);
        assert_eq!(error.kind(), uropay_core::ErrorKind::System);
        assert!(error.to_string().contains("UroPay.app"), "{error}");
    }

    #[test]
    fn an_unknown_status_does_not_become_a_success() {
        // Любой неклассифицированный код — ошибка, а не «наверное, всё хорошо».
        assert!(matches!(map_error(-34029), Error::KeychainFailed { .. }));
        assert_eq!(map_error(-34029).kind(), uropay_core::ErrorKind::System);
    }
}
