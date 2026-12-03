//! Logging setup.
//!
//! One filter, one place: `RUST_LOG` when set, otherwise a sane default. Logs go to
//! stderr so that stdout stays a clean channel for CLI output and, later, for IPC.
//!
//! # What may be logged
//!
//! - error kind and message (errors are safe by construction, see `uropay_core::error`);
//! - chain id, symbol tickers, plan ids, transaction hashes, statuses;
//! - timings and sizes.
//!
//! # What must never be logged
//!
//! - private keys, seed phrases, Gemini API keys, keyed RPC endpoints;
//! - wallet addresses and contact names or addresses;
//! - audio, transcripts and anything else the user said;
//! - raw text received from an RPC node or a model without
//!   `uropay_core::redact::ExternalText`.
//!
//! Those rules are why the config is logged field by field rather than with `Debug`:
//! a derived `Debug` would happily print a URL with a key in it.

use tracing_subscriber::EnvFilter;

/// Default filter: quiet dependencies, useful detail from UroPay itself.
pub const DEFAULT_FILTER: &str = "info,uropay=debug,uropay_core=debug";

/// Installs the global subscriber.
///
/// Safe to call once; a second call is a no-op rather than a panic, which keeps tests
/// and future restarts simple.
pub fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .compact()
        .try_init();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use tracing_subscriber::EnvFilter;

    use super::{init, DEFAULT_FILTER};

    #[test]
    fn default_filter_is_valid() {
        assert!(
            EnvFilter::try_new(DEFAULT_FILTER).is_ok(),
            "a broken default filter would silently disable logging"
        );
    }

    #[test]
    fn init_is_idempotent() {
        init();
        init();
    }
}
