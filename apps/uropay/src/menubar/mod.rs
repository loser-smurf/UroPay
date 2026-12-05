//! `uropay menubar`: the menu-bar item and the settings window (stage 7.2, ADR 0013).
//!
//! Two processes, one binary:
//!
//! - `uropay menubar` — the menu-bar item next to the input-source indicator. No window, no
//!   Dock icon, one instance per user. It holds no secrets and touches neither the Keychain
//!   nor the network: it only spawns the settings window.
//! - `uropay menubar --window` — the settings window. It stores the wallet key, the Gemini
//!   key and the RPC endpoint through the same library calls the CLI uses
//!   (`uropay_signer::wallet::import`, `KeychainStore::store`, `Config::save`). It never reads
//!   a key back and never signs: operations go through `flow` (ADR 0011, "one door").
//!
//! - `uropay menubar --overlay` — the «Слушаю» panel. The menu-bar item keeps a
//!   `voice-listener` in wake mode and starts this panel when it hears «Уро» (ADR 0017). The
//!   panel records the command, shows the card and sends through `flow` after a click and
//!   Touch ID.
//!
//! The window is a short-lived process on purpose: whatever egui or the clipboard layer copied
//! while a secret was typed is gone when the window closes.
//!
//! Both run before the async runtime is created: AppKit wants the main thread, and nothing
//! here is async.

mod float;
mod icon;
mod overlay;
mod text;
mod theme;
mod tray;
mod usd;
pub(crate) mod wake;
mod window;

use std::path::Path;

use crate::cli::MenubarArgs;

/// Whether `exe` is `<Name>.app/Contents/MacOS/<binary>`, i.e. UroPay runs as an app bundle.
#[must_use]
pub fn is_app_bundle_executable(exe: &Path) -> bool {
    let Some(macos) = exe.parent() else {
        return false;
    };
    let Some(contents) = macos.parent() else {
        return false;
    };
    let Some(bundle) = contents.parent() else {
        return false;
    };
    macos.file_name().is_some_and(|name| name == "MacOS")
        && contents.file_name().is_some_and(|name| name == "Contents")
        && bundle
            .extension()
            .is_some_and(|extension| extension == "app")
}

/// Runs `uropay menubar`.
///
/// # Errors
///
/// A message when the event loop or the window cannot start. It is built from error kinds and
/// library messages, never from a secret.
pub fn run(args: &MenubarArgs) -> Result<(), String> {
    if args.window {
        window::run()
    } else if args.overlay {
        overlay::run()
    } else {
        tray::run()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::path::Path;

    use super::is_app_bundle_executable;

    #[test]
    fn only_a_bundle_executable_starts_the_menu_bar_by_itself() {
        assert!(is_app_bundle_executable(Path::new(
            "/Applications/UroPay.app/Contents/MacOS/uropay"
        )));
        for path in [
            "/Users/me/hakaton/target/release/uropay",
            "/usr/local/bin/uropay",
            "/Applications/UroPay/Contents/MacOS/uropay",
            "/Applications/UroPay.app/Contents/Resources/uropay",
            "uropay",
        ] {
            assert!(!is_app_bundle_executable(Path::new(path)), "{path}");
        }
    }
}
