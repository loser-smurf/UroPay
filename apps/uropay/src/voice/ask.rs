//! The Gemini request for one command and the model it goes to (ADR 0036, 0037).

use super::*;

/// Understands one command the way every voice path does: the local text and the recording
/// go to Gemini (ADR 0032), and the intent must agree with that same local text ([`cross_check`]) — the amount in
/// Gemini's JSON is checked against digits made on this Mac.
///
/// # Errors
///
/// Gemini and strict-intent errors, [`Error::AmountMismatch`] and
/// [`Error::CommandIncomplete`] from the cross-check, [`Error::AmountUnverified`] for an
/// amount the recognizer was not sure of.
pub(crate) async fn understand_checked(
    client: &uropay_intent::Client,
    heard: &LocalText,
    names: &[String],
) -> Result<uropay_intent::Intent> {
    let local = local_command(&heard.text);
    ask_gemini(client, heard, &local, names).await.0
}

/// Asks Gemini about one command and checks the answer against the local readings.
///
/// With a recording, one question: the text heard on the Mac, Apple's and Vosk's readings and
/// the recording itself (ADR 0036, 0039). One request is faster and spends half the quota of
/// a separate transcription (ADR 0038, withdrawn). If it fails, the text alone. Returns the
/// checked intent and the model's JSON of the answer used.
pub(crate) async fn ask_gemini(
    client: &uropay_intent::Client,
    heard: &LocalText,
    local: &uropay_intent::Transcript,
    names: &[String],
) -> (Result<uropay_intent::Intent>, Option<String>) {
    // `said`: the best text of the command, which the answer is read against.
    let checked = |answer: Result<uropay_intent::Understood>, said: &uropay_intent::Transcript| {
        let understood = match answer {
            Ok(understood) => understood,
            Err(error) => return (Err(error), None),
        };
        // «свапни эфир на 5 долларов» answered as selling 5 ETH: the dollars said are what
        // is paid (ADR 0034).
        let intent = match understood.intent {
            Ok(intent) => {
                Ok(uropay_intent::swap_paid_in_dollars(&intent, said.as_str()).unwrap_or(intent))
            }
            // «swap 1 dollar» called incomplete: with only two tokens the unit after the one
            // number names the direction (ADR 0035). Checked like any answer.
            Err(Error::CommandIncomplete { missing }) => {
                uropay_intent::plain_swap(said.as_str()).ok_or(Error::CommandIncomplete { missing })
            }
            Err(error) => Err(error),
        };
        // With the recording the answer is Gemini's to make (ADR 0037): only a purchase
        // without the paid amount and a number tied to the other token are refused here.
        let intent = if heard.audio.is_some() {
            intent
                .and_then(|intent| require_paid_side(intent, said))
                .and_then(|intent| require_amount_unit(intent, said.as_str(), None))
        } else {
            cross_check(intent, Some(said))
        };
        (heard.check(intent), Some(understood.json))
    };
    let started = std::time::Instant::now();
    let Some(audio) = heard.audio.as_deref() else {
        let answer = checked(client.understand_text(local, names).await, local);
        tracing::info!(ms = started.elapsed().as_millis(), "Gemini answered (text)");
        return answer;
    };
    let second = heard.second.as_deref().map(local_command);
    let answer = client
        .understand_speech(local, second.as_ref(), Some(audio), names)
        .await;
    tracing::info!(
        ms = started.elapsed().as_millis(),
        "Gemini answered (recording)"
    );
    match answer {
        Ok(understood) => checked(Ok(understood), local),
        // The recording's question failed outright: the text alone, checked as always.
        Err(error) => {
            tracing::warn!(%error, "Gemini with the recording failed; asking with the text");
            let started = std::time::Instant::now();
            let answer = checked(
                client
                    .understand_speech(local, second.as_ref(), None, names)
                    .await,
                local,
            );
            tracing::info!(ms = started.elapsed().as_millis(), "Gemini answered (text)");
            answer
        }
    }
}

/// The Gemini model to use: an explicit `--model` wins; the CLI default gives way to
/// `gemini_model` from the settings.
#[must_use]
pub fn model_for(config: &Config, requested: &str) -> String {
    let model = if requested == uropay_intent::DEFAULT_MODEL {
        config
            .gemini_model
            .clone()
            .unwrap_or_else(|| requested.to_owned())
    } else {
        requested.to_owned()
    };
    // The speech-to-text model writes text, never the JSON intent (ADR 0038, 0039): when it
    // is chosen, the command is understood by the default model.
    if model == uropay_intent::TRANSCRIBE_MODEL {
        uropay_intent::DEFAULT_MODEL.to_owned()
    } else {
        model
    }
}
