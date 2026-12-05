//! Command line surface of `uropay`.
//!
//! Two read-only commands exist so far, and neither of them can move funds:
//!
//! - [`Command::Check`] connects to the configured RPC endpoint and re-reads
//!   `eth_chainId`, so a node that is not Sepolia stops the program before anything else;
//! - [`Command::Balance`] prints the balances and nonce of the stored wallet.
//!
//! Both read only the public address from the state file: no key is loaded, no Touch ID
//! prompt is raised, and there is no code path here that signs or sends. When sending
//! arrives (stage 4.6) it must go through the same plan + Touch ID path as the app, never
//! through an extra CLI shortcut.

use clap::{Args, Parser, Subcommand};

/// UroPay command line.
#[derive(Debug, Parser)]
#[command(
    name = "uropay",
    version,
    about = "Local voice DeFi agent. Ethereum Sepolia only.",
    long_about = "UroPay turns one spoken command into one reviewed transaction on Ethereum Sepolia.\n\
                  You speak, Gemini produces an intent, Rust validates it, you confirm with Touch ID."
)]
pub struct Cli {
    /// What to do. Without a command, `uropay` prints the loaded configuration.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Read-only commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Verifies that the RPC endpoint answers and that it is Ethereum Sepolia.
    Check,
    /// Prints ETH and USDC balances and the next nonce of the stored wallet.
    ///
    /// Reads the public address from the state file; the key is not touched.
    Balance,
    /// Builds a transfer plan for review. Does not sign and does not send.
    ///
    /// Reads balances, nonce and EIP-1559 fees from Sepolia and refuses the plan if the
    /// amount, the token balance or the ETH for gas do not add up.
    Plan(PlanArgs),
    /// Quotes an ETH/USDC swap through QuoterV2. Does not sign and does not send.
    Quote(QuoteArgs),
    /// Sends USDC or ETH after the card and Touch ID. This one does send.
    Send(SendArgs),
    /// Swaps ETH/USDC after the card and Touch ID. This one does send.
    Swap(SwapArgs),
    /// Turns one spoken command into a checked plan. Does not sign and does not send.
    Intent(IntentArgs),
    /// Manages the local address book (`contacts.json`).
    Contacts(ContactsArgs),
    /// Records one spoken command and turns it into a checked plan.
    ///
    /// Spawns `voice-listener`, sends `start`, receives bounded audio and validates it.
    /// Does not sign and does not send.
    Voice(VoiceArgs),
    /// The operation shell: listens, shows the card, confirms with Touch ID, sends.
    App(AppArgs),
    /// Shows and updates the wallet, Gemini and limits settings.
    Settings(SettingsArgs),
    /// Shows the cached ETH/USDC portfolio; `--refresh` updates it in the background.
    Portfolio(PortfolioArgs),
    /// Imports a wallet from a BIP-39 phrase. The phrase is read from stdin and not stored.
    Wallet(WalletArgs),
    /// Lists, adds and removes custom tokens. Adding verifies the contract on Sepolia.
    Tokens(TokensArgs),
    /// Puts UroPay in the menu bar; its menu opens the settings and keys window.
    ///
    /// The window stores keys in the Keychain and saves settings. It does not sign or send.
    Menubar(MenubarArgs),
}

/// Arguments of `uropay menubar`.
#[derive(Debug, Args)]
pub struct MenubarArgs {
    /// Opens the settings window instead of the menu-bar item (used by the menu itself).
    #[arg(long, hide = true)]
    pub window: bool,
    /// Opens the «Слушаю» panel after the wake word (started by the menu-bar item itself).
    #[arg(long, hide = true, conflicts_with = "window")]
    pub overlay: bool,
}

/// Arguments of `uropay send`.
#[derive(Debug, Args)]
pub struct SendArgs {
    /// Recipient address with a valid EIP-55 checksum. Required unless `--ens` is given.
    #[arg(long, conflicts_with = "ens")]
    pub to: Option<String>,
    /// Recipient ENS name; resolved locally and checked again before signing.
    #[arg(long, conflicts_with = "to")]
    pub ens: Option<String>,
    /// Amount in whole tokens, e.g. `10` or `1.5`.
    #[arg(long)]
    pub amount: String,
    /// Token to send: `USDC` (default) or `ETH`.
    #[arg(long, default_value = "usdc")]
    pub token: String,
}

/// Arguments of `uropay swap`.
#[derive(Debug, Args)]
pub struct SwapArgs {
    /// Exact amount sold, in whole tokens.
    #[arg(long)]
    pub amount: String,
    /// Token sold: `ETH` (default) or `USDC`.
    #[arg(long, default_value = "eth")]
    pub from: String,
    /// Token bought: `USDC` (default) or `ETH`.
    #[arg(long, default_value = "usdc")]
    pub to: String,
}

/// Arguments of `uropay intent`.
#[derive(Debug, Args)]
pub struct IntentArgs {
    /// 16-bit PCM WAV file with exactly one spoken command. Recognized on this Mac; only
    /// its text goes to Gemini.
    #[arg(long, conflicts_with_all = ["response", "text"])]
    pub audio: Option<String>,
    /// The command as text, as the local recognizer would give it (number words are turned
    /// into digits the same way).
    #[arg(long, conflicts_with = "response")]
    pub text: Option<String>,
    /// A saved Gemini answer, for offline checks and tests. Validated exactly the same way.
    #[arg(long, conflicts_with = "audio")]
    pub response: Option<String>,
    /// Gemini model name; the key itself never comes from here.
    #[arg(long, default_value = uropay_intent::DEFAULT_MODEL)]
    pub model: String,
    /// Address book to use instead of the default next to the config.
    #[arg(long)]
    pub contacts: Option<String>,
    /// Print only how the command was understood (one line) and stop: no RPC, no plan.
    /// Used by `scripts/eval_intent.sh` to measure recognition.
    #[arg(long)]
    pub understand_only: bool,
    /// With `--audio`: print what was recognized on this Mac (the text and the second
    /// reading) and stop. Nothing goes to Gemini.
    #[arg(long, requires = "audio")]
    pub local_only: bool,
}

/// Arguments of `uropay contacts`.
#[derive(Debug, Args)]
pub struct ContactsArgs {
    /// Name to add.
    #[arg(long)]
    pub add: Option<String>,
    /// Address for `--add`; must have a valid EIP-55 checksum.
    #[arg(long)]
    pub address: Option<String>,
    /// Print every entry.
    #[arg(long)]
    pub list: bool,
    /// Change the address of an existing contact.
    #[arg(long)]
    pub edit: Option<String>,
    /// Rename an existing contact.
    #[arg(long)]
    pub rename: Option<String>,
    /// New name for `--rename`.
    #[arg(long)]
    pub to: Option<String>,
    /// Remove a contact by name.
    #[arg(long)]
    pub remove: Option<String>,
    /// Import names and Ethereum addresses from macOS Contacts (Automation permission).
    #[arg(long)]
    pub import_macos: bool,
}

/// Arguments of `uropay voice`.
#[derive(Debug, Clone, Args)]
pub struct VoiceArgs {
    /// List input devices and exit.
    #[arg(long)]
    pub list_devices: bool,
    /// Input device name (case-insensitive substring); default is the system microphone.
    #[arg(long)]
    pub device: Option<String>,
    /// Gemini model name.
    #[arg(long, default_value = uropay_intent::DEFAULT_MODEL)]
    pub model: String,
    /// Record and report the clip length, without Gemini and without a plan.
    #[arg(long)]
    pub record_only: bool,
    /// Address book to use instead of the default next to the config.
    #[arg(long)]
    pub contacts: Option<String>,
}

/// Arguments of `uropay app`.
#[derive(Debug, Args)]
pub struct AppArgs {
    /// Gemini model name.
    #[arg(long, default_value = uropay_intent::DEFAULT_MODEL)]
    pub model: String,
    /// Input device name (case-insensitive substring); default is the system microphone.
    #[arg(long)]
    pub device: Option<String>,
    /// Address book to use instead of the default next to the config.
    #[arg(long)]
    pub contacts: Option<String>,
    /// A saved Gemini answer, for a scripted demo without microphone or network to Gemini.
    #[arg(long)]
    pub response: Option<String>,
}

/// Arguments of `uropay settings`.
#[derive(Debug, Args)]
pub struct SettingsArgs {
    /// Set the RPC endpoint (https only; a keyed URL stays here, not in the shell history).
    #[arg(long)]
    pub rpc_url: Option<String>,
    /// Remove the stored RPC endpoint.
    #[arg(long, conflicts_with = "rpc_url")]
    pub clear_rpc: bool,
    /// Set the tolerated swap slippage in basis points (1..=500).
    #[arg(long)]
    pub slippage_bps: Option<u16>,
    /// Set the per-payment limit in whole US cents.
    #[arg(long)]
    pub per_payment_cents: Option<u64>,
    /// Set the daily limit in whole US cents.
    #[arg(long)]
    pub daily_cents: Option<u64>,
    /// Set the limit for one swap in whole US cents.
    #[arg(long)]
    pub swap_cents: Option<u64>,
    /// Set the daily swap limit in whole US cents.
    #[arg(long)]
    pub swap_daily_cents: Option<u64>,
    /// Set the interface language: `en` or `ru`.
    #[arg(long)]
    pub locale: Option<String>,
    /// Language of spoken commands, which picks the local speech model: `auto`, `ru` or `en`.
    #[arg(long)]
    pub speech_language: Option<String>,
    /// Preferred microphone name (case-insensitive substring).
    #[arg(long)]
    pub voice_device: Option<String>,
    /// Forget the preferred microphone.
    #[arg(long, conflicts_with = "voice_device")]
    pub clear_voice_device: bool,
    /// Gemini model name, e.g. `gemini-3.1-flash-lite`.
    #[arg(long)]
    pub gemini_model: Option<String>,
    /// Go back to the built-in Gemini model.
    #[arg(long, conflicts_with = "gemini_model")]
    pub clear_gemini_model: bool,
    /// Speak short statuses aloud: `on` or `off`. Never amounts or addresses.
    #[arg(long)]
    pub voice_responses: Option<String>,
    /// Lower the system volume while recording: `on` or `off`.
    #[arg(long)]
    pub sound_ducking: Option<String>,
}

/// Arguments of `uropay portfolio`.
#[derive(Debug, Args)]
pub struct PortfolioArgs {
    /// Refresh from Sepolia. The cached value stays on screen while the refresh runs.
    #[arg(long)]
    pub refresh: bool,
    /// Cache file to use instead of the default next to the config.
    #[arg(long)]
    pub cache: Option<String>,
}

/// Arguments of `uropay wallet`.
#[derive(Debug, Args)]
pub struct WalletArgs {
    /// Import a wallet from a BIP-39 mnemonic read from stdin.
    #[arg(long)]
    pub import_mnemonic: bool,
    /// BIP-32 derivation path; default is the usual Ethereum account.
    #[arg(long, default_value = uropay_signer::ETH_DERIVATION_PATH)]
    pub derivation_path: String,
}

/// Arguments of `uropay tokens`.
#[derive(Debug, Args)]
pub struct TokensArgs {
    /// Contract address to add. It is checked on Sepolia before anything is stored.
    #[arg(long)]
    pub add: Option<String>,
    /// Contract address to remove.
    #[arg(long, conflicts_with = "add")]
    pub remove: Option<String>,
    /// Print the built-in and stored tokens.
    #[arg(long)]
    pub list: bool,
    /// Token file to use instead of the default next to the config.
    #[arg(long)]
    pub file: Option<String>,
}

/// Arguments of `uropay quote`.
#[derive(Debug, Args)]
pub struct QuoteArgs {
    /// Amount in whole tokens, e.g. `1` or `0.01`.
    #[arg(long)]
    pub amount: String,
    /// Token sold: `ETH` (default) or `USDC`.
    #[arg(long, default_value = "eth")]
    pub from: String,
    /// Token bought: `USDC` (default) or `ETH`.
    #[arg(long, default_value = "usdc")]
    pub to: String,
}

/// Arguments of `uropay plan`.
#[derive(Debug, Args)]
pub struct PlanArgs {
    /// Recipient address; a mixed-case address must have a valid EIP-55 checksum.
    #[arg(long)]
    pub to: String,
    /// Amount in whole tokens, e.g. `10` or `1.5`.
    #[arg(long)]
    pub amount: String,
    /// Token ticker: `USDC` (default) or `ETH`.
    #[arg(long, default_value = "usdc")]
    pub token: String,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use clap::Parser as _;

    use super::{Cli, Command};

    #[test]
    fn no_command_means_the_configuration_summary() {
        let cli = Cli::try_parse_from(["uropay"]).expect("bare invocation");
        assert!(cli.command.is_none());
    }

    #[test]
    fn check_and_balance_are_the_only_commands() {
        let check = Cli::try_parse_from(["uropay", "check"]).expect("check");
        assert!(matches!(check.command, Some(Command::Check)));

        let balance = Cli::try_parse_from(["uropay", "balance"]).expect("balance");
        assert!(matches!(balance.command, Some(Command::Balance)));
    }

    #[test]
    fn plan_takes_a_recipient_amount_and_token() {
        let cli = Cli::try_parse_from([
            "uropay",
            "plan",
            "--to",
            "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045",
            "--amount",
            "10",
            "--token",
            "eth",
        ])
        .expect("plan");

        match cli.command {
            Some(Command::Plan(args)) => {
                assert_eq!(args.amount, "10");
                assert_eq!(args.token, "eth");
            }
            other => panic!("expected a plan command, got {other:?}"),
        }
    }

    #[test]
    fn plan_defaults_to_usdc_and_requires_the_rest() {
        let cli = Cli::try_parse_from([
            "uropay",
            "plan",
            "--to",
            "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045",
            "--amount",
            "1.5",
        ])
        .expect("plan");

        match cli.command {
            Some(Command::Plan(args)) => assert_eq!(args.token, "usdc"),
            other => panic!("expected a plan command, got {other:?}"),
        }

        for missing in [
            vec!["uropay", "plan", "--amount", "10"],
            vec![
                "uropay",
                "plan",
                "--to",
                "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045",
            ],
        ] {
            assert!(
                Cli::try_parse_from(missing).is_err(),
                "both sides are required"
            );
        }
    }

    #[test]
    fn quote_takes_amount_and_both_sides() {
        let cli = Cli::try_parse_from(["uropay", "quote", "--amount", "1"]).expect("quote");
        match cli.command {
            Some(Command::Quote(args)) => {
                assert_eq!(args.amount, "1");
                assert_eq!(args.from, "eth");
                assert_eq!(args.to, "usdc");
            }
            other => panic!("expected a quote command, got {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "uropay", "quote", "--amount", "10", "--from", "usdc", "--to", "eth",
        ])
        .expect("quote");
        match cli.command {
            Some(Command::Quote(args)) => {
                assert_eq!(args.from, "usdc");
                assert_eq!(args.to, "eth");
            }
            other => panic!("expected a quote command, got {other:?}"),
        }
    }

    #[test]
    fn send_and_swap_take_their_arguments() {
        let cli = Cli::try_parse_from([
            "uropay",
            "send",
            "--to",
            "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045",
            "--amount",
            "1.5",
        ])
        .expect("send");
        match cli.command {
            Some(Command::Send(args)) => {
                assert_eq!(args.amount, "1.5");
                assert_eq!(args.token, "usdc");
            }
            other => panic!("expected send, got {other:?}"),
        }

        let cli = Cli::try_parse_from(["uropay", "swap", "--amount", "0.01"]).expect("swap");
        match cli.command {
            Some(Command::Swap(args)) => {
                assert_eq!(args.from, "eth");
                assert_eq!(args.to, "usdc");
            }
            other => panic!("expected swap, got {other:?}"),
        }
    }

    #[test]
    fn a_command_that_could_sign_does_not_exist() {
        // Страховка от «временной» команды, обходящей карточку и Touch ID.
        for name in ["send", "swap", "sign", "transfer"] {
            assert!(
                Cli::try_parse_from(["uropay", name]).is_err(),
                "{name} must not be a command"
            );
        }
    }
}
