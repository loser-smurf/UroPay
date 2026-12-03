//! UroPay entry point.
//!
//! The binary stays thin: it sets up logging, parses arguments and hands control to
//! the library. No signing, no network calls and no secrets live here.
//!
//! Errors are reported by kind, with a stable exit code (see
//! [`uropay_core::Error::exit_code`]) so a demo script or a menu-bar supervisor can
//! tell a security stop from a network hiccup without parsing text.

mod cli;
mod logging;

use std::process::ExitCode;

use clap::Parser;
use uropay_core::config;
use uropay_core::{Config, Error};

fn main() -> ExitCode {
    let _cli = cli::Cli::parse();
    logging::init();

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(
                kind = error.kind().as_str(),
                error = %error,
                "uropay failed"
            );
            eprintln!("uropay: {} error: {error}", error.kind());
            ExitCode::from(error.exit_code())
        }
    }
}

fn run() -> Result<(), Error> {
    let path = config::default_path()?;
    let config = Config::load_or_default(&path)?;
    tracing::debug!(path = %path.display(), "configuration file resolved");

    // Field by field, never `{:?}` on the whole config: a keyed RPC endpoint must not
    // reach a log line, and limits are the user's business.
    tracing::info!(
        chain = %config.chain,
        locale = ?config.locale,
        slippage_bps = config.slippage_bps,
        rpc_configured = config.rpc_url.is_some(),
        "configuration loaded"
    );

    println!(
        "{} {} — bootstrap build.",
        uropay_core::NAME,
        env!("CARGO_PKG_VERSION")
    );
    println!("Network: {}", config.chain);
    println!("Slippage: {} bps", config.slippage_bps);
    println!(
        "Limits: per payment {} / per day {}",
        config.limits.per_payment, config.limits.daily
    );
    println!(
        "RPC: {}",
        if config.rpc_url.is_some() {
            "configured"
        } else {
            "not configured"
        }
    );
    println!("Wallet, voice and transactions are not wired up yet.");

    Ok(())
}
