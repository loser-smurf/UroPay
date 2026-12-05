//! `uropay app`: the operation shell the user actually talks to.
//!
//! One flow, one authorization mechanism (stage 7.1):
//!
//! 1. listen for exactly one command (Ctrl-C cancels; nothing is sent);
//! 2. Gemini's answer is validated by the strict intent parser;
//! 3. the recipient is resolved locally (address, address book or ENS);
//! 4. the **same** `flow::send_transfer` / `flow::send_swap` path prints the operation card,
//!    asks for the typed confirmation and takes Touch ID;
//! 5. the result is a receipt hash, a block number and an explorer link, or an honest
//!    `Pending` — never a new payment.
//!
//! `uropay app`, `uropay voice` and any future button all go through the same functions;
//! there is no second door to the signer.

use uropay_core::config;
use uropay_core::{Config, Locale, Result};
use uropay_intent::Intent;

use crate::cli::AppArgs;
use crate::flow::{self, Outcome};
use crate::i18n;
use crate::intent;
use crate::portfolio;
use crate::speak;
use crate::voice;

fn say(config: &Config, en: &str, ru: &str) {
    if config.locale == Locale::Ru {
        println!("{ru}");
    } else {
        println!("{en}");
    }
}

/// Runs `uropay app`: one voice command, one card, one Touch ID, one result.
///
/// # Errors
///
/// Nothing is sent when the command is missing, ambiguous, ambiguous between contacts or
/// rejected by policy. A cancelled Touch ID leaves no signature and no limit consumed.
pub async fn run(config: &Config, args: &AppArgs) -> Result<()> {
    say(
        config,
        "Listening… speak one command. Ctrl-C cancels.",
        "Слушаю… произнесите одну команду. Ctrl-C отменяет.",
    );

    // A saved answer is the same strict path without the microphone and without Gemini:
    // useful for a scripted demo and for checks on a machine with no microphone.
    speak::say(config, speak::Phrase::Listening);
    let intent = match &args.response {
        Some(path) => {
            let intent_args = crate::cli::IntentArgs {
                audio: None,
                text: None,
                response: Some(path.clone()),
                model: args.model.clone(),
                contacts: args.contacts.clone(),
                understand_only: false,
                local_only: false,
            };
            intent::understand(config, &intent_args, &config::default_data_dir()?).await?
        }
        None => {
            voice::capture_intent(
                config,
                &args.model,
                args.device.as_deref().or(config.voice_device.as_deref()),
                args.contacts.as_deref(),
            )
            .await?
        }
    };
    i18n::say(
        config,
        "Understood the command; checking it locally…",
        "Команда распознана; проверяю локально…",
    );
    let data_dir = config::default_data_dir()?;
    let book_path = args
        .contacts
        .as_deref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| data_dir.join("contacts.json"));

    // Local resolution needs the same Sepolia client the planner uses; `send_transfer`
    // re-reads chain ID, balances and fees again under the lock before signing.
    speak::say(config, speak::Phrase::Confirming);
    let network = uropay_chain::ChainClient::connect(crate::rpc_url(config)?).await?;

    if intent == Intent::Balance {
        portfolio::show_for_voice(config).await?;
        return Ok(());
    }

    let outcome = match intent {
        Intent::Balance => unreachable!("handled above"),
        Intent::Transfer(transfer) => {
            let resolved =
                intent::resolve_recipient(&network, &book_path, &transfer.recipient).await?;
            let label = &resolved.label;
            let (to, ens) = resolved.flow_target();
            say(
                config,
                &format!("Understood: send {} to {label}.", transfer.amount),
                &format!("Понял: перевести {} получателю {label}.", transfer.amount),
            );
            flow::send_transfer(
                config,
                to.as_deref(),
                ens.as_deref(),
                &transfer.amount.to_decimal_string(),
                transfer.token.symbol(),
            )
            .await?
        }
        Intent::Swap(swap) => {
            if swap.slippage_bps != config.slippage_bps {
                say(
                    config,
                    &format!(
                        "The command asked for {} bps; the configured limit is {} bps.",
                        swap.slippage_bps, config.slippage_bps
                    ),
                    &format!(
                        "В команде {} bps; в настройках {} bps.",
                        swap.slippage_bps, config.slippage_bps
                    ),
                );
            }
            say(
                config,
                &format!(
                    "Understood: swap {} for {}.",
                    swap.amount_in, swap.token_out
                ),
                &format!("Понял: обменять {} на {}.", swap.amount_in, swap.token_out),
            );
            flow::send_swap(
                config,
                &swap.amount_in.to_decimal_string(),
                swap.token_in.symbol(),
                swap.token_out.symbol(),
            )
            .await?
        }
    };

    match &outcome {
        Outcome::Confirmed { .. } => speak::say(config, speak::Phrase::Confirmed),
        Outcome::Pending { .. } => speak::say(config, speak::Phrase::Failed),
    }
    report(config, &outcome);
    Ok(())
}

fn report(config: &Config, outcome: &Outcome) {
    match outcome {
        Outcome::Confirmed { hash, block_number } => {
            say(
                config,
                &format!("Confirmed in block {block_number}."),
                &format!("Подтверждено в блоке {block_number}."),
            );
            println!("Hash: {hash}");
            println!("Explorer: https://sepolia.etherscan.io/tx/{hash}");
        }
        Outcome::Pending { hash } => {
            say(
                config,
                "Pending: no receipt arrived in time; status is unknown. The hash is the source of truth, nothing was retried.",
                "Ожидание: receipt не пришёл вовремя; статус неизвестен. Истина — хеш, повторов не было.",
            );
            println!("Hash: {hash}");
            println!("Explorer: https://sepolia.etherscan.io/tx/{hash}");
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use uropay_core::Error;

    #[test]
    fn the_shell_has_no_second_door_to_the_signer() {
        // All modes share flow::send_*; this file must not load a key or build a
        // transaction itself, and it must not depend on the signer crate for signing.
        let source = include_str!("app.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("production part");
        assert!(production.contains("flow::send_transfer"));
        assert!(production.contains("flow::send_swap"));
        assert!(!production.contains("uropay_signer"));
        assert!(!production.contains("sign_eip1559"));
        assert!(Error::AuthCancelled.kind() == uropay_core::ErrorKind::Security);
    }
}
