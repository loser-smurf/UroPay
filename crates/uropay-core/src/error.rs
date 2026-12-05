//! Typed errors.
//!
//! Every error UroPay produces is one enum with a fixed set of variants, so that
//! callers never have to match on strings and the compiler refuses a variant nobody
//! handled. Variants are grouped into four [`ErrorKind`]s, because different kinds
//! need different reactions:
//!
//! | Kind | Reaction |
//! |---|---|
//! | [`ErrorKind::Security`] | abort: never retry, never "fix up" and continue |
//! | [`ErrorKind::Financial`] | stop and show the user what to change |
//! | [`ErrorKind::Network`] | retry, or report the endpoint problem |
//! | [`ErrorKind::System`] | report and let the user fix the environment |
//!
//! Two rules about content, both tested:
//!
//! 1. **No secrets, no addresses.** Messages never echo keys, API keys, seed phrases,
//!    contact details or wallet addresses. Text that came from outside the process
//!    is wrapped in [`ExternalText`], which scrubs it first.
//! 2. **No swallowed context.** I/O and parsing failures keep their `#[source]`, so a
//!    failure can be traced without re-running the program.

use std::path::PathBuf;

use thiserror::Error;

use crate::redact::ExternalText;
use crate::token::Token;

/// Result alias for UroPay core operations.
pub type Result<T> = std::result::Result<T, Error>;

/// What kind of failure this is, and therefore how to react to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// A guard against doing something irreversible with the wrong parameters.
    ///
    /// Wrong network, wrong address, reused or malformed operation id. Never retried
    /// and never silently corrected: the operation simply does not happen.
    Security,
    /// The requested operation does not make sense or is not allowed by policy.
    Financial,
    /// The RPC endpoint could not answer. May be retried; for a submitted transaction
    /// the existing hash is checked first, never a new payment created.
    Network,
    /// Configuration, filesystem or platform failure. Not a blockchain problem.
    System,
}

impl ErrorKind {
    /// Stable lowercase name for logs and exit reporting.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::Financial => "financial",
            Self::Network => "network",
            Self::System => "system",
        }
    }
}

impl std::fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Everything that can go wrong on a path that may end in a signed transaction.
#[derive(Debug, Error)]
pub enum Error {
    // ----------------------------------------------------------------- security
    /// The RPC endpoint reported a chain ID other than Sepolia.
    ///
    /// This is a hard stop: no balance read, no plan and no signature is allowed
    /// after the network has been rejected.
    #[error("unsupported network: chain id {chain_id}; only Sepolia (11155111) is allowed")]
    UnsupportedNetwork {
        /// Chain ID reported by the node.
        chain_id: u64,
    },

    /// The address does not parse as a 20-byte Ethereum address.
    ///
    /// Invalid EIP-55 checksum is also reported here: a mistyped checksum almost
    /// always means a mistyped address.
    #[error(
        "invalid Ethereum address: expected 0x followed by 40 hex digits with a valid EIP-55 checksum"
    )]
    InvalidAddress,

    /// The address is the zero address, which can never receive funds.
    #[error("recipient is the zero address")]
    ZeroRecipient,

    /// The sender is the zero address: no key controls it.
    #[error("sender is the zero address")]
    ZeroSender,

    /// The action is not on the policy allowlist.
    #[error("this action is not allowed by policy")]
    ActionNotAllowed,

    /// A plan calls a contract outside the allowlist.
    #[error("a plan calls a contract that is not on the allowlist")]
    ContractNotAllowed,

    /// The plan's lifetime has passed; a fresh plan and a fresh confirmation are needed.
    #[error("the plan has expired; build a new one and confirm it again")]
    PlanExpired,

    /// This plan ID was already authorized once.
    #[error("this plan was already used; authorization is one-shot")]
    PlanReplayed,

    /// The nonce moved between planning and signing.
    #[error("the account nonce changed; build a new plan")]
    NonceChanged,

    /// The quote moved materially between planning and signing.
    #[error("the quote changed; build a new plan")]
    QuoteChanged,

    /// An operation identifier is not 32 hex digits.
    #[error("invalid operation id: expected 32 hex digits")]
    InvalidOperationId,

    /// The private key is not 32 bytes of hex that form a valid secp256k1 scalar.
    ///
    /// The message never contains the key or its length in characters: a key is a
    /// secret, and an error is a log line waiting to happen.
    #[error("invalid private key: expected 32 bytes of hex forming a secp256k1 scalar in 1..n")]
    InvalidPrivateKey,

    /// No key is stored yet.
    #[error("no wallet key is stored; import a key first")]
    KeyNotFound,

    /// A key is already stored.
    ///
    /// A second import must never overwrite the first silently: that would change which
    /// funds the user controls without them asking for it.
    #[error("a wallet key is already stored; delete it or confirm a replacement")]
    KeyAlreadyExists,

    /// The user cancelled or denied the system authorization prompt.
    ///
    /// Nothing was read, nothing was signed, nothing was spent.
    #[error("authorization was cancelled; the operation was not performed")]
    AuthCancelled,

    /// The system does not allow an authorization prompt here (headless, SSH, no UI).
    #[error("authorization prompt is not available in this session")]
    AuthUnavailable,

    /// A destructive wallet operation was requested without matching confirmation.
    ///
    /// The confirmation must name the same address the user was shown; anything else is a
    /// stale or foreign confirmation and is refused.
    #[error("confirmation does not match the wallet shown to the user; operation refused")]
    ConfirmationRequired,

    /// The keychain failed for a reason UroPay cannot classify.
    ///
    /// The detail is scrubbed before it can be displayed or logged.
    #[error("keychain operation failed: {detail}")]
    KeychainFailed {
        /// Scrubbed description of the failure.
        detail: ExternalText,
    },

    /// The address derived from the key differs from the stored one.
    ///
    /// Either the key was replaced or the stored address was tampered with. Both are
    /// refusals, never a silent "use the derived one instead".
    #[error("the key does not belong to the stored address; refusing to continue")]
    AddressMismatch,

    // ---------------------------------------------------------------- financial
    /// The amount is not a plain non-negative decimal number.
    #[error("invalid amount: expected a plain decimal number such as 12 or 1.5")]
    InvalidAmount,

    /// The amount has more fractional digits than the token supports.
    #[error("amount has more fractional digits than the token supports ({decimals} decimals)")]
    TooManyDecimals {
        /// Decimal places the token allows.
        decimals: u8,
    },

    /// The amount is zero; every operation UroPay builds moves a positive amount.
    #[error("amount must be greater than zero")]
    ZeroAmount,

    /// The sender's balance of the token is below the amount.
    ///
    /// Only the token is named, never the balance or the amount.
    #[error("not enough {token} for this transfer")]
    NotEnoughFunds {
        /// Token whose balance is short.
        token: Token,
    },

    /// The amount is affordable, but the fee is not: there is not enough ETH for gas.
    #[error("not enough ETH to cover the network fee")]
    NotEnoughForGas,

    /// The EIP-1559 tip is above the fee ceiling, which no node would accept.
    #[error("priority fee is above the maximum fee")]
    FeeInconsistent,

    /// Integer arithmetic overflowed.
    ///
    /// UroPay never silently wraps or saturates amounts.
    #[error("amount overflow")]
    Overflow,

    /// A subtraction would go below zero.
    #[error("amount underflow: not enough balance for this operation")]
    InsufficientAmount,

    /// Amounts of two different tokens were combined.
    #[error("amounts of different tokens cannot be combined or compared")]
    TokenMismatch,

    /// The token symbol is not one UroPay supports.
    #[error("unsupported token symbol; UroPay supports ETH and USDC")]
    UnknownToken,

    /// A swap used the same token on both sides.
    #[error("swap needs two different tokens")]
    SameTokenSwap,

    /// Slippage is zero, which cannot execute.
    ///
    /// A zero-tolerance swap needs the exact quoted amount and reverts on any price
    /// movement, so it is refused instead of being silently guaranteed to fail.
    #[error("slippage of 0 bps cannot execute: any price movement would revert the swap")]
    SlippageZero,

    /// The swap deadline is already in the past: the call would revert.
    #[error("swap deadline has passed")]
    DeadlineExpired,

    /// The swap deadline is further away than the hard cap.
    ///
    /// A quote that may sit on screen for hours is not a quote the user reviewed.
    #[error("swap deadline is more than {max_seconds} seconds away")]
    DeadlineTooFar {
        /// Hard cap in seconds.
        max_seconds: u64,
    },

    /// The Uniswap fee tier is not one UroPay supports.
    #[error("unsupported Uniswap fee tier: {fee}")]
    UnsupportedFeeTier {
        /// Fee in hundredths of a basis point (500 = 0.05%).
        fee: u32,
    },

    /// The payment is above the per-payment limit.
    #[error("the payment is above the per-payment limit")]
    LimitExceededPayment,

    /// The payment would exceed the daily limit, including reserved amounts.
    #[error("the daily limit is reached; reserved amounts count towards it")]
    LimitExceededDaily,

    /// The swap is above the limit for one swap.
    #[error("the swap is above the per-swap limit")]
    SwapLimitExceeded,

    /// The swap would exceed the daily swap limit, including reserved amounts.
    #[error("the daily swap limit is reached; reserved amounts count towards it")]
    SwapLimitExceededDaily,

    /// The balance changed between planning and signing.
    #[error("the balance changed; build a new plan")]
    BalanceChanged,

    /// The amount is non-zero but worth less than one cent, so limits cannot see it.
    #[error("the amount is below one cent; spending limits cannot account for it")]
    ValueBelowCent,

    /// The transaction was included but reverted.
    #[error("the transaction was included and reverted; nothing was moved")]
    ReceiptReverted,

    /// The Uniswap factory has no pool for this pair at this fee tier, or the pool is
    /// empty. A quote cannot be produced and the swap must not be attempted.
    #[error("no Uniswap pool with liquidity for this pair at fee tier {fee}")]
    PoolNotFound {
        /// Fee tier that was asked for.
        fee: u32,
    },

    /// Slippage rounding left `amountOutMinimum` at zero: the swap has no price floor.
    #[error("amountOutMinimum is zero: the swap would have no price protection")]
    ZeroMinimumOut,

    /// Slippage exceeds the hard cap.
    ///
    /// The cap cannot be raised from configuration: past it a swap is not a swap,
    /// it is a donation.
    #[error("slippage of {bps} bps exceeds the maximum of {max_bps} bps")]
    SlippageTooHigh {
        /// Requested slippage in basis points.
        bps: u16,
        /// Hard maximum in basis points.
        max_bps: u16,
    },

    /// The daily limit is below the per-payment limit.
    ///
    /// That combination can never authorize a payment the per-payment limit allows.
    #[error(
        "daily limit of {daily_cents} cents is below the per-payment limit of {per_payment_cents} cents"
    )]
    LimitsInverted {
        /// Configured per-payment limit, in cents.
        per_payment_cents: u64,
        /// Configured daily limit, in cents.
        daily_cents: u64,
    },

    // ------------------------------------------------------------------ network
    /// No RPC endpoint is configured, so there is nothing to ask.
    ///
    /// A configuration problem, not a blockchain one: retrying the same call without
    /// setting `rpc_url` cannot succeed.
    #[error("no RPC endpoint configured; set rpc_url in the configuration")]
    RpcNotConfigured,

    /// The endpoint did not answer: connection refused, DNS failure or timeout.
    ///
    /// Retryable. For an already submitted transaction, the known hash is checked
    /// before anything new is created.
    #[error("RPC endpoint unavailable: the node did not answer")]
    RpcUnavailable,

    /// The node answered with an error.
    ///
    /// The detail is scrubbed before it can be displayed or logged.
    #[error("RPC request rejected by the node (code {code}): {detail}")]
    RpcRejected {
        /// JSON-RPC error code reported by the node.
        code: i64,
        /// Scrubbed detail text.
        detail: ExternalText,
    },

    /// The node answered, but not with a JSON-RPC envelope UroPay understands.
    ///
    /// A broken bridge or a captive portal answers 200 with HTML; treating that as a
    /// transport failure would hide the real cause and invite a blind retry.
    #[error("malformed RPC response: {detail}")]
    RpcMalformed {
        /// Scrubbed description of what went wrong.
        detail: ExternalText,
    },

    /// The Gemini API key is not stored in the Keychain.
    #[error("the Gemini API key is not in the Keychain; store it first")]
    GeminiNotConfigured,

    /// The Gemini API could not be reached.
    #[error("Gemini is unavailable: the request did not complete")]
    GeminiUnavailable,

    /// Gemini answered with an error.
    ///
    /// The detail is scrubbed before it can be displayed or logged.
    #[error("Gemini rejected the request (HTTP {code}): {detail}")]
    GeminiRejected {
        /// HTTP status code.
        code: u16,
        /// Scrubbed detail text.
        detail: ExternalText,
    },

    /// The configured Gemini model does not exist or is closed to this key (HTTP 404).
    #[error("the Gemini model \"{model}\" is not available; choose another in the settings")]
    GeminiModelUnavailable {
        /// Model name; validated, so it holds no markup or secret.
        model: String,
    },

    /// Gemini refused the API key (HTTP 400 `API_KEY_INVALID`, 401, 403).
    #[error("the Gemini API key was refused; replace it in the settings")]
    GeminiKeyInvalid,

    /// Gemini rate limit (HTTP 429).
    #[error("Gemini rate limit exceeded; try again later")]
    GeminiRateLimited,

    /// Gemini is overloaded (HTTP 500/502/503/504) even after the automatic retries.
    #[error("Gemini is overloaded right now; try again in a minute")]
    GeminiOverloaded,

    /// Gemini answered without content: a safety block or another finish reason.
    #[error("Gemini declined to answer: {reason}")]
    GeminiBlocked {
        /// Scrubbed reason code from the answer, e.g. `SAFETY`.
        reason: ExternalText,
    },

    /// Gemini answered, but not with an envelope UroPay understands.
    #[error("malformed Gemini response: {detail}")]
    GeminiMalformed {
        /// Scrubbed description of what went wrong.
        detail: ExternalText,
    },

    // ------------------------------------------------------------------- voice
    /// No speech started within the activation window.
    ///
    /// Nothing was recorded and nothing was sent: the user simply did not speak.
    #[error("no speech within the start timeout; nothing was recorded")]
    VoiceNoSpeech,

    /// The recording was cancelled before it finished.
    #[error("the recording was cancelled; nothing was sent")]
    VoiceCancelled,

    /// The voice listener process could not be started or answered nonsense.
    #[error("the voice listener is unavailable: {reason}")]
    VoiceUnavailable {
        /// What exactly went wrong, as a fixed phrase.
        reason: &'static str,
    },

    /// The requested microphone does not exist.
    #[error("no microphone with that name is connected")]
    VoiceDeviceNotFound,

    // ------------------------------------------------------------------ intent
    /// The model's answer is not a supported, unambiguous intent.
    ///
    /// The reason is a fixed phrase: the model's text is untrusted and never echoed.
    #[error("the model's answer is not a supported intent: {reason}")]
    IntentInvalid {
        /// What is wrong, as a fixed phrase.
        reason: &'static str,
    },

    /// The command is none of: a transfer, a swap, the balance.
    #[error(
        "the command was not understood; say, for example, \"send Vitalik 10 dollars\", \"swap 10 USDC for ETH\" or \"show my balance\""
    )]
    CommandNotUnderstood,

    /// A transfer or a swap without the recipient or the amount. Nothing is guessed.
    #[error("the command has no {missing}; say, for example, \"send Vitalik 10 dollars\"")]
    CommandIncomplete {
        /// `recipient` or `amount`.
        missing: &'static str,
    },

    /// A voice command named a raw address. Forty hex digits are not dictated reliably, and
    /// a model can invent a well-formed one, so a spoken address is never trusted.
    #[error(
        "an address is not accepted by voice; add a contact or say an ENS name, or use `uropay send --to`"
    )]
    SpokenAddressRejected,

    /// The amount understood differs from the number in the transcript of the same audio.
    #[error("the amount was heard differently in two readings; repeat the command")]
    AmountMismatch {
        /// The amount that was understood, for the message.
        understood: String,
    },

    /// A transfer or a swap whose amount could not be checked against what was said,
    /// because the transcript of the same audio did not come back.
    #[error("the amount could not be checked against what was said; repeat the command")]
    AmountUnverified,

    /// No contact with that name exists locally.
    #[error("no contact with that name in the local address book")]
    ContactNotFound,

    /// A contact name matches more than one address; the user has to choose.
    #[error("that name matches {count} contacts; choose one")]
    ContactAmbiguous {
        /// How many contacts matched.
        count: usize,
    },

    /// The command's audio is larger than the accepted limit.
    #[error("the audio command is larger than the {max_bytes} byte limit")]
    AudioTooLarge {
        /// Limit that was exceeded.
        max_bytes: usize,
    },

    /// An ENS name does not resolve on Sepolia.
    #[error("the ENS name does not resolve on Sepolia")]
    EnsNotFound,

    /// An ENS name resolved to a different address than the one the user confirmed.
    #[error("the ENS name now resolves to another address; confirm the new address first")]
    EnsChanged,

    // ------------------------------------------------------------------- system
    /// Another UroPay operation holds the wallet lock.
    #[error("another operation is in progress for this wallet; try again when it finishes")]
    LockUnavailable,

    /// `$HOME` is not set, so the configuration location is unknown.
    #[error("cannot locate the configuration directory: HOME is not set")]
    ConfigHomeUnknown,

    /// The configuration path has no usable parent directory.
    #[error("invalid configuration path: it must point inside a directory")]
    ConfigPathInvalid,

    /// A configuration file written by a newer UroPay was found.
    #[error(
        "unsupported configuration version {found}; this build understands version {supported}"
    )]
    UnsupportedConfigVersion {
        /// Version found in the file.
        found: u32,
        /// Version this build understands.
        supported: u32,
    },

    /// The RPC endpoint URL is not a plain `https://` (or local loopback) endpoint.
    ///
    /// Rejected because a URL with an embedded API key is a secret and belongs in
    /// the Keychain, while anything else in the clear is a downgrade.
    #[error(
        "invalid RPC URL: expected an https:// endpoint or a local loopback address, without embedded credentials"
    )]
    InvalidRpcUrl,

    /// The RPC URL answers with a web page (HTML), not JSON-RPC: a block explorer such as
    /// sepolia.etherscan.io or a website, not a node.
    #[error(
        "the RPC URL is a web page, not a JSON-RPC node (a block explorer such as sepolia.etherscan.io?): set a Sepolia node URL, or clear it to use the default node"
    )]
    RpcNotJsonRpc,

    /// The configuration file could not be read.
    #[error("cannot read configuration at {path}: {source}")]
    ConfigRead {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The configuration file could not be parsed or failed validation.
    #[error("cannot parse configuration at {path}: {source}")]
    ConfigParse {
        /// File that failed.
        path: PathBuf,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },

    /// The configuration could not be encoded.
    #[error("cannot encode configuration for {path}: {source}")]
    ConfigEncode {
        /// File that was being written.
        path: PathBuf,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },

    /// The configuration file could not be written.
    #[error("cannot write configuration at {path}: {source}")]
    ConfigWrite {
        /// File or temporary file that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// File permissions could not be restricted.
    #[error("cannot restrict permissions to {mode:o} on {path}: {source}")]
    ConfigPermissions {
        /// File or directory that failed.
        path: PathBuf,
        /// Intended mode.
        mode: u32,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The wallet state file could not be read.
    #[error("cannot read wallet state at {path}: {source}")]
    StateRead {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The wallet state file could not be parsed.
    #[error("cannot parse wallet state at {path}: {source}")]
    StateParse {
        /// File that failed.
        path: PathBuf,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },

    /// The wallet state file could not be written.
    #[error("cannot write wallet state at {path}: {source}")]
    StateWrite {
        /// File or temporary file that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The wallet state is not acceptable.
    #[error("invalid wallet state: {reason}")]
    StateInvalid {
        /// What exactly is wrong.
        reason: &'static str,
    },

    /// Importing from macOS Contacts failed or is not permitted.
    #[error("cannot import macOS Contacts: {reason}")]
    ContactsImport {
        /// What exactly went wrong, as a fixed phrase.
        reason: &'static str,
    },

    /// The local address book could not be read.
    #[error("cannot read the address book at {path}: {source}")]
    ContactsRead {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The local address book could not be parsed.
    #[error("cannot parse the address book at {path}: {source}")]
    ContactsParse {
        /// File that failed.
        path: PathBuf,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },

    /// The local address book could not be written.
    #[error("cannot write the address book at {path}: {source}")]
    ContactsWrite {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The local address book contains an invalid entry.
    #[error("invalid address book: {reason}")]
    ContactsInvalid {
        /// What exactly is wrong.
        reason: &'static str,
    },

    /// The command's audio file could not be read.
    #[error("cannot read the audio command at {path}: {source}")]
    AudioRead {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// A settings value is not one of the accepted options.
    #[error("invalid setting: {reason}")]
    SettingInvalid {
        /// What exactly is wrong, as a fixed phrase.
        reason: &'static str,
    },

    /// The target platform has no private-file permissions to enforce.
    #[error("this platform does not support restricting configuration file permissions")]
    UnsupportedPlatform,
}

impl Error {
    /// The message in the interface language.
    ///
    /// `En` is exactly [`Display`](std::fmt::Display); `Ru` translates the message without
    /// changing what it says. Free-form technical details from the outside world stay in
    /// their original text and remain scrubbed.
    #[must_use]
    pub fn localized(&self, locale: crate::config::Locale) -> String {
        use crate::config::Locale;

        if locale == Locale::En {
            return self.to_string();
        }

        match self {
            Self::UnsupportedNetwork { chain_id } => {
                format!("неподдерживаемая сеть {chain_id}: UroPay работает только в Sepolia")
            }
            Self::InvalidAddress => "неверный адрес Ethereum".to_owned(),
            Self::ZeroRecipient => "адрес получателя не может быть нулевым".to_owned(),
            Self::ZeroSender => "адрес отправителя не может быть нулевым".to_owned(),
            Self::ActionNotAllowed => "такое действие запрещено".to_owned(),
            Self::ContractNotAllowed => "этот контракт не разрешён".to_owned(),
            Self::PlanExpired => "срок действия плана истёк".to_owned(),
            Self::PlanReplayed => "этот план уже использован".to_owned(),
            Self::NonceChanged => "nonce изменился с момента плана".to_owned(),
            Self::QuoteChanged => "котировка изменилась с момента плана".to_owned(),
            Self::InvalidOperationId => "неверный идентификатор операции".to_owned(),
            Self::InvalidPrivateKey => "неверный приватный ключ".to_owned(),
            Self::KeyNotFound => "ключ кошелька не найден".to_owned(),
            Self::KeyAlreadyExists => "ключ кошелька уже существует".to_owned(),
            Self::AuthCancelled => "авторизация отменена; операция не выполнена".to_owned(),
            Self::AuthUnavailable => "авторизация недоступна".to_owned(),
            Self::ConfirmationRequired => "нужно подтверждение пользователя".to_owned(),
            Self::KeychainFailed { detail } => format!("ошибка Keychain: {detail}"),
            Self::AddressMismatch => "адрес не совпадает с ключом".to_owned(),
            Self::InvalidAmount => "неверная сумма".to_owned(),
            Self::TooManyDecimals { decimals } => {
                format!("слишком много знаков после запятой: максимум {decimals}")
            }
            Self::ZeroAmount => "сумма не может быть нулевой".to_owned(),
            Self::NotEnoughFunds { token } => format!("недостаточно {token} для перевода"),
            Self::NotEnoughForGas => "недостаточно ETH для комиссии".to_owned(),
            Self::FeeInconsistent => "комиссия несогласована".to_owned(),
            Self::Overflow => "переполнение при расчёте".to_owned(),
            Self::InsufficientAmount => "сумма слишком мала".to_owned(),
            Self::TokenMismatch => "токен не совпадает".to_owned(),
            Self::UnknownToken => "неизвестный токен".to_owned(),
            Self::SameTokenSwap => "нельзя обменять токен сам на себя".to_owned(),
            Self::SlippageZero => "проскальзывание не может быть нулевым".to_owned(),
            Self::DeadlineExpired => "срок транзакции истёк".to_owned(),
            Self::DeadlineTooFar { max_seconds } => {
                format!("срок слишком далеко: максимум {max_seconds} секунд")
            }
            Self::UnsupportedFeeTier { fee } => format!("неподдерживаемый fee tier {fee}"),
            Self::LimitExceededPayment => "платёж превышает лимит на операцию".to_owned(),
            Self::LimitExceededDaily => "платёж превышает дневной лимит".to_owned(),
            Self::SwapLimitExceeded => "обмен превышает лимит на один обмен".to_owned(),
            Self::SwapLimitExceededDaily => "обмен превышает дневной лимит обменов".to_owned(),
            Self::BalanceChanged => "баланс изменился с момента плана".to_owned(),
            Self::ValueBelowCent => "стоимость ниже одного цента".to_owned(),
            Self::ReceiptReverted => "транзакция отменена сетью (revert)".to_owned(),
            Self::PoolNotFound { fee } => format!("пул с fee tier {fee} не найден"),
            Self::ZeroMinimumOut => "минимум на выходе не может быть нулевым".to_owned(),
            Self::SlippageTooHigh { bps, max_bps } => {
                format!("проскальзывание {bps} bps выше предела {max_bps} bps")
            }
            Self::LimitsInverted {
                per_payment_cents,
                daily_cents,
            } => format!(
                "дневной лимит {daily_cents} центов ниже разового {per_payment_cents} центов"
            ),
            Self::RpcNotConfigured => "RPC-эндпоинт не настроен".to_owned(),
            Self::RpcUnavailable => "RPC-эндпоинт недоступен: узел не ответил".to_owned(),
            Self::RpcRejected { code, detail } => {
                format!("узел отклонил запрос (код {code}): {detail}")
            }
            Self::RpcMalformed { detail } => format!("некорректный ответ RPC: {detail}"),
            Self::GeminiNotConfigured => "ключ Gemini API не найден в Keychain".to_owned(),
            Self::GeminiUnavailable => "Gemini недоступен: запрос не завершился".to_owned(),
            Self::GeminiRejected { code, detail } => {
                format!("Gemini отклонил запрос (HTTP {code}): {detail}")
            }
            Self::GeminiMalformed { detail } => format!("некорректный ответ Gemini: {detail}"),
            Self::GeminiModelUnavailable { model } => {
                format!("модель Gemini «{model}» недоступна; выберите другую в настройках")
            }
            Self::GeminiKeyInvalid => {
                "ключ Gemini API отклонён; замените его в настройках".to_owned()
            }
            Self::GeminiRateLimited => {
                "превышен лимит запросов Gemini; попробуйте позже".to_owned()
            }
            Self::GeminiOverloaded => {
                "Gemini сейчас перегружен (повторил запрос, не помогло); попробуйте через минуту"
                    .to_owned()
            }
            Self::GeminiBlocked { reason } => format!("Gemini отказался отвечать: {reason}"),
            Self::VoiceNoSpeech => "речь не началась вовремя; запись не сделана".to_owned(),
            Self::VoiceCancelled => "запись отменена; ничего не отправлено".to_owned(),
            Self::VoiceUnavailable { reason } => format!("голосовой ввод недоступен: {reason}"),
            Self::VoiceDeviceNotFound => "микрофон с таким именем не найден".to_owned(),
            Self::IntentInvalid { reason } => format!("команда не распознана: {reason}"),
            Self::CommandNotUnderstood => "не понял команду. Например: «переведи Виталику 10 \
                долларов», «обменяй 10 USDC на эфир», «покажи баланс»"
                .to_owned(),
            Self::CommandIncomplete { missing } => match *missing {
                "recipient" => {
                    "не сказано, кому перевести. Например: «переведи Виталику 10 долларов»"
                        .to_owned()
                }
                _ => "не сказана сумма. Например: «переведи Виталику 10 долларов»".to_owned(),
            },
            Self::SpokenAddressRejected => "адрес голосом не принимается: добавьте контакт \
                или скажите ENS-имя, либо используйте `uropay send --to`"
                .to_owned(),
            Self::AmountMismatch { understood } => {
                format!("сумма расслышана по-разному (понято {understood}); повторите команду")
            }
            Self::AmountUnverified => {
                "сумму не удалось сверить со сказанным; повторите команду".to_owned()
            }
            Self::ContactNotFound => "контакт с таким именем не найден".to_owned(),
            Self::ContactAmbiguous { count } => {
                format!("имя совпадает с {count} контактами; выберите один")
            }
            Self::AudioTooLarge { max_bytes } => {
                format!("аудио больше предела {max_bytes} байт")
            }
            Self::EnsNotFound => "ENS-имя не разрешается в Sepolia".to_owned(),
            Self::EnsChanged => {
                "ENS-имя теперь указывает на другой адрес; нужно новое подтверждение".to_owned()
            }
            Self::LockUnavailable => "другая операция уже выполняется; повторите позже".to_owned(),
            Self::ConfigHomeUnknown => "каталог конфигурации неизвестен: HOME не задан".to_owned(),
            Self::ConfigPathInvalid => "неверный путь конфигурации".to_owned(),
            Self::UnsupportedConfigVersion { found, supported } => {
                format!("версия конфигурации {found} не поддерживается; нужна {supported}")
            }
            Self::InvalidRpcUrl => "неверный RPC URL: нужен https без учётных данных".to_owned(),
            Self::RpcNotJsonRpc => "адрес RPC — веб-страница, а не узел JSON-RPC (обозреватель блоков вроде sepolia.etherscan.io?): укажите адрес узла Sepolia или очистите поле — будет узел по умолчанию".to_owned(),
            Self::ConfigRead { path, source } => {
                format!(
                    "не удалось прочитать конфигурацию {}: {source}",
                    path.display()
                )
            }
            Self::ConfigParse { path, source } => {
                format!(
                    "не удалось разобрать конфигурацию {}: {source}",
                    path.display()
                )
            }
            Self::ConfigEncode { path, source } => {
                format!(
                    "не удалось закодировать конфигурацию {}: {source}",
                    path.display()
                )
            }
            Self::ConfigWrite { path, source } => {
                format!(
                    "не удалось записать конфигурацию {}: {source}",
                    path.display()
                )
            }
            Self::ConfigPermissions { path, mode, source } => format!(
                "не удалось ограничить права до {mode:o} на {}: {source}",
                path.display()
            ),
            Self::StateRead { path, source } => {
                format!(
                    "не удалось прочитать состояние {}: {source}",
                    path.display()
                )
            }
            Self::StateParse { path, source } => {
                format!(
                    "не удалось разобрать состояние {}: {source}",
                    path.display()
                )
            }
            Self::StateWrite { path, source } => {
                format!("не удалось записать состояние {}: {source}", path.display())
            }
            Self::StateInvalid { reason } => format!("некорректное состояние: {reason}"),
            Self::ContactsImport { reason } => {
                format!("не удалось импортировать macOS Contacts: {reason}")
            }
            Self::ContactsRead { path, source } => {
                format!(
                    "не удалось прочитать адресную книгу {}: {source}",
                    path.display()
                )
            }
            Self::ContactsParse { path, source } => {
                format!(
                    "не удалось разобрать адресную книгу {}: {source}",
                    path.display()
                )
            }
            Self::ContactsWrite { path, source } => {
                format!(
                    "не удалось записать адресную книгу {}: {source}",
                    path.display()
                )
            }
            Self::ContactsInvalid { reason } => format!("некорректная адресная книга: {reason}"),
            Self::AudioRead { path, source } => {
                format!("не удалось прочитать аудио {}: {source}", path.display())
            }
            Self::SettingInvalid { reason } => format!("неверная настройка: {reason}"),
            Self::UnsupportedPlatform => {
                "платформа не поддерживает приватные права на файлы".to_owned()
            }
        }
    }

    /// The kind of failure, and therefore how to react to it.
    ///
    /// The `match` is exhaustive on purpose: adding a variant without classifying it
    /// does not compile.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::UnsupportedNetwork { .. }
            | Self::InvalidAddress
            | Self::ZeroRecipient
            | Self::InvalidOperationId
            | Self::ZeroSender
            | Self::ActionNotAllowed
            | Self::ContractNotAllowed
            | Self::PlanExpired
            | Self::PlanReplayed
            | Self::NonceChanged
            | Self::QuoteChanged
            | Self::InvalidPrivateKey
            | Self::AddressMismatch
            | Self::KeyAlreadyExists
            | Self::AuthCancelled
            | Self::ConfirmationRequired
            | Self::IntentInvalid { .. }
            | Self::VoiceCancelled
            | Self::ContactNotFound
            | Self::SpokenAddressRejected
            | Self::AmountMismatch { .. }
            | Self::AmountUnverified
            | Self::ContactAmbiguous { .. }
            | Self::AudioTooLarge { .. }
            | Self::EnsNotFound
            | Self::EnsChanged => ErrorKind::Security,

            Self::InvalidAmount
            | Self::TooManyDecimals { .. }
            | Self::ZeroAmount
            | Self::NotEnoughFunds { .. }
            | Self::NotEnoughForGas
            | Self::FeeInconsistent
            | Self::DeadlineExpired
            | Self::DeadlineTooFar { .. }
            | Self::UnsupportedFeeTier { .. }
            | Self::LimitExceededPayment
            | Self::LimitExceededDaily
            | Self::CommandNotUnderstood
            | Self::CommandIncomplete { .. }
            | Self::SwapLimitExceeded
            | Self::SwapLimitExceededDaily
            | Self::BalanceChanged
            | Self::ValueBelowCent
            | Self::VoiceNoSpeech
            | Self::ReceiptReverted
            | Self::PoolNotFound { .. }
            | Self::ZeroMinimumOut
            | Self::Overflow
            | Self::InsufficientAmount
            | Self::TokenMismatch
            | Self::UnknownToken
            | Self::SameTokenSwap
            | Self::SlippageZero
            | Self::SlippageTooHigh { .. }
            | Self::LimitsInverted { .. } => ErrorKind::Financial,

            Self::RpcUnavailable
            | Self::RpcRejected { .. }
            | Self::RpcMalformed { .. }
            | Self::GeminiUnavailable
            | Self::GeminiRejected { .. }
            | Self::GeminiMalformed { .. }
            | Self::GeminiRateLimited
            | Self::GeminiOverloaded
            | Self::GeminiBlocked { .. } => ErrorKind::Network,

            Self::RpcNotConfigured
            | Self::LockUnavailable
            | Self::KeyNotFound
            | Self::AuthUnavailable
            | Self::KeychainFailed { .. }
            | Self::StateRead { .. }
            | Self::StateParse { .. }
            | Self::StateWrite { .. }
            | Self::StateInvalid { .. }
            | Self::ConfigHomeUnknown
            | Self::ConfigPathInvalid
            | Self::UnsupportedConfigVersion { .. }
            | Self::InvalidRpcUrl
            | Self::RpcNotJsonRpc
            | Self::ConfigRead { .. }
            | Self::ConfigParse { .. }
            | Self::ConfigEncode { .. }
            | Self::ConfigWrite { .. }
            | Self::ConfigPermissions { .. }
            | Self::SettingInvalid { .. }
            | Self::GeminiNotConfigured
            | Self::GeminiModelUnavailable { .. }
            | Self::GeminiKeyInvalid
            | Self::VoiceUnavailable { .. }
            | Self::VoiceDeviceNotFound
            | Self::ContactsRead { .. }
            | Self::ContactsImport { .. }
            | Self::ContactsParse { .. }
            | Self::ContactsWrite { .. }
            | Self::ContactsInvalid { .. }
            | Self::AudioRead { .. }
            | Self::UnsupportedPlatform => ErrorKind::System,
        }
    }

    /// Whether repeating the same call could succeed.
    ///
    /// Only a transport failure qualifies. A security error is never retryable, and a
    /// financial one needs the user to change the request.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(self, Self::RpcUnavailable)
    }

    /// Process exit code that tells the four kinds apart.
    ///
    /// Stable across releases so a script or a demo wrapper can rely on it.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self.kind() {
            ErrorKind::System => 1,
            ErrorKind::Financial => 2,
            ErrorKind::Security => 3,
            ErrorKind::Network => 4,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{Error, ErrorKind};
    use crate::redact::ExternalText;
    use crate::token::Token;

    #[test]
    fn planning_errors_are_financial_and_name_no_amounts() {
        let funds = Error::NotEnoughFunds { token: Token::Usdc }.to_string();
        assert!(
            funds.contains("USDC"),
            "the token is useful to the user: {funds}"
        );
        assert!(
            !funds.contains("10"),
            "no amounts or balances in the message: {funds}"
        );

        for error in [Error::NotEnoughForGas, Error::FeeInconsistent] {
            assert_eq!(error.kind(), ErrorKind::Financial);
            assert_eq!(error.exit_code(), 2);
            assert!(!error.is_retryable());
        }
    }

    #[test]
    fn localized_messages_change_language_but_not_meaning() {
        use crate::config::Locale;

        let cases = [
            Error::InvalidAddress,
            Error::LimitExceededDaily,
            Error::CommandNotUnderstood,
            Error::CommandIncomplete {
                missing: "recipient",
            },
            Error::CommandIncomplete { missing: "amount" },
            Error::RpcUnavailable,
            Error::VoiceNoSpeech,
            Error::ContactNotFound,
            Error::SpokenAddressRejected,
            Error::AmountMismatch {
                understood: "1 USDC".to_owned(),
            },
            Error::AmountUnverified,
            Error::PlanReplayed,
        ];
        for error in cases {
            let en = error.localized(Locale::En);
            let ru = error.localized(Locale::Ru);
            assert_eq!(en, error.to_string());
            assert_ne!(en, ru, "{error}");
            assert!(!ru.contains("0x"), "{ru}");
            assert!(!ru.contains("\n"), "{ru}");
        }
        assert_eq!(
            Error::InvalidAddress.localized(Locale::Ru),
            "неверный адрес Ethereum"
        );
    }

    #[test]
    fn policy_errors_split_into_security_and_financial() {
        for error in [
            Error::ActionNotAllowed,
            Error::ContractNotAllowed,
            Error::PlanExpired,
            Error::PlanReplayed,
            Error::NonceChanged,
            Error::QuoteChanged,
        ] {
            assert_eq!(error.kind(), ErrorKind::Security, "{error}");
            assert_eq!(error.exit_code(), 3);
            assert!(!error.is_retryable());
        }

        for error in [
            Error::LimitExceededPayment,
            Error::LimitExceededDaily,
            Error::SwapLimitExceeded,
            Error::SwapLimitExceededDaily,
            Error::BalanceChanged,
            Error::ValueBelowCent,
            Error::ReceiptReverted,
        ] {
            assert_eq!(error.kind(), ErrorKind::Financial, "{error}");
            assert_eq!(error.exit_code(), 2);
            assert!(!error.is_retryable());
        }

        assert_eq!(Error::LockUnavailable.kind(), ErrorKind::System);
        assert_eq!(Error::LockUnavailable.exit_code(), 1);
        assert!(!Error::LockUnavailable.is_retryable());
    }

    #[test]
    fn swap_preconditions_are_financial_errors() {
        for error in [
            Error::DeadlineExpired,
            Error::DeadlineTooFar { max_seconds: 300 },
            Error::UnsupportedFeeTier { fee: 1234 },
            Error::PoolNotFound { fee: 3_000 },
            Error::ZeroMinimumOut,
        ] {
            assert_eq!(error.kind(), ErrorKind::Financial);
            assert_eq!(error.exit_code(), 2);
            assert!(!error.is_retryable());
        }
    }

    #[test]
    fn a_zero_sender_is_a_security_stop() {
        assert_eq!(Error::ZeroSender.kind(), ErrorKind::Security);
        assert_eq!(Error::ZeroSender.exit_code(), 3);
    }

    #[test]
    fn unsupported_network_message_names_both_chain_ids() {
        let message = Error::UnsupportedNetwork { chain_id: 1 }.to_string();
        assert!(message.contains('1'));
        assert!(message.contains("11155111"));
    }

    #[test]
    fn a_missing_endpoint_is_a_system_error_and_is_not_retryable() {
        assert_eq!(Error::RpcNotConfigured.kind(), ErrorKind::System);
        assert_eq!(Error::RpcNotConfigured.exit_code(), 1);
        assert!(!Error::RpcNotConfigured.is_retryable());
    }

    #[test]
    fn address_error_does_not_echo_the_input() {
        let message = Error::InvalidAddress.to_string();
        assert!(!message.contains("0xdead"));
    }

    #[test]
    fn key_errors_do_not_echo_the_key() {
        let private_key = Error::InvalidPrivateKey.to_string();
        assert!(!private_key.contains("deadbeef"));
        assert!(
            !private_key.contains("64"),
            "no hint about the expected input length: {private_key}"
        );

        let mismatch = Error::AddressMismatch.to_string();
        assert!(!mismatch.contains("0x"));
    }

    #[test]
    fn kinds_cover_all_four_categories() {
        assert_eq!(
            Error::UnsupportedNetwork { chain_id: 1 }.kind(),
            ErrorKind::Security,
            "a wrong chain is a security guard, not a network hiccup"
        );
        assert_eq!(Error::InvalidAddress.kind(), ErrorKind::Security);
        assert_eq!(Error::InvalidOperationId.kind(), ErrorKind::Security);
        assert_eq!(Error::InvalidPrivateKey.kind(), ErrorKind::Security);
        assert_eq!(Error::KeyAlreadyExists.kind(), ErrorKind::Security);
        assert_eq!(Error::AuthCancelled.kind(), ErrorKind::Security);
        assert_eq!(Error::ConfirmationRequired.kind(), ErrorKind::Security);
        assert_eq!(
            Error::AddressMismatch.kind(),
            ErrorKind::Security,
            "a key that does not match the stored address is a security stop"
        );

        assert_eq!(Error::ZeroAmount.kind(), ErrorKind::Financial);
        assert_eq!(
            Error::SlippageTooHigh {
                bps: 900,
                max_bps: 500
            }
            .kind(),
            ErrorKind::Financial
        );

        assert_eq!(Error::RpcUnavailable.kind(), ErrorKind::Network);
        assert_eq!(
            Error::RpcMalformed {
                detail: ExternalText::new("not a JSON-RPC envelope")
            }
            .kind(),
            ErrorKind::Network
        );

        assert_eq!(Error::ConfigHomeUnknown.kind(), ErrorKind::System);
    }

    #[test]
    fn only_transport_failures_are_retryable() {
        assert!(Error::RpcUnavailable.is_retryable());
        assert!(!Error::InvalidAddress.is_retryable());
        assert!(!Error::RpcRejected {
            code: -32000,
            detail: ExternalText::new("execution reverted"),
        }
        .is_retryable());
    }

    #[test]
    fn exit_codes_distinguish_the_four_kinds() {
        assert_eq!(Error::ConfigPathInvalid.exit_code(), 1);
        assert_eq!(Error::ZeroAmount.exit_code(), 2);
        assert_eq!(Error::InvalidAddress.exit_code(), 3);
        assert_eq!(Error::RpcUnavailable.exit_code(), 4);
    }

    #[test]
    fn rpc_details_are_scrubbed_by_construction() {
        let error = Error::RpcRejected {
            code: -32000,
            detail: ExternalText::new(
                "failed calling https://eth-sepolia.g.alchemy.com/v2/SUPERSECRETKEY",
            ),
        };

        let message = error.to_string();
        assert!(!message.contains("SUPERSECRETKEY"));
        assert!(message.contains("<endpoint>"));
    }
}
