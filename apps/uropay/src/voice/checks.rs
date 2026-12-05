//! Local checks of Gemini's answer against the readings heard on this Mac (ADR 0034, 0037).

use super::*;

/// A command recognized on this Mac.
pub struct LocalText {
    /// The text sent to Gemini: Apple's reading, or Vosk's without it.
    pub text: String,
    /// Whether its numbers were heard confidently (ADR 0028); typed text is sure.
    pub amount_sure: bool,
    /// The independent second reading (Vosk) when the text is Apple's: the amount must be in
    /// it too (ADR 0030).
    pub second: Option<String>,
    /// The command's recording (16-bit PCM WAV), sent to Gemini with the text (ADR 0032);
    /// typed text has none. Kept in memory only.
    pub audio: Option<Vec<u8>>,
}

impl LocalText {
    /// Typed text: one reading, nothing to doubt.
    #[must_use]
    pub fn typed(text: String) -> Self {
        Self {
            text,
            amount_sure: true,
            second: None,
            audio: None,
        }
    }

    /// Refuses an amount this reading does not support ([`Error::AmountUnverified`]), or one
    /// tied to the other token in either reading ([`Error::AmountMismatch`], ADR 0034).
    pub(super) fn check(
        &self,
        intent: Result<uropay_intent::Intent>,
    ) -> Result<uropay_intent::Intent> {
        // Gemini heard the recording itself: it decides the amount, the recipient and the
        // token (ADR 0037). A local reading that heard the number differently does not
        // refuse; only a dollar number taken as ether (or the other way round) does, and the
        // card with the amount, the limits and Touch ID still come before any signature.
        if self.audio.is_some() {
            return require_amount_unit(intent?, &self.text, self.second.as_deref());
        }
        let intent = require_second_reading(
            require_sure_amount(intent, self.amount_sure),
            self.second.as_deref(),
        )?;
        require_amount_unit(intent, &self.text, self.second.as_deref())
    }
}

/// Refuses an amount the readings tie to the other token: «свапни эфир на 1 доллар» taken
/// as 1 ETH, «convert 0.01 ether» taken as 0.01 USDC (ADR 0034).
pub(super) fn require_amount_unit(
    intent: uropay_intent::Intent,
    text: &str,
    second: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let contradicts = std::iter::once(text).chain(second).any(|reading| {
        uropay_intent::amount_unit_contradicts(&intent, local_command(reading).as_str())
    });
    match intent.amount() {
        Some(amount) if contradicts => Err(Error::AmountMismatch {
            understood: amount.to_string(),
        }),
        _ => Ok(intent),
    }
}

/// With two independent readings, the amount must not contradict the second one: Apple
/// writes «zero point zero one ether» as «0.018», Vosk as «0.01», and such a command is
/// refused instead of trusted. When the second reading heard no number at all (the small
/// model often garbles live speech), Apple's amount stands: the card before Touch ID shows
/// it. A command without an amount passes.
pub(super) fn require_second_reading(
    intent: Result<uropay_intent::Intent>,
    second: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if let Some(second) = second {
        let second = local_command(second);
        // A zero («0.0» for «zero point zero two») is a number cut short, not an amount.
        let heard_numbers = second.as_str().split_whitespace().any(|word| {
            word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && word.bytes().any(|b| (b'1'..=b'9').contains(&b))
        });
        if intent.amount().is_some()
            && heard_numbers
            && !uropay_intent::amount_agrees_with_transcript(&intent, second.as_str())
        {
            return Err(Error::AmountUnverified);
        }
    }
    Ok(intent)
}

/// Refuses an amount the recognizer was not sure of ([`Error::AmountUnverified`]: «repeat
/// the command»). The cross-check cannot catch a misheard number: the local text and Gemini
/// then agree on the same wrong amount, as «zero point zero one» heard as «point zero one».
/// A command without an amount (balance) passes.
pub(super) fn require_sure_amount(
    intent: Result<uropay_intent::Intent>,
    amount_sure: bool,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if !amount_sure && intent.amount().is_some() {
        return Err(Error::AmountUnverified);
    }
    Ok(intent)
}

/// Refuses an intent whose amount disagrees with the digits in the transcript of the same
/// audio: the two readings disagree on how much money moves, so nothing goes further.
/// A transfer or a swap without a transcript is refused too ([`Error::AmountUnverified`]):
/// an unchecked amount is not good enough to move money. A balance request needs no check.
pub(super) fn cross_check(
    intent: Result<uropay_intent::Intent>,
    transcript: Option<&uropay_intent::Transcript>,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if transcript.is_none() && intent.amount().is_some() {
        return Err(Error::AmountUnverified);
    }
    let intent = match transcript {
        Some(transcript) => require_paid_side(intent, transcript)?,
        None => intent,
    };
    match (transcript, intent.amount()) {
        (Some(transcript), Some(amount))
            if !uropay_intent::amount_agrees_with_transcript(&intent, transcript.as_str()) =>
        {
            Err(Error::AmountMismatch {
                understood: amount.to_string(),
            })
        }
        _ => Ok(intent),
    }
}

/// «купи 0.01 эфира» names only what is received: a swap understood from it would sell an
/// amount nobody said to pay, so the command is incomplete.
pub(super) fn require_paid_side(
    intent: uropay_intent::Intent,
    transcript: &uropay_intent::Transcript,
) -> Result<uropay_intent::Intent> {
    if matches!(intent, uropay_intent::Intent::Swap(_))
        && uropay_intent::buy_without_payment(transcript.as_str())
    {
        return Err(Error::CommandIncomplete { missing: "amount" });
    }
    Ok(intent)
}
