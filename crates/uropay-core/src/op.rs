//! Financial operations UroPay can perform.
//!
//! These are *intents at rest*: what the user asked for, already flattened into
//! integers and typed addresses. Nothing here touches the network or the key.
//!
//! A `TransferAction` or `SwapAction` is not yet a transaction. Turning one into
//! calldata, gas limits and nonces is the planner's job, and every one of those
//! derived values is pinned into an immutable plan before the user sees it.

use std::fmt;

use crate::address::Recipient;
use crate::error::{Error, Result};
use crate::money::TokenAmount;
use crate::token::Token;

/// Hard cap on acceptable slippage: 5%.
///
/// The MVP quotes at 1% (`ROADMAP.md`, 3.6). This is the ceiling the policy layer
/// may never raise, whatever a configuration file or a model says.
pub const MAX_SLIPPAGE_BPS: u16 = 500;

/// Identifier of a planned operation.
///
/// Random 128-bit value generated once per plan and pinned to every subsequent
/// step (authorization, submission, receipt). It is what makes authorization
/// one-shot: a confirmation is bound to an ID and an ID is used at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OperationId([u8; 16]);

impl OperationId {
    /// Builds an ID from raw bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// The raw bytes.
    #[must_use]
    pub const fn as_bytes(self) -> [u8; 16] {
        self.0
    }

    /// Parses 32 hex digits, with or without a `0x` prefix.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidOperationId`] for wrong length or non-hex input.
    pub fn from_hex(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        let body = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);

        if body.len() != 32 {
            return Err(Error::InvalidOperationId);
        }

        let mut bytes = [0u8; 16];
        for (slot, chunk) in bytes.iter_mut().zip(body.as_bytes().chunks_exact(2)) {
            let [high, low] = chunk else {
                return Err(Error::InvalidOperationId);
            };
            *slot = (hex_digit(*high)? << 4) | hex_digit(*low)?;
        }

        Ok(Self(bytes))
    }

    /// A derived ID for one transaction inside a plan.
    ///
    /// A plan can need more than one transaction (approve, then swap). Each gets its own
    /// journal record so a lost answer about one of them cannot hide the other; the tag
    /// keeps them distinct and reproducible.
    #[must_use]
    pub fn child(self, tag: u8) -> Self {
        let mut material = Vec::with_capacity(17);
        material.extend_from_slice(&self.0);
        material.push(tag);

        let digest = alloy_primitives::keccak256(&material);
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        Self(id)
    }

    /// Lowercase hex, no prefix. Used as the key in local operation state.
    #[must_use]
    pub fn to_hex(self) -> String {
        use std::fmt::Write as _;

        let mut out = String::with_capacity(32);
        for byte in self.0 {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }
}

fn hex_digit(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::InvalidOperationId),
    }
}

impl fmt::Display for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// A move of tokens from the user's wallet to a recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferAction {
    /// Token being sent.
    pub token: Token,
    /// Where it goes.
    pub to: Recipient,
    /// How much, in base units of `token`.
    pub amount: TokenAmount,
}

impl TransferAction {
    /// Checks the action is internally consistent and non-trivial.
    ///
    /// # Errors
    ///
    /// - [`Error::TokenMismatch`] if the amount is denominated in another token;
    /// - [`Error::ZeroAmount`] if nothing would move.
    pub fn validate(&self) -> Result<()> {
        if self.amount.token() != self.token {
            return Err(Error::TokenMismatch);
        }
        if self.amount.is_zero() {
            return Err(Error::ZeroAmount);
        }
        Ok(())
    }
}

/// An exact-input swap on Uniswap v3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapAction {
    /// Token sold.
    pub token_in: Token,
    /// Token bought.
    pub token_out: Token,
    /// Exact amount sold.
    pub amount_in: TokenAmount,
    /// Floor on the amount received, derived from the quote and `slippage_bps`.
    pub min_amount_out: TokenAmount,
    /// Tolerated slippage in basis points.
    pub slippage_bps: u16,
    /// Unix timestamp after which the swap must not execute.
    pub deadline_unix: u64,
}

impl SwapAction {
    /// Checks the action is internally consistent.
    ///
    /// # Errors
    ///
    /// - [`Error::SameTokenSwap`] if both sides are the same token;
    /// - [`Error::TokenMismatch`] if an amount is denominated in the wrong token;
    /// - [`Error::ZeroAmount`] if the input amount is zero;
    /// - [`Error::SlippageTooHigh`] above [`MAX_SLIPPAGE_BPS`].
    pub fn validate(&self) -> Result<()> {
        if self.token_in == self.token_out {
            return Err(Error::SameTokenSwap);
        }
        if self.amount_in.token() != self.token_in || self.min_amount_out.token() != self.token_out
        {
            return Err(Error::TokenMismatch);
        }
        if self.amount_in.is_zero() {
            return Err(Error::ZeroAmount);
        }
        if self.slippage_bps > MAX_SLIPPAGE_BPS {
            return Err(Error::SlippageTooHigh {
                bps: self.slippage_bps,
                max_bps: MAX_SLIPPAGE_BPS,
            });
        }
        Ok(())
    }

    /// Whether the deadline has passed at `now_unix`.
    #[must_use]
    pub const fn is_expired(&self, now_unix: u64) -> bool {
        now_unix >= self.deadline_unix
    }
}

/// A validated user intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Send tokens to a recipient.
    Transfer(TransferAction),
    /// Swap one token for another.
    Swap(SwapAction),
}

impl Action {
    /// Checks the wrapped action.
    ///
    /// # Errors
    ///
    /// Propagates the errors of [`TransferAction::validate`] and
    /// [`SwapAction::validate`].
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Transfer(action) => action.validate(),
            Self::Swap(action) => action.validate(),
        }
    }

    /// Stable name for logs and UI.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Transfer(_) => "transfer",
            Self::Swap(_) => "swap",
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use alloy_primitives::U256;

    use super::{Action, OperationId, SwapAction, TransferAction, MAX_SLIPPAGE_BPS};
    use crate::address::Recipient;
    use crate::error::Error;
    use crate::money::TokenAmount;
    use crate::token::Token;

    const RECIPIENT: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";

    fn recipient() -> Recipient {
        RECIPIENT.parse().expect("valid recipient")
    }

    fn usdc(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Usdc, U256::from(raw))
    }

    fn eth(raw: u64) -> TokenAmount {
        TokenAmount::from_base_units(Token::Eth, U256::from(raw))
    }

    fn transfer(amount: TokenAmount) -> TransferAction {
        TransferAction {
            token: Token::Usdc,
            to: recipient(),
            amount,
        }
    }

    fn swap(slippage_bps: u16) -> SwapAction {
        SwapAction {
            token_in: Token::Eth,
            token_out: Token::Usdc,
            amount_in: eth(1_000_000_000_000_000_000),
            min_amount_out: usdc(2_900_000),
            slippage_bps,
            deadline_unix: 1_700_000_300,
        }
    }

    #[test]
    fn a_valid_transfer_passes() {
        assert!(transfer(usdc(5_000_000)).validate().is_ok());
        assert_eq!(Action::Transfer(transfer(usdc(1))).kind(), "transfer");
    }

    #[test]
    fn a_zero_transfer_is_refused() {
        assert!(matches!(
            transfer(usdc(0)).validate(),
            Err(Error::ZeroAmount)
        ));
    }

    #[test]
    fn a_transfer_with_the_wrong_token_amount_is_refused() {
        let mut action = transfer(usdc(1));
        action.token = Token::Eth;
        assert!(matches!(action.validate(), Err(Error::TokenMismatch)));
    }

    #[test]
    fn a_valid_swap_passes() {
        assert!(swap(100).validate().is_ok());
        assert_eq!(Action::Swap(swap(100)).kind(), "swap");
    }

    #[test]
    fn a_same_token_swap_is_refused() {
        let mut action = swap(100);
        action.token_out = Token::Eth;
        assert!(matches!(action.validate(), Err(Error::SameTokenSwap)));
    }

    #[test]
    fn slippage_above_the_cap_is_refused() {
        assert!(swap(MAX_SLIPPAGE_BPS).validate().is_ok());
        assert!(matches!(
            swap(MAX_SLIPPAGE_BPS + 1).validate(),
            Err(Error::SlippageTooHigh { .. })
        ));
    }

    #[test]
    fn a_zero_input_swap_is_refused() {
        let mut action = swap(100);
        action.amount_in = eth(0);
        assert!(matches!(action.validate(), Err(Error::ZeroAmount)));
    }

    #[test]
    fn swap_amounts_must_match_their_sides() {
        let mut action = swap(100);
        action.min_amount_out = eth(1);
        assert!(matches!(action.validate(), Err(Error::TokenMismatch)));
    }

    #[test]
    fn deadline_is_inclusive() {
        let action = swap(100);
        assert!(!action.is_expired(action.deadline_unix - 1));
        assert!(action.is_expired(action.deadline_unix));
        assert!(action.is_expired(action.deadline_unix + 1));
    }

    #[test]
    fn operation_id_round_trips_through_hex() {
        let id = OperationId::from_hex("0x00112233445566778899aabbccddeeff").expect("valid");
        assert_eq!(id.to_hex(), "00112233445566778899aabbccddeeff");
        assert_eq!(
            OperationId::from_hex(&id.to_hex())
                .expect("valid hex")
                .as_bytes(),
            id.as_bytes()
        );
        assert_eq!(id.to_string(), "00112233445566778899aabbccddeeff");
    }

    #[test]
    fn child_ids_are_distinct_and_stable() {
        let id = OperationId::from_hex("0x00112233445566778899aabbccddeeff").expect("valid");
        let approve = id.child(0);
        let swap = id.child(1);

        assert_ne!(approve, swap);
        assert_eq!(approve, id.child(0), "same tag, same child");
        assert_ne!(approve, id);
        assert_eq!(approve.to_hex().len(), 32);
    }

    #[test]
    fn operation_id_rejects_bad_input() {
        for bad in ["", "0x", "abc", &"0".repeat(31), &"0".repeat(33), "zz"] {
            assert!(
                matches!(OperationId::from_hex(bad), Err(Error::InvalidOperationId)),
                "expected rejection of {bad:?}"
            );
        }
    }
}
