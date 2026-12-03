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

    /// An operation identifier is not 32 hex digits.
    #[error("invalid operation id: expected 32 hex digits")]
    InvalidOperationId,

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

    // ------------------------------------------------------------------- system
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

    /// The target platform has no private-file permissions to enforce.
    #[error("this platform does not support restricting configuration file permissions")]
    UnsupportedPlatform,
}

impl Error {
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
            | Self::InvalidOperationId => ErrorKind::Security,

            Self::InvalidAmount
            | Self::TooManyDecimals { .. }
            | Self::ZeroAmount
            | Self::Overflow
            | Self::InsufficientAmount
            | Self::TokenMismatch
            | Self::UnknownToken
            | Self::SameTokenSwap
            | Self::SlippageZero
            | Self::SlippageTooHigh { .. }
            | Self::LimitsInverted { .. } => ErrorKind::Financial,

            Self::RpcUnavailable | Self::RpcRejected { .. } => ErrorKind::Network,

            Self::ConfigHomeUnknown
            | Self::ConfigPathInvalid
            | Self::UnsupportedConfigVersion { .. }
            | Self::InvalidRpcUrl
            | Self::ConfigRead { .. }
            | Self::ConfigParse { .. }
            | Self::ConfigEncode { .. }
            | Self::ConfigWrite { .. }
            | Self::ConfigPermissions { .. }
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

    #[test]
    fn unsupported_network_message_names_both_chain_ids() {
        let message = Error::UnsupportedNetwork { chain_id: 1 }.to_string();
        assert!(message.contains('1'));
        assert!(message.contains("11155111"));
    }

    #[test]
    fn address_error_does_not_echo_the_input() {
        let message = Error::InvalidAddress.to_string();
        assert!(!message.contains("0xdead"));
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
