//! UroPay entry point.
//!
//! The binary stays thin: it sets up logging, parses arguments and hands control to the
//! library. No signing and no secrets live here; the only network calls it makes go
//! through the read-only [`uropay_chain`] client, and the only wallet data it reads is
//! the public address from the state file.
//!
//! Nothing in this file can sign or send: `balance` and `check` are read-only, and the
//! key stays behind [`uropay_signer`]'s interface. A future sending command must reuse
//! the plan + Touch ID path, not add a shortcut here (см. `AGENTS.md`, раздел 3).
//!
//! Errors are reported by kind, with a stable exit code (see
//! [`uropay_core::Error::exit_code`]) so a demo script or a menu-bar supervisor can
//! tell a security stop from a network hiccup without parsing text.

mod cli;
mod logging;

use std::process::ExitCode;

use clap::Parser;
use uropay_chain::ChainClient;
use uropay_core::config;
use uropay_core::plan::{plan_transfer, ChainSnapshot};
use uropay_core::{Config, Error, Recipient, Result, Token, TokenAmount, TransferAction};
use uropay_signer::StateFile;
use uropay_uniswap::{min_amount_out, quote_exact_input_single, FEE_TIER};

use crate::cli::{Cli, Command, PlanArgs, QuoteArgs};

fn main() -> ExitCode {
    let cli = Cli::parse();
    logging::init();

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            eprintln!("uropay: system error: cannot start the async runtime");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(run(cli)) {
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

async fn run(cli: Cli) -> Result<()> {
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

    match cli.command {
        None => {
            print_summary(&config);
            Ok(())
        }
        Some(Command::Check) => check(&config).await,
        Some(Command::Balance) => balance(&config).await,
        Some(Command::Plan(args)) => plan(&config, args).await,
        Some(Command::Quote(args)) => quote(&config, args).await,
    }
}

/// The endpoint, or a configuration error that says exactly what is missing.
fn rpc_url(config: &Config) -> Result<&str> {
    config.rpc_url.as_deref().ok_or(Error::RpcNotConfigured)
}

/// Connects and re-reads the chain ID, then prints the EIP-1559 fee parameters.
async fn check(config: &Config) -> Result<()> {
    let client = ChainClient::connect(rpc_url(config)?).await?;
    println!(
        "RPC reachable; chain id {} ({})",
        client.chain().get(),
        client.chain()
    );

    let fees = client.fees().await?;
    println!("Base fee: {} wei", fees.base_fee_per_gas);
    println!("Priority fee: {} wei", fees.max_priority_fee_per_gas);
    println!("Max fee: {} wei", fees.max_fee_per_gas);

    Ok(())
}

/// Reads the stored address (no key, no prompt) and prints balances and nonce.
///
/// A missing wallet is [`Error::KeyNotFound`], not an empty balance: "no wallet" and
/// "zero on the wallet" must not look the same.
async fn balance(config: &Config) -> Result<()> {
    let state = StateFile::default_path()?;
    let address = state.address()?;

    let client = ChainClient::connect(rpc_url(config)?).await?;
    let holdings = client.holdings(address).await?;

    println!("Address: {address}");
    println!("ETH: {}", holdings.eth);
    println!("USDC: {}", holdings.usdc);
    println!("Next nonce: {}", holdings.nonce);

    Ok(())
}

/// Builds a transfer plan for the user to review. Nothing is signed or sent.
///
/// Reads the sender from the state file and the chain context from Sepolia; the key is
/// not touched, so no Touch ID prompt appears. Signing is stage 4 and comes only after
/// the plan is shown and confirmed.
async fn plan(config: &Config, args: PlanArgs) -> Result<()> {
    let token = Token::from_symbol(&args.token)?;
    let recipient: Recipient = args.to.parse()?;
    let amount = TokenAmount::parse(token, &args.amount)?;

    let state = StateFile::default_path()?;
    let sender = state.address()?;

    let client = ChainClient::connect(rpc_url(config)?).await?;
    let holdings = client.holdings(sender).await?;
    let fees = client.fees().await?;

    let balance = if token.is_native() {
        holdings.eth
    } else {
        holdings.usdc
    };

    let snapshot = ChainSnapshot {
        chain: client.chain(),
        balance,
        eth_balance: holdings.eth,
        nonce: holdings.nonce,
        max_fee_per_gas: fees.max_fee_per_gas,
        max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
    };

    let action = TransferAction {
        token,
        to: recipient,
        amount,
    };
    let plan = plan_transfer(action, sender, &snapshot)?;

    println!("{plan}");
    println!("Gas limit: {}", plan.gas_limit());
    println!("Not signed and not sent: authorization and sending are stage 4.");

    Ok(())
}

/// Quotes a swap through QuoterV2 and shows the slippage floor. Nothing is signed.
async fn quote(config: &Config, args: QuoteArgs) -> Result<()> {
    let token_in = Token::from_symbol(&args.from)?;
    let token_out = Token::from_symbol(&args.to)?;
    let amount_in = TokenAmount::parse(token_in, &args.amount)?;

    let client = ChainClient::connect(rpc_url(config)?).await?;
    let quote = quote_exact_input_single(&client, token_in, token_out, amount_in, FEE_TIER).await?;
    let floor = min_amount_out(&quote, config.slippage_bps)?;

    println!(
        "Quote: {} → {} (fee tier {}, pool {})",
        quote.amount_in(),
        quote.amount_out(),
        quote.fee_tier(),
        quote.pool()
    );
    println!("amountOutMinimum at {} bps: {floor}", config.slippage_bps);
    println!("Read-only: nothing is signed or sent.");

    Ok(())
}

fn print_summary(config: &Config) {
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
    println!(
        "Read-only: `uropay check` verifies the endpoint, `uropay balance` reads balances, \
         `uropay plan` builds a transfer plan, `uropay quote` prices a swap."
    );
    println!("Wallet, voice and transactions are not wired up yet.");
}
