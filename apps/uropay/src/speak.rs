//! Short spoken statuses, when the user enabled them (stage 9.3, "voice answers").
//!
//! The rule is narrow on purpose: only fixed statuses are spoken — "Слушаю", "Готово",
//! "Ошибка". Amounts, addresses, contact names and transaction hashes are never spoken and
//! never passed to the speech system: a room can hear more than the user expects.
//!
//! Speaking is best-effort: a missing `say`, a denial or no audio device does not fail the
//! command.

use std::process::Stdio;

use uropay_core::{Config, Locale};

/// One of the few phrases UroPay may say aloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phrase {
    /// Listening started.
    Listening,
    /// The operation was sent and confirmed.
    Confirmed,
    /// Something stopped the operation.
    Failed,
    /// The command needs confirmation in the window.
    Confirming,
}

impl Phrase {
    fn text(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Listening, Locale::En) => "Listening",
            (Self::Listening, Locale::Ru) => "Слушаю",
            (Self::Confirmed, Locale::En) => "Confirmed",
            (Self::Confirmed, Locale::Ru) => "Подтверждено",
            (Self::Failed, Locale::En) => "Failed",
            (Self::Failed, Locale::Ru) => "Ошибка",
            (Self::Confirming, Locale::En) => "Confirm in the window",
            (Self::Confirming, Locale::Ru) => "Подтвердите в окне",
        }
    }
}

/// Says `phrase` aloud if voice answers are enabled. Never includes user data.
pub fn say(config: &Config, phrase: Phrase) {
    if !config.voice_responses {
        return;
    }
    let text = phrase.text(config.locale);
    let _ = std::process::Command::new("say")
        .arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::Phrase;
    use uropay_core::Locale;

    #[test]
    fn spoken_phrases_carry_no_amounts_or_addresses() {
        for locale in [Locale::En, Locale::Ru] {
            for phrase in [
                Phrase::Listening,
                Phrase::Confirmed,
                Phrase::Failed,
                Phrase::Confirming,
            ] {
                let text = phrase.text(locale);
                assert!(!text.contains("0x"), "{text}");
                assert!(!text.contains('$'), "{text}");
                assert!(text.len() < 40, "{text}");
            }
        }
    }
}
