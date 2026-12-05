//! UroPay intent: from one spoken command to one strict, reviewed intent.
//!
//! This crate is the only place that talks to Gemini, and it is deliberately the least
//! privileged part of the program (см. `AGENTS.md`, раздел 3):
//! - it cannot sign, send or touch a key: it does not depend on `uropay-signer` or on
//!   `uropay-chain`, and the model's answer never becomes calldata;
//! - the Gemini key arrives as bytes from the caller, is used for one request and is
//!   dropped; nothing here stores it;
//! - audio and transcripts are not persisted, and only the audio of the single command is
//!   sent — no address, balance, contact, key or endpoint;
//! - the model's JSON is re-validated locally by [`Intent::from_model_json`]: unknown
//!   actions, extra fields, wrong units and ambiguous names are refused, never repaired.
//!
//! Layering: `apps/uropay` resolves contacts and ENS, builds the plan and takes Touch ID.
//! This crate only says what the user asked for, in a form the planner can check.

pub mod contacts;
pub mod gemini;
pub mod intent;

pub use contacts::{Book, Contact, Target};
pub use gemini::{
    Client, Transcript, Understood, DEFAULT_MODEL, MAX_AUDIO_BYTES, MAX_PROMPT_CONTACTS,
    MAX_TRANSCRIPT_CHARS,
};
pub use intent::{
    amount_agrees_with_transcript, buy_without_payment, Intent, RecipientRef, SwapIntent,
    TransferIntent,
};

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    /// The isolation contract of this crate, checked as a source fact: no signing or
    /// sending dependency, no shell, no filesystem writes for audio.
    #[test]
    fn the_intent_crate_cannot_sign_or_send() {
        let manifest = include_str!("../Cargo.toml");
        for forbidden in [
            "uropay-signer",
            "uropay-chain",
            "uropay-uniswap",
            "uropay-policy",
        ] {
            assert!(
                !manifest.contains(forbidden),
                "intent must not depend on {forbidden}"
            );
        }

        let sources = [
            include_str!("intent.rs"),
            include_str!("contacts.rs"),
            include_str!("gemini.rs"),
        ];
        for source in sources {
            for forbidden in [
                "Command::new",
                "std::process",
                "eth_sendRawTransaction",
                "fn sign",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "intent must not contain {forbidden}"
                );
            }
        }
    }
}
