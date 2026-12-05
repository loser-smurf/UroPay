//! `uropay portfolio`: the cached balance, shown before and regardless of the network.
//!
//! The order is the whole point (stage 9.1): print the last known snapshot immediately,
//! with its age and a stale marker, then (with `--refresh`) start the network read on a
//! background thread and print the new value when it arrives. A failed refresh prints the
//! error and leaves the cached value in place; it never turns a known balance into "unknown".

use std::path::PathBuf;
use std::time::Duration;

use uropay_core::{config, Config, Error, Locale, Result};
use uropay_portfolio::{view, CacheStore, Snapshot, View, CACHE_FILE, STALE_AFTER};
use uropay_signer::StateFile;

use crate::cli::PortfolioArgs;

fn say(config: &Config, en: &str, ru: &str) {
    if config.locale == Locale::Ru {
        println!("{ru}");
    } else {
        println!("{en}");
    }
}

fn age_text(config: &Config, age_secs: u64) -> String {
    let minutes = age_secs / 60;
    let seconds = age_secs % 60;
    match config.locale {
        Locale::En => {
            if age_secs < 60 {
                format!("updated {age_secs} s ago")
            } else {
                format!("updated {minutes} min {seconds} s ago")
            }
        }
        Locale::Ru => {
            if age_secs < 60 {
                format!("обновлено {age_secs} с назад")
            } else {
                format!("обновлено {minutes} мин {seconds} с назад")
            }
        }
    }
}

/// Prints one snapshot with its age; nothing here talks to the network.
pub fn print_view(config: &Config, view: &View) {
    let Some(snapshot) = view.snapshot else {
        say(
            config,
            "No cached balances yet. Run `uropay portfolio --refresh`.",
            "Кеша балансов ещё нет. Запустите `uropay portfolio --refresh`.",
        );
        return;
    };

    println!("Address: {}", snapshot.address);
    println!("ETH: {}", snapshot.eth_amount());
    println!("USDC: {}", snapshot.usdc_amount());
    println!("Nonce: {}", snapshot.nonce);

    let age = view.age_secs.unwrap_or(u64::MAX);
    let stale = view.is_stale(STALE_AFTER);
    let marker = match (config.locale, stale) {
        (Locale::En, true) => " (stale)",
        (Locale::En, false) => "",
        (Locale::Ru, true) => " (устарело)",
        (Locale::Ru, false) => "",
    };
    say(
        config,
        &format!("{}{marker}", age_text(config, age)),
        &format!("{}{marker}", age_text(config, age)),
    );
}

/// Balances as lines for the voice overlay: the cached snapshot, or one fresh read when
/// there is none yet (then cached). Nothing is printed.
///
/// # Errors
///
/// State-file, cache and RPC errors.
pub async fn balance_lines(config: &Config) -> Result<Vec<String>> {
    let store = CacheStore::at(config::default_data_dir()?.join(CACHE_FILE));
    let mut current = view(&store, uropay_portfolio::now_unix())?;
    if current.snapshot.is_none() {
        let address = StateFile::default_path()?.address()?;
        let snapshot = uropay_portfolio::fetch(config, address).await?;
        store.save(snapshot)?;
        current = View {
            snapshot: Some(snapshot),
            age_secs: Some(0),
        };
    }
    let Some(snapshot) = current.snapshot else {
        return Ok(Vec::new());
    };
    let mut age = age_text(config, current.age_secs.unwrap_or(u64::MAX));
    if current.is_stale(STALE_AFTER) {
        age.push_str(if config.locale == Locale::Ru {
            " (устарело)"
        } else {
            " (stale)"
        });
    }
    Ok(vec![
        format!("ETH: {}", snapshot.eth_amount()),
        format!("USDC: {}", snapshot.usdc_amount()),
        age,
    ])
}

/// Refreshes the cache and prints the new snapshot, keeping the old one on failure.
///
/// # Errors
///
/// The refresh error. The cache file is untouched when the refresh fails.
pub fn refresh_and_print(config: &Config, store: &CacheStore) -> Result<Snapshot> {
    let address = StateFile::default_path()?.address()?;
    say(
        config,
        "Refreshing balances in the background…",
        "Обновляю балансы в фоне…",
    );

    let receiver = uropay_portfolio::refresh_in_background(config.clone(), address, store.clone());
    match receiver.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(snapshot)) => {
            say(config, "Balances updated.", "Балансы обновлены.");
            let view = View {
                snapshot: Some(snapshot),
                age_secs: Some(0),
            };
            print_view(config, &view);
            Ok(snapshot)
        }
        Ok(Err(error)) => {
            say(
                config,
                "Refresh failed; the last known balances are still shown.",
                "Обновление не удалось; показаны последние известные балансы.",
            );
            Err(error)
        }
        Err(_) => Err(Error::RpcUnavailable),
    }
}

/// Runs `uropay portfolio`.
///
/// # Errors
///
/// [`Error::RpcNotConfigured`] / [`Error::KeyNotFound`] when `--refresh` needs them; a
/// cache read error is a real error, not an empty portfolio.
pub fn run(config: &Config, args: &PortfolioArgs) -> Result<()> {
    let store = store_for(args)?;
    let current = view(&store, uropay_portfolio::now_unix())?;
    print_view(config, &current);

    if args.refresh {
        refresh_and_print(config, &store)?;
    }
    Ok(())
}

/// The cache store for this invocation.
pub fn store_for(args: &PortfolioArgs) -> Result<CacheStore> {
    if let Some(path) = &args.cache {
        return Ok(CacheStore::at(PathBuf::from(path)));
    }
    Ok(CacheStore::at(config::default_data_dir()?.join(CACHE_FILE)))
}

/// Shows the cached portfolio for a voice command; fetches once when nothing is cached.
///
/// # Errors
///
/// The fetch errors when there is no cache to fall back to.
pub async fn show_for_voice(config: &Config) -> Result<()> {
    let store = CacheStore::at(config::default_data_dir()?.join(CACHE_FILE));
    let current = view(&store, uropay_portfolio::now_unix())?;
    if current.snapshot.is_some() {
        print_view(config, &current);
        return Ok(());
    }

    let address = StateFile::default_path()?.address()?;
    let snapshot = uropay_portfolio::fetch(config, address).await?;
    store.save(snapshot)?;
    print_view(
        config,
        &View {
            snapshot: Some(snapshot),
            age_secs: Some(0),
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::age_text;
    use uropay_core::{ChainId, Config, Limits, Locale};

    fn config(locale: Locale) -> Config {
        Config {
            chain: ChainId::SEPOLIA,
            locale,
            slippage_bps: 100,
            limits: Limits::default(),
            swap_limits: Limits::swap_default(),
            rpc_url: None,
            voice_device: None,
            voice_responses: true,
            sound_ducking: true,
            gemini_model: None,
            speech_language: uropay_core::SpeechLanguage::Auto,
        }
    }

    #[test]
    fn age_is_said_in_the_interface_language() {
        assert_eq!(age_text(&config(Locale::En), 42), "updated 42 s ago");
        assert_eq!(age_text(&config(Locale::En), 125), "updated 2 min 5 s ago");
        assert_eq!(age_text(&config(Locale::Ru), 42), "обновлено 42 с назад");
        assert_eq!(
            age_text(&config(Locale::Ru), 125),
            "обновлено 2 мин 5 с назад"
        );
    }
}
