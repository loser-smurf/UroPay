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
use uropay_core::{Config, Error, Locale, Result, SpeechLanguage, UsdCents};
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
        if config::rpc_url_is_explorer(url) {
            return Err(Error::RpcNotJsonRpc);
        }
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
    if let Some(cents) = args.swap_cents {
        config.swap_limits.per_payment = UsdCents::from_cents(cents);
        changed = true;
    }
    if let Some(cents) = args.swap_daily_cents {
        config.swap_limits.daily = UsdCents::from_cents(cents);
        changed = true;
    }
    if let Some(locale) = &args.locale {
        config.locale = parse_locale(locale)?;
        changed = true;
    }
    if let Some(language) = &args.speech_language {
        config.speech_language = parse_speech_language(language)?;
        changed = true;
    }
    if let Some(device) = &args.voice_device {
        let device = device.trim();
        if device.is_empty() || device.len() > 128 || device.chars().any(char::is_control) {
            return Err(Error::SettingInvalid {
                reason: "the microphone name is empty or too long",
            });
        }
        config.voice_device = Some(device.to_owned());
        changed = true;
    }
    if args.clear_voice_device {
        config.voice_device = None;
        changed = true;
    }
    if let Some(model) = &args.gemini_model {
        let model = model.trim();
        uropay_core::config::validate_model_name(model)?;
        config.gemini_model = Some(model.to_owned());
        changed = true;
    }
    if args.clear_gemini_model {
        config.gemini_model = None;
        changed = true;
    }
    if let Some(flag) = &args.voice_responses {
        config.voice_responses = parse_on_off(flag)?;
        changed = true;
    }
    if let Some(flag) = &args.sound_ducking {
        config.sound_ducking = parse_on_off(flag)?;
        changed = true;
    }

    if changed {
        config.save(&path)?;
        println!(
            "{}",
            if config.locale == Locale::Ru {
                "Настройки сохранены."
            } else {
                "Settings saved."
            }
        );
    }

    print_settings(&config);
    Ok(())
}

fn parse_on_off(text: &str) -> Result<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" => Ok(true),
        "off" | "false" | "no" => Ok(false),
        _ => Err(Error::SettingInvalid {
            reason: "expected `on` or `off`",
        }),
    }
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

fn parse_speech_language(text: &str) -> Result<SpeechLanguage> {
    match text.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(SpeechLanguage::Auto),
        "ru" => Ok(SpeechLanguage::Ru),
        "en" => Ok(SpeechLanguage::En),
        _ => Err(Error::SettingInvalid {
            reason: "the command language must be `auto`, `ru` or `en`",
        }),
    }
}

fn print_settings(config: &Config) {
    let ru = config.locale == Locale::Ru;
    println!(
        "{} {}",
        if ru { "Сеть:      " } else { "Network:   " },
        config.chain
    );
    println!(
        "{} {:?}",
        if ru { "Язык:      " } else { "Locale:    " },
        config.locale
    );
    println!(
        "{}{} bps",
        if ru {
            "Проскальзывание: "
        } else {
            "Slippage:  "
        },
        config.slippage_bps
    );
    if ru {
        println!(
            "Лимиты:    за платёж {} / в сутки {}",
            config.limits.per_payment, config.limits.daily
        );
        println!(
            "Обмены:    за обмен {} / в сутки {}",
            config.swap_limits.per_payment, config.swap_limits.daily
        );
    } else {
        println!(
            "Limits:    per payment {} / per day {}",
            config.limits.per_payment, config.limits.daily
        );
        println!(
            "Swaps:     per swap {} / per day {}",
            config.swap_limits.per_payment, config.swap_limits.daily
        );
    }
    // Never the endpoint itself: it may carry a key in the path.
    println!(
        "RPC:       {}",
        match (config.rpc_url.is_some(), ru) {
            (true, true) => "настроен",
            (true, false) => "configured",
            (false, true) => "по умолчанию (PublicNode, публичный узел Sepolia)",
            (false, false) => "default (PublicNode, public Sepolia node)",
        }
    );
    println!(
        "{}{}",
        if ru {
            "Микрофон:  "
        } else {
            "Microphone: "
        },
        config.voice_device.as_deref().unwrap_or(if ru {
            "по умолчанию"
        } else {
            "default"
        })
    );
    println!(
        "{}{}",
        if ru { "Речь:      " } else { "Speech:    " },
        crate::menubar::wake::speech_model_names(config.speech_language).join(", ")
    );
    println!(
        "Gemini:    {}",
        config
            .gemini_model
            .as_deref()
            .unwrap_or(uropay_intent::DEFAULT_MODEL)
    );
    println!(
        "{}{}",
        if ru {
            "Голосовые ответы: "
        } else {
            "Voice answers: "
        },
        match (config.voice_responses, ru) {
            (true, true) => "вкл",
            (true, false) => "on",
            (false, true) => "выкл",
            (false, false) => "off",
        }
    );
    println!(
        "{}{}",
        if ru {
            "Приглушение звука: "
        } else {
            "Sound ducking: "
        },
        match (config.sound_ducking, ru) {
            (true, true) => "вкл",
            (true, false) => "on",
            (false, true) => "выкл",
            (false, false) => "off",
        }
    );

    match StateFile::default_path().and_then(|state| state.address()) {
        Ok(address) => println!(
            "{}{address}",
            if ru {
                "Кошелёк:   "
            } else {
                "Wallet:    "
            }
        ),
        Err(_) => println!(
            "{}",
            if ru {
                "Кошелёк:   не импортирован"
            } else {
                "Wallet:    not imported"
            }
        ),
    }

    // `exists` does not read the key and raises no prompt.
    let keychain = MacKeychain::new();
    // The wallet item is behind Touch ID and is not looked up here: its presence is the
    // imported address in the state file.
    let wallet = StateFile::default_path()
        .and_then(|state| state.address())
        .is_ok();
    let gemini = keychain.exists(Item::GEMINI_KEY).unwrap_or(false);
    if ru {
        println!(
            "Keychain:  кошелёк {}, Gemini {}",
            if wallet { "есть" } else { "нет" },
            if gemini { "есть" } else { "нет" }
        );
    } else {
        println!(
            "Keychain:  wallet {}, Gemini {}",
            if wallet { "present" } else { "missing" },
            if gemini { "present" } else { "missing" }
        );
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{parse_locale, parse_on_off};
    use uropay_core::Locale;

    #[test]
    fn on_off_is_parsed_strictly() {
        for on in ["on", "ON", "true", " yes "] {
            assert!(parse_on_off(on).expect("on"));
        }
        for off in ["off", "False", "no"] {
            assert!(!parse_on_off(off).expect("off"));
        }
        for bad in ["", "1", "enable", "off please"] {
            assert!(parse_on_off(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_command_language_is_parsed_strictly() {
        use super::parse_speech_language;
        use uropay_core::SpeechLanguage;
        assert_eq!(
            parse_speech_language("auto").expect("auto"),
            SpeechLanguage::Auto
        );
        assert_eq!(
            parse_speech_language(" RU ").expect("ru"),
            SpeechLanguage::Ru
        );
        assert_eq!(parse_speech_language("en").expect("en"), SpeechLanguage::En);
        assert!(parse_speech_language("de").is_err());
    }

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
