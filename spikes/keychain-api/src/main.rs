//! Compile-only probe, see ../README.md. Never run: it must not touch a real keychain.

use core_foundation::base::TCFType;
use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::item::{ItemClass, ItemSearchOptions};
use security_framework::passwords::{AccessControlOptions, PasswordOptions};

fn main() {
    // 1. Access control that requires the user to be present (biometry or passcode).
    let _acl = SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleWhenPasscodeSetThisDeviceOnly),
        AccessControlOptions::USER_PRESENCE.bits(),
    );

    // 2. Generic password options carrying that access control.
    let mut opts = PasswordOptions::new_generic_password("com.uropay.wallet", "default");
    opts.set_access_control_options(AccessControlOptions::USER_PRESENCE);
    opts.set_label("UroPay test wallet key");
    opts.set_access_synchronized(Some(false));

    // 3. Search options that can carry a caller-supplied LocalAuthentication context,
    //    so the system prompt can name the operation.
    let mut search = ItemSearchOptions::new();
    search.class(ItemClass::generic_password()).load_data(true);
    search.load_data(true);
}

/// Never called: proves the signature exists and takes any `TCFType`, which is how a
/// caller-supplied `LAContext` would reach the prompt.
#[allow(dead_code)]
fn with_context<T: TCFType>(search: &mut ItemSearchOptions, context: Option<T>) {
    search.local_authentication_context(context);
}
