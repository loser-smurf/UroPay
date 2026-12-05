//! `uropay intent`: one spoken command becomes one checked plan, and nothing more.
//!
//! The path is deliberately one-way:
//!
//! 1. read **one** audio clip, or a saved answer for an offline check;
//! 2. Gemini sees that clip and a fixed instruction — no address, balance, contact, key or
//!    endpoint (stage 5.3);
//! 3. the answer is parsed by `uropay_intent::Intent::from_model_json`, which rejects
//!    unknown actions, extra fields, wrong types and ambiguity instead of guessing;
//! 4. the recipient is resolved **locally**: an address the user said, the address book, or
//!    ENS on Sepolia; several matches ask the user to choose, and no match is a refusal;
//! 5. the validated intent goes to the same planner the rest of the program uses, and the
//!    plan is printed with `Planned` status.
//!
//! This command never reads the wallet key, never signs and never sends. The model cannot
//! form calldata, run a command or reach the signer: it only produces JSON that is checked
//! here (stage 5.8).

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use uropay_chain::{ChainClient, Holdings};
use uropay_core::config;
use uropay_core::plan::ChainSnapshot;
use uropay_core::UsdCents;
use uropay_core::{
    plan_transfer, Config, Error, Result, SwapAction, Token, TokenAmount, TransferAction,
};
use uropay_intent::{Book, Intent, RecipientRef, Target, MAX_AUDIO_BYTES};
use uropay_policy::usd::{eth_cents, usdc_cents};
use uropay_signer::StateFile;
use uropay_uniswap::{best_quote, min_amount_out, plan_swap, SwapSnapshot};

use crate::cli::IntentArgs;
use crate::flow::{now_unix, SWAP_LIFETIME_SECS};
use crate::rpc_url;

/// Reads the audio of one command, refusing anything oversized before a request.
fn read_audio(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let metadata = std::fs::metadata(path).map_err(|source| Error::AudioRead {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.len() > MAX_AUDIO_BYTES as u64 {
        return Err(Error::AudioTooLarge {
            max_bytes: MAX_AUDIO_BYTES,
        });
    }
    let bytes = std::fs::read(path).map_err(|source| Error::AudioRead {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.is_empty() {
        return Err(Error::AudioTooLarge { max_bytes: 0 });
    }
    Ok(Zeroizing::new(bytes))
}

/// The MIME type of a supported audio file, from its extension.
fn mime_for(path: &Path) -> Result<&'static str> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("wav") => Ok("audio/wav"),
        Some("mp3") => Ok("audio/mpeg"),
        Some("m4a") => Ok("audio/mp4"),
        Some("ogg") => Ok("audio/ogg"),
        Some("webm") => Ok("audio/webm"),
        _ => Err(Error::IntentInvalid {
            reason: "unsupported audio type",
        }),
    }
}

/// Names from the address book, for the Gemini request (ADR 0018). Only names; a missing or
/// unreadable book gives an empty list — resolution reports that problem later, by name.
pub(crate) fn contact_names(book: Option<&str>) -> Vec<String> {
    let path = match book {
        Some(path) => PathBuf::from(path),
        None => match config::default_data_dir() {
            Ok(dir) => dir.join("contacts.json"),
            Err(_) => return Vec::new(),
        },
    };
    Book::load(&path)
        .map(|book| {
            book.contacts()
                .iter()
                .map(|contact| contact.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Understands one command. The Gemini key is read only when there is audio to send.
pub(crate) async fn understand(
    config: &Config,
    args: &IntentArgs,
    data_dir: &Path,
) -> Result<Intent> {
    if let Some(response) = &args.response {
        let bytes = std::fs::read(response).map_err(|source| Error::AudioRead {
            path: response.into(),
            source,
        })?;
        if bytes.len() > 64 * 1024 {
            return Err(Error::IntentInvalid {
                reason: "the answer is too long",
            });
        }
        let text = String::from_utf8(bytes).map_err(|_| Error::IntentInvalid {
            reason: "the answer is not UTF-8",
        })?;
        return Intent::from_model_json(&text);
    }

    let audio_path = args.audio.as_deref().ok_or(Error::IntentInvalid {
        reason: "no audio command and no saved answer",
    })?;
    let path = PathBuf::from(audio_path);
    let mime = mime_for(&path)?;
    let audio = read_audio(&path)?;

    // Read the key once, right before the request; a Touch ID cancel is an error and the
    // audio is dropped without a request.
    let key = crate::gemini_key::load()?;
    let client = uropay_intent::Client::new(key, &crate::voice::model_for(config, &args.model))?;
    tracing::info!(
        model = client.model(),
        bytes = audio.len(),
        "one command goes to Gemini"
    );
    let book = args.contacts.clone().unwrap_or_else(|| {
        data_dir
            .join("contacts.json")
            .to_string_lossy()
            .into_owned()
    });
    let names = contact_names(Some(&book));
    crate::voice::understand_checked(&client, &audio, mime, &names).await
}

/// A recipient after local resolution.
pub(crate) struct Resolved {
    /// The address it resolves to right now (for the plan and the card).
    pub address: uropay_core::Recipient,
    /// The ENS name, when the recipient is one: `flow` resolves it again under the lock.
    pub ens: Option<String>,
    /// How to name the recipient to the user.
    pub label: String,
}

impl Resolved {
    /// The `(to, ens)` pair `flow::send_transfer*` takes: exactly one of them is set.
    ///
    /// An ENS recipient is passed **as the name**, so `flow` re-resolves it after the
    /// confirmation and refuses a name that moved (stage 5.7).
    pub fn flow_target(&self) -> (Option<String>, Option<String>) {
        match &self.ens {
            Some(name) => (None, Some(name.clone())),
            None => (Some(self.address.to_string()), None),
        }
    }
}

/// Resolves the recipient locally. A name is never turned into a guessed address.
///
/// A contact may point at an address or at an ENS name; an ENS name is resolved on chain.
pub(crate) async fn resolve_recipient(
    network: &ChainClient,
    book_path: &Path,
    recipient: &RecipientRef,
) -> Result<Resolved> {
    let (ens, label) = match recipient {
        RecipientRef::Address(address) => {
            return Ok(Resolved {
                address: *address,
                ens: None,
                label: address.to_string(),
            })
        }
        RecipientRef::Contact(name) => match Book::load(book_path)?.lookup(name)? {
            Target::Address(address) => {
                return Ok(Resolved {
                    address,
                    ens: None,
                    label: format!("contact {name}"),
                })
            }
            Target::Ens(ens) => {
                let label = format!("contact {name} ({ens})");
                (ens, label)
            }
        },
        RecipientRef::Ens(name) => (name.clone(), format!("{name} (ENS)")),
    };
    let address = uropay_chain::ens::resolve(network, &ens)
        .await?
        .ok_or(Error::EnsNotFound)?;
    Ok(Resolved {
        address,
        ens: Some(ens),
        label,
    })
}

fn balance_of(token: Token, holdings: &Holdings) -> TokenAmount {
    if token.is_native() {
        holdings.eth
    } else {
        holdings.usdc
    }
}

async fn usd_value(network: &ChainClient, token: Token, amount: TokenAmount) -> Result<UsdCents> {
    if token == Token::Usdc {
        usdc_cents(amount)
    } else {
        let quote = best_quote(network, Token::Eth, Token::Usdc, amount).await?;
        eth_cents(amount, quote.amount_out())
    }
}

/// One stable line for an intent, for the recognition check: `transfer 10 USDC -> Vitalik`,
/// `swap 1 USDC -> ETH`, `balance`.
pub(crate) fn canonical(intent: &Intent) -> String {
    match intent {
        Intent::Balance => "balance".to_owned(),
        Intent::Transfer(transfer) => {
            let to = match &transfer.recipient {
                RecipientRef::Contact(name) | RecipientRef::Ens(name) => name.clone(),
                RecipientRef::Address(address) => address.to_string(),
            };
            format!(
                "transfer {} {} -> {to}",
                transfer.amount.to_decimal_string(),
                transfer.token.symbol()
            )
        }
        Intent::Swap(swap) => format!(
            "swap {} {} -> {}",
            swap.amount_in.to_decimal_string(),
            swap.token_in.symbol(),
            swap.token_out.symbol()
        ),
    }
}

/// Runs `uropay intent`.
///
/// # Errors
///
/// Any validation, resolution, RPC or Gemini error. Nothing here can sign or send, so every
/// error leaves the wallet untouched.
pub async fn run(config: &Config, args: &IntentArgs) -> Result<()> {
    if args.understand_only {
        let line = match understand(config, args, &config::default_data_dir()?).await {
            Ok(intent) => canonical(&intent),
            Err(Error::CommandIncomplete { missing }) => format!("incomplete {missing}"),
            Err(Error::CommandNotUnderstood) => "unsupported".to_owned(),
            Err(Error::SpokenAddressRejected) => "refused address".to_owned(),
            Err(Error::AmountMismatch { .. } | Error::AmountUnverified) => {
                "refused amount".to_owned()
            }
            Err(error) => return Err(error),
        };
        println!("{line}");
        return Ok(());
    }
    let intent = understand(config, args, &config::default_data_dir()?).await?;
    run_intent(config, args, intent).await
}

/// Builds and prints the checked plan for an already validated intent.
///
/// This is the only place a model-derived intent reaches the planner; the voice command
/// calls it with the same strict [`Intent`] type, never with raw text.
///
/// # Errors
///
/// Any resolution, RPC or planning error. Nothing here can sign or send.
pub async fn run_intent(config: &Config, args: &IntentArgs, intent: Intent) -> Result<()> {
    let data_dir = config::default_data_dir()?;
    let book_path = args
        .contacts
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("contacts.json"));

    let sender = StateFile::default_path()?.address()?;
    let network = ChainClient::connect(rpc_url(config)?).await?;
    let holdings = network.holdings(sender).await?;
    let fees = network.fees().await?;
    let now = now_unix();

    match intent {
        Intent::Balance => {
            crate::portfolio::show_for_voice(config).await?;
        }
        Intent::Transfer(transfer) => {
            let resolved = resolve_recipient(&network, &book_path, &transfer.recipient).await?;
            let (to, label) = (resolved.address, resolved.label);
            let token_gas_estimate =
                crate::flow::token_transfer_gas(&network, sender, to, transfer.amount).await;
            let snapshot = ChainSnapshot {
                chain: network.chain(),
                balance: balance_of(transfer.token, &holdings),
                eth_balance: holdings.eth,
                nonce: holdings.nonce,
                max_fee_per_gas: fees.max_fee_per_gas,
                max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
                now_unix: now,
                token_gas_estimate,
            };
            let plan = plan_transfer(
                TransferAction {
                    token: transfer.token,
                    to,
                    amount: transfer.amount,
                },
                sender,
                &snapshot,
            )?;
            let usd = usd_value(&network, transfer.token, transfer.amount).await?;

            println!("Intent:    transfer");
            println!("Recipient: {label} → {to}");
            println!("Amount:    {}", plan.amount());
            println!("Value:     {usd}");
            println!("Nonce:     {}", plan.nonce());
            println!(
                "Fee cap:   {} (gas limit {})",
                TokenAmount::from_base_units(Token::Eth, plan.fee_ceiling()),
                plan.gas_limit()
            );
            print_plan_footer(&plan.id().to_string(), plan.expires_at_unix());
        }
        Intent::Swap(swap) => {
            if swap.slippage_bps > uropay_core::MAX_SLIPPAGE_BPS {
                return Err(Error::SlippageTooHigh {
                    bps: swap.slippage_bps,
                    max_bps: uropay_core::MAX_SLIPPAGE_BPS,
                });
            }
            let quote = best_quote(&network, swap.token_in, swap.token_out, swap.amount_in).await?;
            let action = SwapAction {
                token_in: swap.token_in,
                token_out: swap.token_out,
                amount_in: swap.amount_in,
                min_amount_out: min_amount_out(&quote, swap.slippage_bps)?,
                slippage_bps: swap.slippage_bps,
                deadline_unix: now + SWAP_LIFETIME_SECS,
            };
            let snapshot = SwapSnapshot {
                chain: network.chain(),
                token_in_balance: balance_of(swap.token_in, &holdings),
                eth_balance: holdings.eth,
                nonce: holdings.nonce,
                gas_limit: uropay_uniswap::SWAP_GAS_LIMIT,
                max_fee_per_gas: fees.max_fee_per_gas,
                max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
                now_unix: now,
                limits: config.swap_limits,
            };
            let plan = plan_swap(action, sender, sender, &snapshot, &quote)?;
            let usd = usd_value(&network, swap.token_in, swap.amount_in).await?;

            println!("Intent:    swap");
            println!("Sell:      {}", plan.amount_in());
            println!("For:       {} (floor)", plan.amount_out_min());
            println!("Pool:      {} (fee tier {})", plan.pool(), plan.fee_tier());
            println!("Fee tier:  {}", plan.fee_tier());
            println!("Slippage:  {} bps", swap.slippage_bps);
            println!("Value:     {usd}");
            println!("Nonce:     {}", plan.nonce());
            print_plan_footer(&plan.id().to_string(), plan.expires_at_unix());
        }
    }

    Ok(())
}

fn print_plan_footer(id: &str, expires_at_unix: u64) {
    println!("Plan ID:   {id}");
    println!("Expires:   unix {expires_at_unix}");
    println!();
    println!("Planned, not signed: review the amount and the recipient, then run `uropay send`.");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::path::Path;

    use super::mime_for;

    #[test]
    fn audio_extensions_map_to_gemini_mime_types() {
        assert_eq!(mime_for(Path::new("a.wav")).expect("wav"), "audio/wav");
        assert_eq!(mime_for(Path::new("a.MP3")).expect("mp3"), "audio/mpeg");
        assert_eq!(mime_for(Path::new("a.m4a")).expect("m4a"), "audio/mp4");
        assert_eq!(mime_for(Path::new("a.ogg")).expect("ogg"), "audio/ogg");
        assert_eq!(mime_for(Path::new("a.webm")).expect("webm"), "audio/webm");
    }

    #[test]
    fn an_unknown_audio_type_is_refused_before_a_request() {
        for path in ["a.txt", "a", "a.flac"] {
            assert_eq!(
                mime_for(Path::new(path)).expect_err("refused").kind(),
                uropay_core::ErrorKind::Security
            );
        }
    }
}
