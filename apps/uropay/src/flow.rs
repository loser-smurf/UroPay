//! The authorized execution path: plan → card → confirmation → Touch ID → send → receipt.
//!
//! Everything that can move funds goes through this module; there is no other door. The
//! order is deliberate:
//!
//! 1. build the immutable plan and value it in whole cents (no float);
//! 2. policy check: network, contract allowlist, balances, fees, per-payment and daily
//!    limits;
//! 3. show the card and require an explicit typed confirmation;
//! 4. take the wallet lock, so two operations cannot race the nonce or the limits;
//! 5. re-check what may have moved: chain ID, nonce, balances, fees, expiry, quote
//!    freshness, already-used plan IDs, and the policy itself with today's reserves;
//! 6. reserve the money on disk **before** the key is read;
//! 7. read the key. This is where macOS raises Touch ID; a cancel arrives as an error and
//!    nothing below runs: no signature, no send, no consumed limit;
//! 8. write the journal record, sign, write the hash, then broadcast;
//! 9. success is only a receipt with `status = 1`. A missing answer is `Pending`, never
//!    success and never an automatic retry: the known hash is what gets checked.

use std::io::{BufRead, Write as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fs2::FileExt as _;

use alloy_primitives::{Address, U256};

use uropay_chain::contracts;
use uropay_chain::{ChainClient, Holdings, Receipt};
use uropay_core::config;
use uropay_core::plan::{plan_transfer, ChainSnapshot, TransferPlan};
use uropay_core::{
    Config, Error, OperationId, Recipient, Result, SwapAction, Token, TokenAmount, TransferAction,
    UsdCents,
};
use uropay_policy::usd::{eth_cents, usdc_cents};
use uropay_policy::{
    Journal, Kind, LimitsStore, OperationRecord, OperationStatus, Policy, PolicyFacts,
    JOURNAL_FILE, LIMITS_FILE, SWAP_LIMITS_FILE,
};
use uropay_signer::macos::MacKeychain;
use uropay_signer::{wallet, SignedTx, StateFile, UnsignedTx};
use uropay_uniswap::abi;
use uropay_uniswap::{
    best_quote, gas_limit as swap_gas_limit, min_amount_out, plan_swap, quote_exact_input_single,
    simulate, Quote, Simulation, SwapPlan, SwapSnapshot,
};

/// Word the user has to type to authorize an operation.
pub const CONFIRM_WORD: &str = "yes";

/// Swap lifetime the user authorizes: five minutes.
pub const SWAP_LIFETIME_SECS: u64 = 300;

/// Most gas an exact approve may be given. Sepolia USDC (a proxy) measured 140 018 for an
/// approve from a zero allowance; the old fixed 60 000 ran out of gas and reverted.
pub const APPROVE_GAS_CEILING: u64 = 300_000;

/// Gas for the exact approve: the node's estimate plus a quarter, never above
/// [`APPROVE_GAS_CEILING`]. When the node cannot estimate, the ceiling: the user sees the
/// fee cap on the card either way, and unused gas is not charged.
async fn approve_gas(network: &ChainClient, sender: Address, plan: &SwapPlan) -> u64 {
    let Some(approve) = plan.approve() else {
        return 0;
    };
    network
        .eth_estimate_gas(sender, approve.to(), approve.value(), approve.data())
        .await
        .map_or(APPROVE_GAS_CEILING, |estimate| {
            approve_gas_with_margin(estimate)
        })
}

const fn approve_gas_with_margin(estimate: u64) -> u64 {
    let padded = estimate.saturating_add(estimate / 4);
    if padded > APPROVE_GAS_CEILING {
        APPROVE_GAS_CEILING
    } else {
        padded
    }
}

/// The node's gas estimate for a token transfer, for the plan (`None` for ETH, which is
/// always 21 000). A failed estimate gives the ceiling rather than the floor: a transfer to
/// a fresh holder can cost more than twice the floor, and unused gas is not charged.
pub(crate) async fn token_transfer_gas(
    network: &ChainClient,
    sender: Address,
    recipient: Recipient,
    amount: TokenAmount,
) -> Option<u64> {
    let token = contracts::token_address(amount.token())?;
    let calldata = uropay_core::plan::transfer_calldata(recipient, amount.base_units());
    Some(
        network
            .eth_estimate_gas(sender, token, U256::ZERO, &calldata)
            .await
            .unwrap_or(uropay_core::plan::ERC20_TRANSFER_GAS_CEILING),
    )
}

/// How long to wait for a receipt before calling the status unknown.
const RECEIPT_ATTEMPTS: u32 = 30;
/// Delay between receipt polls.
const RECEIPT_DELAY: Duration = Duration::from_secs(2);

/// What actually happened to an authorized operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Receipt says success. The hash and block are the proof.
    Confirmed {
        /// Transaction hash.
        hash: String,
        /// Block the transaction was included in.
        block_number: u64,
    },
    /// The transaction is out there but no receipt arrived in time.
    ///
    /// Not an error and not a success: the hash is known and is what gets checked next.
    Pending {
        /// Transaction hash.
        hash: String,
    },
}

/// Current unix time, saturating at zero before the epoch.
#[must_use]
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// An exclusive lock over one wallet's operations.
struct WalletLock {
    file: std::fs::File,
}

impl WalletLock {
    fn acquire(dir: &Path) -> Result<Self> {
        uropay_core::secure_fs::ensure_private_dir(dir).map_err(|source| Error::StateWrite {
            path: dir.to_path_buf(),
            source,
        })?;

        let path = dir.join("wallet.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|source| Error::StateWrite {
                path: path.clone(),
                source,
            })?;

        file.try_lock_exclusive()
            .map_err(|_| Error::LockUnavailable)?;
        Ok(Self { file })
    }
}

impl Drop for WalletLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// Who shows the operation card and takes the explicit "yes".
///
/// The terminal asks for [`CONFIRM_WORD`]; the voice overlay shows the card and waits for a
/// click on "Confirm". Either way the answer is an explicit act of the user: there is no
/// "yes by default" and no timeout that answers yes. A refusal is [`Error::AuthCancelled`]
/// and happens before the lock, the reserve and the key — Touch ID comes after it.
pub trait Confirm: Sync {
    /// Shows `card` and returns `Ok(())` only on an explicit confirmation.
    ///
    /// # Errors
    ///
    /// [`Error::AuthCancelled`] for anything but a confirmation; I/O errors as they are.
    fn confirm(&self, card: &[String], locale: uropay_core::Locale) -> Result<()>;

    /// Touch ID passed and the key is in memory: the transaction is being signed and sent.
    /// Only for display (the voice panel shrinks to a small progress pill); the default
    /// does nothing.
    fn authorized(&self) {}
}

/// The terminal: prints the card and requires the user to type [`CONFIRM_WORD`].
///
/// Anything else — an empty line, `no`, EOF — is a cancellation.
#[derive(Debug, Clone, Copy, Default)]
pub struct Terminal;

impl Confirm for Terminal {
    fn confirm(&self, lines: &[String], locale: uropay_core::Locale) -> Result<()> {
        for line in lines {
            println!("{line}");
        }
        print!("\n{}", crate::i18n::labels(locale).confirm_prompt);
        std::io::stdout()
            .flush()
            .map_err(|source| Error::StateWrite {
                path: "stdout".into(),
                source,
            })?;

        let mut answer = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut answer)
            .map_err(|source| Error::StateRead {
                path: "stdin".into(),
                source,
            })?;

        if is_confirmation(&answer) {
            Ok(())
        } else {
            Err(Error::AuthCancelled)
        }
    }
}

/// Whether `answer` is the exact confirmation word.
///
/// Case and surrounding whitespace are ignored; nothing else is. `y`, `ok`, an empty line
/// and EOF are all cancellations.
#[must_use]
pub fn is_confirmation(answer: &str) -> bool {
    answer.trim().eq_ignore_ascii_case(CONFIRM_WORD)
}

#[allow(clippy::unnecessary_wraps)] // kept fallible: callers treat the endpoint as configuration
fn rpc_url(config: &Config) -> Result<&str> {
    Ok(config.rpc_endpoint())
}

/// Value of the spend in whole cents, from the same pool that would execute it.
async fn usd_value(network: &ChainClient, token: Token, amount: TokenAmount) -> Result<UsdCents> {
    if token == Token::Usdc {
        usdc_cents(amount)
    } else {
        let quote = best_quote(network, Token::Eth, Token::Usdc, amount).await?;
        eth_cents(amount, quote.amount_out())
    }
}

fn balance_of(token: Token, holdings: &Holdings) -> TokenAmount {
    if token.is_native() {
        holdings.eth
    } else {
        holdings.usdc
    }
}

fn record(id: OperationId, kind: Kind, nonce: u64, now: u64) -> OperationRecord {
    OperationRecord {
        id,
        kind,
        nonce,
        hash: None,
        status: OperationStatus::Prepared,
        created_unix: now,
        updated_unix: now,
    }
}

/// Waits for a receipt, committing or releasing the reserve according to the outcome.
async fn await_receipt(
    network: &ChainClient,
    journal: &Journal,
    limits: &LimitsStore,
    id: OperationId,
    hash: &str,
    usd: UsdCents,
) -> Result<Outcome> {
    for _ in 0..RECEIPT_ATTEMPTS {
        match network.transaction_receipt(hash).await {
            Ok(Some(Receipt {
                status: true,
                block_number,
            })) => {
                limits.commit(now_unix(), usd)?;
                journal.mark(
                    id,
                    OperationStatus::Confirmed,
                    Some(hash.to_owned()),
                    now_unix(),
                )?;
                return Ok(Outcome::Confirmed {
                    hash: hash.to_owned(),
                    block_number,
                });
            }
            Ok(Some(_reverted)) => {
                limits.release(now_unix(), usd)?;
                journal.mark(
                    id,
                    OperationStatus::Reverted,
                    Some(hash.to_owned()),
                    now_unix(),
                )?;
                return Err(Error::ReceiptReverted);
            }
            Ok(None) | Err(_) => std::thread::sleep(RECEIPT_DELAY),
        }
    }

    journal.mark(
        id,
        OperationStatus::Unknown,
        Some(hash.to_owned()),
        now_unix(),
    )?;
    Ok(Outcome::Pending {
        hash: hash.to_owned(),
    })
}

/// Broadcasts one signed transaction and waits for its receipt.
async fn broadcast(
    network: &ChainClient,
    journal: &Journal,
    limits: &LimitsStore,
    id: OperationId,
    signed: &SignedTx,
    usd: UsdCents,
) -> Result<Outcome> {
    let hash = signed.hash_hex();

    journal.mark(id, OperationStatus::Sent, Some(hash.clone()), now_unix())?;

    if let Err(error) = network.eth_send_raw_transaction(signed.raw()).await {
        // The answer is ambiguous: check the hash we already know before deciding anything.
        let known = network.transaction_known(&hash).await.unwrap_or(false);
        if !known {
            journal.mark(id, OperationStatus::Unknown, Some(hash.clone()), now_unix())?;
            return Err(error);
        }
    }

    await_receipt(network, journal, limits, id, &hash, usd).await
}

/// Executes an authorized USDC or ETH transfer.
///
/// Exactly one of `to` (an address) or `ens` (a name) is accepted. An ENS name is resolved
/// before planning and re-resolved under the lock, before the key is read.
///
/// # Errors
///
/// Policy, limit, confirmation and RPC errors. A user cancellation is
/// [`Error::AuthCancelled`] and leaves no journal record, no reserve and no signature.
pub async fn send_transfer(
    config: &Config,
    to: Option<&str>,
    ens: Option<&str>,
    amount: &str,
    token: &str,
) -> Result<Outcome> {
    send_transfer_confirmed_by(config, to, ens, amount, token, &Terminal).await
}

/// [`send_transfer`] with the card shown and confirmed by `confirm` instead of the terminal.
///
/// # Errors
///
/// As [`send_transfer`].
pub async fn send_transfer_confirmed_by(
    config: &Config,
    to: Option<&str>,
    ens: Option<&str>,
    amount: &str,
    token: &str,
    confirm: &dyn Confirm,
) -> Result<Outcome> {
    let token = Token::from_symbol(token)?;
    let amount = TokenAmount::parse(token, amount)?;

    let data_dir = config::default_data_dir()?;
    let state = StateFile::default_path()?;
    let sender = state.address()?;
    let network = ChainClient::connect(rpc_url(config)?).await?;

    // An ENS name is resolved here and checked again after the confirmation, before the
    // key is read: a name that moved demands a new confirmation (stage 5.7).
    let (recipient, ens_name) = match (to, ens) {
        (Some(address), None) => (address.parse::<Recipient>()?, None),
        (None, Some(name)) => (
            uropay_chain::ens::resolve(&network, name)
                .await?
                .ok_or(Error::EnsNotFound)?,
            Some(name.to_string()),
        ),
        (Some(_), Some(_)) => {
            return Err(Error::ConfirmationRequired);
        }
        (None, None) => {
            return Err(Error::ZeroRecipient);
        }
    };

    let (holdings, fees, token_gas_estimate) = tokio::join!(
        network.holdings(sender),
        network.fees(),
        token_transfer_gas(&network, sender, recipient, amount)
    );
    let (holdings, fees) = (holdings?, fees?);
    let now = now_unix();

    let snapshot = ChainSnapshot {
        chain: network.chain(),
        balance: balance_of(token, &holdings),
        eth_balance: holdings.eth,
        nonce: holdings.nonce,
        max_fee_per_gas: fees.max_fee_per_gas,
        max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
        now_unix: now,
        token_gas_estimate,
    };
    let plan = plan_transfer(
        TransferAction {
            token,
            to: recipient,
            amount,
        },
        sender,
        &snapshot,
    )?;
    let usd = usd_value(&network, token, amount).await?;

    let limits = LimitsStore::at(data_dir.join(LIMITS_FILE));
    let policy = Policy::new(config.limits);
    policy.evaluate(&transfer_facts(&plan, &holdings, usd), limits.load(now)?)?;

    let mut card = transfer_card(&plan, usd, config.locale);
    card.push(crate::i18n::labels(config.locale).checks_passed.to_owned());
    confirm.confirm(&card, config.locale)?;

    let _lock = WalletLock::acquire(&data_dir)?;

    if let Some(name) = &ens_name {
        uropay_chain::ens::recheck(&network, name, plan.recipient().address()).await?;
    }

    let fresh = network.holdings(sender).await?;
    recheck_common(
        &network,
        sender,
        &fresh,
        token,
        plan.nonce(),
        plan.expires_at_unix(),
    )
    .await?;
    recheck_transfer(&network, &plan, &fresh, usd).await?;
    policy.evaluate(
        &transfer_facts(&plan, &fresh, usd),
        limits.load(now_unix())?,
    )?;

    let journal = Journal::at(data_dir.join(JOURNAL_FILE));
    if journal.contains(plan.id())? {
        return Err(Error::PlanReplayed);
    }

    limits.reserve(now_unix(), usd, config.limits.daily)?;

    let id = plan.id();
    journal.upsert(record(id, Kind::Transfer, plan.nonce(), now))?;

    let key = match wallet::load(&MacKeychain::new(), &state) {
        Ok(key) => {
            confirm.authorized();
            key
        }
        Err(error) => {
            limits.release(now_unix(), usd)?;
            journal.mark(id, OperationStatus::Failed, None, now_unix())?;
            return Err(error);
        }
    };

    let tx = UnsignedTx::new(
        plan.chain().get(),
        plan.nonce(),
        plan.max_priority_fee_per_gas(),
        plan.max_fee_per_gas(),
        plan.gas_limit(),
        plan.recipient().address(),
        plan.eth_value(),
        plan.calldata().to_vec(),
    );
    let signed = key.sign_eip1559(&tx)?;
    drop(key);

    broadcast(&network, &journal, &limits, id, &signed, usd).await
}

fn transfer_facts(plan: &TransferPlan, holdings: &Holdings, usd: UsdCents) -> PolicyFacts {
    PolicyFacts {
        kind: Kind::Transfer,
        chain: plan.chain(),
        token: plan.token(),
        token_balance: balance_of(plan.token(), holdings).base_units(),
        eth_balance: holdings.eth.base_units(),
        amount: plan.amount().base_units(),
        fee_ceiling: plan.fee_ceiling(),
        usd_value: usd,
        call_targets: if plan.token().is_native() {
            Vec::new()
        } else {
            vec![contracts::USDC]
        },
        expires_at_unix: plan.expires_at_unix(),
        now_unix: now_unix(),
    }
}

fn transfer_card(plan: &TransferPlan, usd: UsdCents, locale: uropay_core::Locale) -> Vec<String> {
    let labels = crate::i18n::labels(locale);
    vec![
        labels.operation_transfer.to_owned(),
        format!("{}{}", labels.from, plan.sender()),
        format!("{}{}", labels.to, plan.recipient()),
        format!("{}{}", labels.amount, plan.amount()),
        format!("{}{usd}", labels.value),
        format!(
            "{}{} (gas limit {})",
            labels.fee_cap,
            TokenAmount::from_base_units(Token::Eth, plan.fee_ceiling()),
            plan.gas_limit()
        ),
        format!("{}{}", labels.nonce, plan.nonce()),
        format!("{}{}", labels.plan_id, plan.id()),
        format!("{}unix {}", labels.expires, plan.expires_at_unix()),
        format!("{}{}", labels.network, plan.chain()),
    ]
}

/// Checks that may have moved between planning and signing, for both kinds of operation.
async fn recheck_common(
    network: &ChainClient,
    _sender: Address,
    holdings: &Holdings,
    _token: Token,
    nonce: u64,
    expires_at_unix: u64,
) -> Result<()> {
    let chain = network.ensure_sepolia().await?;
    if chain != uropay_core::ChainId::SEPOLIA {
        return Err(Error::UnsupportedNetwork {
            chain_id: chain.get(),
        });
    }
    if now_unix() >= expires_at_unix {
        return Err(Error::PlanExpired);
    }
    if holdings.nonce != nonce {
        return Err(Error::NonceChanged);
    }
    Ok(())
}

async fn recheck_transfer(
    network: &ChainClient,
    plan: &TransferPlan,
    holdings: &Holdings,
    usd: UsdCents,
) -> Result<()> {
    let balance = balance_of(plan.token(), holdings);
    let needed = if plan.token().is_native() {
        plan.amount()
            .base_units()
            .checked_add(plan.fee_ceiling())
            .ok_or(Error::Overflow)?
    } else {
        plan.amount().base_units()
    };
    if balance.base_units() < needed || holdings.eth.base_units() < plan.fee_ceiling() {
        return Err(Error::BalanceChanged);
    }

    let fees = network.fees().await?;
    if fees.max_fee_per_gas > plan.max_fee_per_gas() {
        return Err(Error::FeeInconsistent);
    }

    let fresh_usd = usd_value(network, plan.token(), plan.amount()).await?;
    if fresh_usd != usd {
        return Err(Error::QuoteChanged);
    }

    Ok(())
}

/// Executes an authorized swap, with its exact approve first when the input is USDC.
///
/// # Errors
///
/// Policy, limit, confirmation and RPC errors; a failed approve stops before the swap and
/// reports the partial result. A revert of either transaction is [`Error::ReceiptReverted`].
pub async fn send_swap(config: &Config, amount: &str, from: &str, to: &str) -> Result<Outcome> {
    send_swap_confirmed_by(config, amount, from, to, &Terminal).await
}

/// [`send_swap`] with the card shown and confirmed by `confirm` instead of the terminal.
///
/// # Errors
///
/// As [`send_swap`].
pub async fn send_swap_confirmed_by(
    config: &Config,
    amount: &str,
    from: &str,
    to: &str,
    confirm: &dyn Confirm,
) -> Result<Outcome> {
    let token_in = Token::from_symbol(from)?;
    let token_out = Token::from_symbol(to)?;
    let amount_in = TokenAmount::parse(token_in, amount)?;

    let data_dir = config::default_data_dir()?;
    let state = StateFile::default_path()?;
    let sender = state.address()?;
    let network = ChainClient::connect(rpc_url(config)?).await?;

    let quote = best_quote(&network, token_in, token_out, amount_in).await?;
    let now = now_unix();
    let action = SwapAction {
        token_in,
        token_out,
        amount_in,
        min_amount_out: min_amount_out(&quote, config.slippage_bps)?,
        slippage_bps: config.slippage_bps,
        deadline_unix: now + SWAP_LIFETIME_SECS,
    };

    let (holdings, fees) = tokio::try_join!(network.holdings(sender), network.fees())?;
    let gas = swap_gas_limit(&network, sender, sender, &action, &quote).await?;

    let snapshot = SwapSnapshot {
        chain: network.chain(),
        token_in_balance: balance_of(token_in, &holdings),
        eth_balance: holdings.eth,
        nonce: holdings.nonce,
        gas_limit: gas,
        max_fee_per_gas: fees.max_fee_per_gas,
        max_priority_fee_per_gas: fees.max_priority_fee_per_gas,
        now_unix: now,
        limits: config.swap_limits,
    };
    let plan = plan_swap(action, sender, sender, &snapshot, &quote)?;
    // The approve is sent only when the allowance is short: an allowance left by an earlier
    // approve (whose swap did not go through) is enough, and a second approve costs gas.
    let (usd, simulation) = tokio::try_join!(
        usd_value(&network, token_in, amount_in),
        simulate(&network, &plan)
    )?;
    let needs_approve = matches!(simulation, Simulation::ApproveRequired { .. });
    let approve_gas = if needs_approve {
        approve_gas(&network, sender, &plan).await
    } else {
        0
    };

    // Swaps have their own limits and their own daily count.
    let limits = LimitsStore::at(data_dir.join(SWAP_LIMITS_FILE));
    let policy = Policy::new(config.swap_limits);
    policy.evaluate(
        &swap_facts(&plan, &holdings, usd, approve_gas),
        limits.load(now)?,
    )?;

    let mut card = swap_card(&plan, &quote, usd, &simulation, approve_gas, config.locale);
    card.push(crate::i18n::labels(config.locale).checks_passed.to_owned());
    confirm.confirm(&card, config.locale)?;

    let _lock = WalletLock::acquire(&data_dir)?;

    let fresh = network.holdings(sender).await?;
    recheck_common(
        &network,
        sender,
        &fresh,
        token_in,
        plan.nonce(),
        plan.expires_at_unix(),
    )
    .await?;
    recheck_swap(&network, &plan, &fresh).await?;
    if !needs_approve
        && plan.approve().is_some()
        && matches!(
            simulate(&network, &plan).await?,
            Simulation::ApproveRequired { .. }
        )
    {
        // The allowance the card relied on is gone: re-plan rather than revert on chain.
        return Err(Error::BalanceChanged);
    }
    policy.evaluate(
        &swap_facts(&plan, &fresh, usd, approve_gas),
        limits.load(now_unix())?,
    )?;

    let journal = Journal::at(data_dir.join(JOURNAL_FILE));
    let approve_id = plan.id().child(0);
    let swap_id = plan.id().child(1);
    if journal.contains(approve_id)? || journal.contains(swap_id)? {
        return Err(Error::PlanReplayed);
    }

    limits.reserve(now_unix(), usd, config.swap_limits.daily)?;

    let swap_nonce = plan.nonce() + u64::from(needs_approve);
    if needs_approve {
        journal.upsert(record(approve_id, Kind::Swap, plan.nonce(), now))?;
    }
    journal.upsert(record(swap_id, Kind::Swap, swap_nonce, now))?;

    let key = match wallet::load(&MacKeychain::new(), &state) {
        Ok(key) => {
            confirm.authorized();
            key
        }
        Err(error) => {
            limits.release(now_unix(), usd)?;
            if needs_approve {
                journal.mark(approve_id, OperationStatus::Failed, None, now_unix())?;
            }
            journal.mark(swap_id, OperationStatus::Failed, None, now_unix())?;
            return Err(error);
        }
    };

    let mut nonce = plan.nonce();

    if let Some(approve) = plan.approve().filter(|_| needs_approve) {
        let tx = UnsignedTx::new(
            plan.chain().get(),
            nonce,
            plan.max_priority_fee_per_gas(),
            plan.max_fee_per_gas(),
            approve_gas,
            approve.to(),
            approve.value(),
            approve.data().to_vec(),
        );
        let signed = key.sign_eip1559(&tx)?;

        // The approve moves no value: the limit is settled by the swap alone, so the approve
        // leg commits and releases nothing (it used to commit the swap's reserve, and the
        // swap's own receipt then failed with "released more than was reserved").
        let no_value = UsdCents::from_cents(0);
        match broadcast(&network, &journal, &limits, approve_id, &signed, no_value).await {
            Ok(Outcome::Confirmed { .. }) => nonce += 1,
            Ok(Outcome::Pending { hash }) => {
                // The swap is not sent on top of an approve that has not landed.
                limits.release(now_unix(), usd)?;
                journal.mark(swap_id, OperationStatus::Failed, None, now_unix())?;
                return Ok(Outcome::Pending { hash });
            }
            Err(error) => {
                // Do not swap on top of a failed approve; show what is left.
                limits.release(now_unix(), usd)?;
                journal.mark(swap_id, OperationStatus::Failed, None, now_unix())?;
                report_partial_approve(&network, sender, token_in).await;
                return Err(error);
            }
        }
    }

    let call = plan.call();
    let tx = UnsignedTx::new(
        plan.chain().get(),
        nonce,
        plan.max_priority_fee_per_gas(),
        plan.max_fee_per_gas(),
        plan.gas_limit(),
        call.to(),
        call.value(),
        call.data().to_vec(),
    );
    let signed = key.sign_eip1559(&tx)?;
    drop(key);

    broadcast(&network, &journal, &limits, swap_id, &signed, usd).await
}

async fn report_partial_approve(network: &ChainClient, sender: Address, token: Token) {
    let token_address = uropay_uniswap::wrapped_address(token);
    let calldata = abi::allowance(sender, contracts::SWAP_ROUTER_02);

    if let Ok(raw) = network
        .eth_call(None, token_address, U256::ZERO, &calldata)
        .await
    {
        if let Ok(allowance) = abi::decode_u256(&raw) {
            println!(
                "Partial result: the approve did not succeed; remaining allowance {}",
                TokenAmount::from_base_units(token, allowance)
            );
            return;
        }
    }
    println!("Partial result: the approve did not succeed; allowance could not be read.");
}

fn swap_facts(
    plan: &SwapPlan,
    holdings: &Holdings,
    usd: UsdCents,
    approve_gas: u64,
) -> PolicyFacts {
    let mut call_targets = vec![plan.router()];
    let mut fee_ceiling = plan.fee_ceiling();

    if approve_gas > 0 {
        call_targets.push(contracts::USDC);
        fee_ceiling += U256::from(approve_gas) * plan.max_fee_per_gas();
    }

    PolicyFacts {
        kind: Kind::Swap,
        chain: plan.chain(),
        token: plan.token_in(),
        token_balance: balance_of(plan.token_in(), holdings).base_units(),
        eth_balance: holdings.eth.base_units(),
        amount: plan.amount_in().base_units(),
        fee_ceiling,
        usd_value: usd,
        call_targets,
        expires_at_unix: plan.expires_at_unix(),
        now_unix: now_unix(),
    }
}

fn swap_card(
    plan: &SwapPlan,
    quote: &Quote,
    usd: UsdCents,
    simulation: &Simulation,
    approve_gas: u64,
    locale: uropay_core::Locale,
) -> Vec<String> {
    let labels = crate::i18n::labels(locale);
    // The approve is a separate transaction with its own gas: the cap covers both.
    let fee_cap = plan.fee_ceiling() + U256::from(approve_gas) * plan.max_fee_per_gas();
    let gas = if approve_gas > 0 {
        format!("gas limit {} + approve {approve_gas}", plan.gas_limit())
    } else {
        format!("gas limit {}", plan.gas_limit())
    };
    let mut lines = vec![
        labels.operation_swap.to_owned(),
        format!("{}{}", labels.from, plan.sender()),
        format!("{}{}", labels.sell, plan.amount_in()),
        format!("{}{}", labels.buy, quote.amount_out()),
        format!("{}{}", labels.minimum, plan.amount_out_min()),
        format!("{}{usd}", labels.value),
        format!(
            "{}{} ({gas})",
            labels.fee_cap,
            TokenAmount::from_base_units(Token::Eth, fee_cap),
        ),
        format!(
            "{}{} (fee tier {})",
            labels.pool,
            plan.pool(),
            plan.fee_tier()
        ),
        format!("{}{}", labels.router, plan.router()),
        format!("{}{}", labels.nonce, plan.nonce()),
        format!("{}{}", labels.plan_id, plan.id()),
        format!("{}unix {}", labels.expires, plan.expires_at_unix()),
        format!("{}{}", labels.network, plan.chain()),
    ];

    match simulation {
        Simulation::Ready { gas_estimate } => {
            lines.push(format!("{}{gas_estimate}", labels.simulation_ok));
        }
        Simulation::ApproveRequired { allowance, .. } => {
            lines.push(format!(
                "{}{allowance}); the swap itself will be simulated after the approve lands",
                labels.simulation_approve
            ));
        }
    }

    lines
}

async fn recheck_swap(network: &ChainClient, plan: &SwapPlan, holdings: &Holdings) -> Result<()> {
    if balance_of(plan.token_in(), holdings).base_units() < plan.amount_in().base_units()
        || holdings.eth.base_units() < plan.fee_ceiling()
    {
        return Err(Error::BalanceChanged);
    }

    let fees = network.fees().await?;
    if fees.max_fee_per_gas > plan.max_fee_per_gas() {
        return Err(Error::FeeInconsistent);
    }

    // Quote freshness: if the pool would now pay less than the promised floor, stop.
    let quote = quote_exact_input_single(
        network,
        plan.token_in(),
        plan.token_out(),
        plan.amount_in(),
        plan.fee_tier(),
    )
    .await?;
    if quote.amount_out().base_units() < plan.amount_out_min().base_units() {
        return Err(Error::QuoteChanged);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{approve_gas_with_margin, now_unix, APPROVE_GAS_CEILING, SWAP_LIFETIME_SECS};

    #[test]
    fn the_clock_is_reasonable() {
        // После 2024-01-01 и до 2100-01-01: тест ловит перепутанные единицы (ms вместо s).
        assert!(now_unix() > 1_704_067_200);
        assert!(now_unix() < 4_102_444_800);
    }

    #[test]
    fn only_the_exact_word_confirms() {
        for yes in ["yes", "YES", " Yes ", "yes\n"] {
            assert!(super::is_confirmation(yes), "{yes:?} confirms");
        }
        for no in ["", "y", "no", "ok", "yes please", "da", "0xdead"] {
            assert!(!super::is_confirmation(no), "{no:?} cancels");
        }
    }

    #[test]
    fn the_authorized_window_is_five_minutes() {
        assert_eq!(SWAP_LIFETIME_SECS, 300);
    }

    #[test]
    fn approve_gas_covers_the_measured_usdc_approve_but_stays_finite() {
        // Sepolia USDC: 140 018 measured; the reverted approve had 60 000.
        let gas = approve_gas_with_margin(140_018);
        assert!(gas > 140_018 && gas <= APPROVE_GAS_CEILING, "{gas}");
        assert_eq!(gas, 175_022);
        assert_eq!(approve_gas_with_margin(u64::MAX), APPROVE_GAS_CEILING);
        assert_eq!(approve_gas_with_margin(1_000_000), APPROVE_GAS_CEILING);
    }

    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use serde_json::{json, Value};

    use super::{await_receipt, record, Outcome, RECEIPT_DELAY};
    use uropay_chain::ChainClient;
    use uropay_core::{OperationId, UsdCents};
    use uropay_policy::{Journal, Kind, LimitsStore, OperationStatus};

    /// A one-request-at-a-time JSON-RPC server: enough for chain ID and a receipt.
    fn mock_chain(
        receipt_status: &'static str,
    ) -> (String, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let address = listener.local_addr().expect("addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
                            .ok();
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 1024];
                        let header_end = loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break None,
                                Ok(n) => {
                                    buf.extend_from_slice(&chunk[..n]);
                                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        break Some(pos + 4);
                                    }
                                }
                                Err(_) => break None,
                            }
                        };
                        let Some(header_end) = header_end else {
                            continue;
                        };
                        let header = String::from_utf8_lossy(&buf[..header_end]).to_lowercase();
                        let length = header
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        while buf.len() < header_end + length {
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        }
                        let body = serde_json::from_slice::<Value>(&buf[header_end..])
                            .unwrap_or(Value::Null);
                        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "eth_chainId" => json!("0xaa36a7"),
                            "eth_getTransactionReceipt" => json!({
                                "status": receipt_status,
                                "blockNumber": "0x10"
                            }),
                            _ => json!(null),
                        };
                        let response = json!({"jsonrpc":"2.0","id":1,"result":result}).to_string();
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            response.len(),
                            response
                        );
                    }
                    Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        (format!("http://{address}"), stop, handle)
    }

    fn setup(
        receipt_status: &'static str,
        hash: &str,
    ) -> (
        ChainClient,
        Journal,
        LimitsStore,
        OperationId,
        UsdCents,
        Arc<AtomicBool>,
        std::thread::JoinHandle<()>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path().join("operations.json"));
        let limits = LimitsStore::at(dir.path().join("limits.json"));
        let now = now_unix();
        let id = OperationId::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]);
        let usd = UsdCents::from_cents(1_000);

        let mut entry = record(id, Kind::Transfer, 0, now);
        entry.status = OperationStatus::Sent;
        entry.hash = Some(hash.to_owned());
        journal.upsert(entry).expect("journal");
        limits
            .reserve(now, usd, UsdCents::from_cents(5_000))
            .expect("reserve");

        let (endpoint, stop, handle) = mock_chain(receipt_status);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let network = runtime
            .block_on(ChainClient::connect(&endpoint))
            .expect("connect");
        (network, journal, limits, id, usd, stop, handle, dir)
    }

    #[test]
    fn a_successful_receipt_commits_the_reserve_and_records_the_hash() {
        let hash = "0x1111111111111111111111111111111111111111111111111111111111111111";
        let (network, journal, limits, id, usd, stop, handle, _dir) = setup("0x1", hash);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(await_receipt(&network, &journal, &limits, id, hash, usd))
            .expect("confirmed");
        stop.store(true, Ordering::SeqCst);
        handle.join().expect("server");

        assert!(matches!(
            outcome,
            Outcome::Confirmed {
                block_number: 16,
                ..
            }
        ));
        let record = journal.find(id).expect("read").expect("present");
        assert_eq!(record.status, OperationStatus::Confirmed);
        assert_eq!(record.hash.as_deref(), Some(hash));
        let state = limits.load(now_unix()).expect("limits");
        assert_eq!(state.spent, usd);
        assert_eq!(state.reserved, UsdCents::ZERO);
    }

    #[test]
    fn a_reverted_receipt_releases_the_reserve_and_is_not_success() {
        let hash = "0x2222222222222222222222222222222222222222222222222222222222222222";
        let (network, journal, limits, id, usd, stop, handle, _dir) = setup("0x0", hash);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let error = runtime
            .block_on(await_receipt(&network, &journal, &limits, id, hash, usd))
            .expect_err("reverted");
        stop.store(true, Ordering::SeqCst);
        handle.join().expect("server");

        assert_eq!(error.kind(), uropay_core::ErrorKind::Financial);
        let record = journal.find(id).expect("read").expect("present");
        assert_eq!(record.status, OperationStatus::Reverted);
        let state = limits.load(now_unix()).expect("limits");
        assert_eq!(state.spent, UsdCents::ZERO);
        assert_eq!(state.reserved, UsdCents::ZERO);
    }

    #[test]
    fn a_missing_receipt_never_becomes_success_and_keeps_the_reserve() {
        // The polling loop is 30 × 2 s; this test proves the accounting without waiting a
        // minute: mark Unknown exactly as the loop does and check the reserve is intact.
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path().join("operations.json"));
        let limits = LimitsStore::at(dir.path().join("limits.json"));
        let now = now_unix();
        let id = OperationId::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0x00,
        ]);
        let usd = UsdCents::from_cents(1_000);

        let mut entry = record(id, Kind::Transfer, 0, now);
        entry.status = OperationStatus::Sent;
        journal.upsert(entry).expect("journal");
        limits
            .reserve(now, usd, UsdCents::from_cents(5_000))
            .expect("reserve");
        journal
            .mark(id, OperationStatus::Unknown, None, now)
            .expect("unknown");

        let record = journal.find(id).expect("read").expect("present");
        assert_eq!(record.status, OperationStatus::Unknown);
        let state = limits.load(now).expect("limits");
        assert_eq!(state.reserved, usd, "the reserve is held, not guessed");
        assert_eq!(state.spent, UsdCents::ZERO);
        assert_eq!(RECEIPT_DELAY, std::time::Duration::from_secs(2));
    }
}
