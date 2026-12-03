//! `uropay settings`: the local, non-secret settings surface.
//!
//! What can be changed here: RPC endpoint, slippage, daily and per-payment limits, locale.
//! What cannot: the wallet key and the Gemini key. Both live only in the Keychain, and this
//! command only reports whether they are present (`exists`, which does not read them and
//! raises no Touch ID prompt).
//!
//! A keyed RPC endpoint is a secret: it is written with mode `0600` and never printed back.
//! Microphone and contacts settings are P1.

use uropay_core::config;
use uropay_core::{Config, Error, Locale, Result, UsdCents};
use uropay_signer::macos::MacKeychain;
use uropay_signer::{Item, KeychainStore, StateFile};

use crate::cli::SettingsArgs;

/// Runs `uropay settings`.
///
/// # Errors
///
/// [`Error::InvalidRpcUrl`] / [`Error::UnsupportedConfigVersion`] and the rest of the
/// configuration contract when a new value is not acceptable.
pub fn run(_config: &Config, args: &SettingsArgs) -> Result<()> {
    let path = config::default_path()?;
    let mut config = Config::load_or_default(&path)?;
    let mut changed = false;

    if let Some(url) = &args.rpc_url {
        config.rpc_url = Some(url.clone());
        changed = true;
    }
    if args.clear_rpc {
        config.rpc_url = None;
        changed = true;
    }
    if let Some(bps) = args.slippage_bps {
        config.slippage_bps = bps;
        changed = true;
    }
    if let Some(cents) = args.per_payment_cents {
        config.limits.per_payment = UsdCents::from_cents(cents);
        changed = true;
    }
    if let Some(cents) = args.daily_cents {
        config.limits.daily = UsdCents::from_cents(cents);
        changed = true;
    }
    if let Some(locale) = &args.locale {
        config.locale = parse_locale(locale)?;
        changed = true;
    }

    if changed {
        config.save(&path)?;
        println!("Settings saved.");
    }

    print_settings(&config);
    Ok(())
}

fn parse_locale(text: &str) -> Result<Locale> {
    match text.trim().to_ascii_lowercase().as_str() {
        "en" => Ok(Locale::En),
        "ru" => Ok(Locale::Ru),
        _ => Err(Error::SettingInvalid {
            reason: "locale must be `en` or `ru`",
        }),
    }
}

fn print_settings(config: &Config) {
    println!("Network:   {}", config.chain);
    println!("Locale:    {:?}", config.locale);
    println!("Slippage:  {} bps", config.slippage_bps);
    println!(
        "Limits:    per payment {} / per day {}",
        config.limits.per_payment, config.limits.daily
    );
    // Never the endpoint itself: it may carry a key in the path.
    println!(
        "RPC:       {}",
        if config.rpc_url.is_some() {
            "configured"
        } else {
            "not configured"
        }
    );

    match StateFile::default_path().and_then(|state| state.address()) {
        Ok(address) => println!("Wallet:    {address}"),
        Err(_) => println!("Wallet:    not imported"),
    }

    // `exists` does not read the key and raises no prompt.
    let keychain = MacKeychain::new();
    let wallet = keychain.exists(Item::WALLET).unwrap_or(false);
    let gemini = keychain.exists(Item::GEMINI_KEY).unwrap_or(false);
    println!(
        "Keychain:  wallet {}, Gemini {}",
        if wallet { "present" } else { "missing" },
        if gemini { "present" } else { "missing" }
    );
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::parse_locale;
    use uropay_core::Locale;

    #[test]
    fn locale_is_parsed_strictly() {
        assert_eq!(parse_locale("en").expect("en"), Locale::En);
        assert_eq!(parse_locale("RU").expect("ru"), Locale::Ru);
        for bad in ["", "fr", "En-US", "ru "] {
            let result = parse_locale(bad);
            if bad.trim().eq_ignore_ascii_case("ru") {
                assert!(result.is_ok());
            } else {
                assert!(result.is_err(), "{bad}");
            }
        }
    }
}
