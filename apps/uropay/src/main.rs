//! UroPay entry point.
//!
//! The binary stays thin: it sets up logging, parses arguments and hands control to the
//! library. No secrets live here: read-only commands (`check`, `balance`, `plan`, `quote`)
//! never touch the key, and the sending path (`send`, `swap`) goes through [`flow`], which
//! shows the card, asks for the confirmation word, takes the wallet lock and only then
//! reads the key via macOS Touch ID.
//!
//! There is no shortcut around that path: no flag, no environment variable and no second
//! command signs or sends (см. `AGENTS.md`, раздел 3).
//!
//! Errors are reported by kind, with a stable exit code (see
//! [`uropay_core::Error::exit_code`]) so a demo script or a menu-bar supervisor can
//! tell a security stop from a network hiccup without parsing text.

mod app;
mod apple_speech;
mod cli;
mod contacts;
mod flow;
mod gemini_key;
mod i18n;
mod intent;
mod logging;
mod macos_contacts;
mod menubar;
mod portfolio;
mod settings;
mod sound;
mod speak;
mod tokens;
mod voice;
mod wallet_cmd;

use std::process::ExitCode;

use clap::Parser;
use uropay_chain::ChainClient;
use uropay_core::config;
use uropay_core::plan::{plan_transfer, ChainSnapshot};
use uropay_core::{Config, Recipient, Result, Token, TokenAmount, TransferAction};
use uropay_signer::StateFile;
use uropay_uniswap::{best_quote, min_amount_out};

use crate::cli::{Cli, Command, PlanArgs, QuoteArgs, SendArgs, SwapArgs};

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    logging::init();

    // Opened as UroPay.app (Finder, Dock, login item): there are no arguments, and the app
    // is the menu-bar item. From a terminal, `uropay` without a command still prints the
    // configuration.
    if cli.command.is_none()
        && std::env::current_exe()
            .map(|exe| menubar::is_app_bundle_executable(&exe))
            .unwrap_or(false)
    {
        cli.command = Some(Command::Menubar(cli::MenubarArgs {
            window: false,
            overlay: false,
        }));
    }

    // AppKit needs the main thread and nothing in the menu bar is async: run it before, and
    // instead of, the runtime.
    if let Some(Command::Menubar(args)) = &cli.command {
        return match menubar::run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("uropay: menubar: {message}");
                ExitCode::from(1)
            }
        };
    }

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
            // The language is the user's setting; an unreadable config falls back to the
            // default language instead of hiding the error behind a second failure.
            let locale = config::default_path()
                .and_then(|path| Config::load_or_default(&path))
                .map(|config| config.locale)
                .unwrap_or_default();
            eprintln!("uropay: {}: {}", error.kind(), error.localized(locale));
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
        Some(Command::Send(args)) => send(&config, args).await,
        Some(Command::Intent(args)) => intent::run(&config, &args).await,
        Some(Command::Contacts(args)) => contacts::run(&config, &args),
        Some(Command::Voice(args)) => voice::run(&config, &args).await,
        Some(Command::App(args)) => app::run(&config, &args).await,
        Some(Command::Settings(args)) => settings::run(&config, &args),
        Some(Command::Portfolio(args)) => portfolio::run(&config, &args),
        Some(Command::Wallet(args)) => wallet_cmd::run(&args),
        Some(Command::Tokens(args)) => tokens::run(&config, &args).await,
        Some(Command::Swap(args)) => swap(&config, args).await,
        // Handled in `main` before the runtime starts.
        Some(Command::Menubar(_)) => Ok(()),
    }
}

/// The user's endpoint, or the default public Sepolia node.
#[allow(clippy::unnecessary_wraps)] // kept fallible: callers treat the endpoint as configuration
fn rpc_url(config: &Config) -> Result<&str> {
    Ok(config.rpc_endpoint())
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
    i18n::say(
        config,
        &format!("Base fee: {} wei", fees.base_fee_per_gas),
        &format!("Базовая комиссия: {} wei", fees.base_fee_per_gas),
    );
    i18n::say(
        config,
        &format!("Priority fee: {} wei", fees.max_priority_fee_per_gas),
        &format!(
            "Приоритетная комиссия: {} wei",
            fees.max_priority_fee_per_gas
        ),
    );
    i18n::say(
        config,
        &format!("Max fee: {} wei", fees.max_fee_per_gas),
        &format!("Максимальная комиссия: {} wei", fees.max_fee_per_gas),
    );

    Ok(())
}

/// Reads the stored address (no key, no prompt) and prints balances and nonce.
///
/// A missing wallet is [`uropay_core::Error::KeyNotFound`], not an empty balance: "no wallet" and
/// "zero on the wallet" must not look the same.
async fn balance(config: &Config) -> Result<()> {
    let state = StateFile::default_path()?;
    let address = state.address()?;

    let client = ChainClient::connect(rpc_url(config)?).await?;
    let holdings = client.holdings(address).await?;

    i18n::say(
        config,
        &format!("Address: {address}"),
        &format!("Адрес: {address}"),
    );
    println!("ETH: {}", holdings.eth);
    println!("USDC: {}", holdings.usdc);
    i18n::say(
        config,
        &format!("Next nonce: {}", holdings.nonce),
        &format!("Следующий nonce: {}", holdings.nonce),
    );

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
        now_unix: flow::now_unix(),
        token_gas_estimate: flow::token_transfer_gas(&client, sender, recipient, amount).await,
    };

    let action = TransferAction {
        token,
        to: recipient,
        amount,
    };
    let plan = plan_transfer(action, sender, &snapshot)?;

    let labels = i18n::labels(config.locale);
    println!("{}", labels.operation_transfer);
    println!("{}{}", labels.from, plan.sender());
    println!("{}{}", labels.to, plan.recipient());
    println!("{}{}", labels.amount, plan.amount());
    println!(
        "{}{} (gas limit {})",
        labels.fee_cap,
        TokenAmount::from_base_units(Token::Eth, plan.fee_ceiling()),
        plan.gas_limit()
    );
    println!("{}{}", labels.nonce, plan.nonce());
    println!("{}{}", labels.plan_id, plan.id());
    println!("{}unix {}", labels.expires, plan.expires_at_unix());
    println!("{}{}", labels.network, plan.chain());
    println!();
    println!("{}", labels.not_signed);

    Ok(())
}

/// Quotes a swap through QuoterV2 and shows the slippage floor. Nothing is signed.
async fn quote(config: &Config, args: QuoteArgs) -> Result<()> {
    let token_in = Token::from_symbol(&args.from)?;
    let token_out = Token::from_symbol(&args.to)?;
    let amount_in = TokenAmount::parse(token_in, &args.amount)?;

    let client = ChainClient::connect(rpc_url(config)?).await?;
    let quote = best_quote(&client, token_in, token_out, amount_in).await?;
    let floor = min_amount_out(&quote, config.slippage_bps)?;

    i18n::say(
        config,
        &format!(
            "Quote: {} → {} (fee tier {}, pool {})",
            quote.amount_in(),
            quote.amount_out(),
            quote.fee_tier(),
            quote.pool()
        ),
        &format!(
            "Котировка: {} → {} (fee tier {}, пул {})",
            quote.amount_in(),
            quote.amount_out(),
            quote.fee_tier(),
            quote.pool()
        ),
    );
    i18n::say(
        config,
        &format!("amountOutMinimum at {} bps: {floor}", config.slippage_bps),
        &format!("Минимум на выходе при {} bps: {floor}", config.slippage_bps),
    );
    i18n::say(
        config,
        "Read-only: nothing is signed or sent.",
        "Только чтение: ничего не подписано и не отправлено.",
    );

    Ok(())
}

/// Sends a transfer through the authorized path: card, confirmation, Touch ID, receipt.
async fn send(config: &Config, args: SendArgs) -> Result<()> {
    let outcome = flow::send_transfer(
        config,
        args.to.as_deref(),
        args.ens.as_deref(),
        &args.amount,
        &args.token,
    )
    .await?;
    report(config, outcome);
    Ok(())
}

/// Swaps through the same authorized path.
async fn swap(config: &Config, args: SwapArgs) -> Result<()> {
    let outcome = flow::send_swap(config, &args.amount, &args.from, &args.to).await?;
    report(config, outcome);
    Ok(())
}

fn report(config: &Config, outcome: flow::Outcome) {
    let labels = i18n::labels(config.locale);
    match outcome {
        flow::Outcome::Confirmed { hash, block_number } => {
            println!("{}{block_number}.", labels.confirmed);
            println!("{}{hash}", labels.hash);
            println!("{}{hash}", labels.explorer);
        }
        flow::Outcome::Pending { hash } => {
            println!("{}", labels.pending);
            println!("{}{hash}", labels.hash);
            i18n::say(
                config,
                "Status is unknown; nothing was retried. Check this hash before anything else.",
                "Статус неизвестен; повторов не было. Сначала проверьте этот хеш.",
            );
        }
    }
}

fn print_summary(config: &Config) {
    println!(
        "{} {} — local voice DeFi agent. Sepolia only.",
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
        "Swap limits: per swap {} / per day {}",
        config.swap_limits.per_payment, config.swap_limits.daily
    );
    println!(
        "RPC: {}",
        if config.rpc_url.is_some() {
            "configured"
        } else {
            "default (PublicNode, public Sepolia node)"
        }
    );
    println!(
        "Read-only: `check`, `balance`, `plan`, `quote`, `intent`, `contacts`, `settings`.\n\
         Sending: `send`, `swap`, `voice` (plan only), `app` (card + Touch ID + receipt).\n\
         Menu bar: `menubar` (settings and keys window; stores keys, never signs)."
    );
}
