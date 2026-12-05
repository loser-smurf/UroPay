//! Wake mode: a local Vosk model listens for «Уро» (ADR 0017).
//!
//! - Free recognition, not a closed grammar: a grammar `["уро", "[unk]"]` maps any speech onto
//!   «уро» with full confidence (measured), so the first recognized word decides instead
//!   ([`uropay_voice::wake::is_wake_phrase`]).
//! - Vosk's text stays in this function. On a match the caller gets one `wake` event and the
//!   microphone is ignored until `resume`; between calls the recognizer is reset, so the end of
//!   one phrase cannot wake the next one.
//! - Vosk's own logging is lowered to errors: its info lines are not ours to keep.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use tracing::info;
use uropay_core::{Error, Result};
use uropay_voice::ipc::{event, Control};
use uropay_voice::wake::{is_wake_phrase, Resampler, WAKE_SAMPLE_RATE};
use vosk::{DecodingState, LogLevel, Model, Recognizer};

/// Audio handed to Vosk per call: 100 ms at 16 kHz.
const CHUNK: usize = 1_600;

/// Loads the model folder (`am/`, `conf/`, `graph/`).
pub fn load(dir: &Path) -> Result<Model> {
    vosk::set_log_level(LogLevel::Error);
    let path = dir.to_str().ok_or(Error::VoiceUnavailable {
        reason: "the wake-word model path is not UTF-8",
    })?;
    Model::new(path).ok_or(Error::VoiceUnavailable {
        reason: "cannot load the wake-word model (run scripts/fetch_vosk.sh)",
    })
}

/// Longest text handed to the app, in characters.
const MAX_TEXT_CHARS: usize = 300;

/// What one model heard: the text and its mean word confidence (0..=1, Vosk's own scale).
pub struct Heard {
    /// Recognized text, capped.
    pub text: String,
    /// Mean confidence of the words; used only to pick a language, never for money.
    pub confidence: f32,
}

/// The text of one recorded command, recognized on this Mac by one model (ADR 0026).
///
/// Runs over exactly the recorded samples after the command ended. This text is what the
/// app sends to Gemini; the audio itself never leaves the Mac. `None` when nothing was
/// recognized.
pub fn transcribe(model: &Model, samples: &[i16], sample_rate: u32) -> Option<Heard> {
    #[allow(clippy::cast_precision_loss)] // 16 000 is exact in f32
    let mut recognizer = Recognizer::new(model, WAKE_SAMPLE_RATE as f32)?;
    recognizer.set_words(true);
    let mut resampler = Resampler::new(sample_rate);
    let mut pcm: Vec<i16> = Vec::with_capacity(samples.len() / 2);
    resampler.push(samples, &mut pcm);
    for chunk in pcm.chunks(CHUNK) {
        if recognizer.accept_waveform(chunk).is_err() {
            return None;
        }
    }
    let result = recognizer.final_result().single()?;
    let text: String = result.text.trim().chars().take(MAX_TEXT_CHARS).collect();
    if text.is_empty() || result.result.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // a word count, far below 2^24
    let confidence =
        result.result.iter().map(|word| word.conf).sum::<f32>() / result.result.len() as f32;
    Some(Heard { text, confidence })
}

/// Recognizes with every model (Russian, English) and keeps the most confident text: a
/// model hearing a language it does not know produces low-confidence words.
pub fn transcribe_best(models: &[Model], samples: &[i16], sample_rate: u32) -> Option<String> {
    models
        .iter()
        .filter_map(|model| transcribe(model, samples, sample_rate))
        .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
        .map(|heard| heard.text)
}

/// Listens until `quit` or the end of stdin. Returns the process exit code.
pub fn listen(
    model: &Model,
    frames: &Receiver<Vec<i16>>,
    control: &Receiver<Control>,
    sample_rate: u32,
    emit: &mut dyn FnMut(&str),
) -> Result<u8> {
    #[allow(clippy::cast_precision_loss)] // 16 000 is exact in f32; Vosk's API wants a float
    let rate = WAKE_SAMPLE_RATE as f32;
    let mut recognizer = Recognizer::new(model, rate).ok_or(Error::VoiceUnavailable {
        reason: "cannot start the wake-word recognizer",
    })?;
    let mut resampler = Resampler::new(sample_rate);
    let mut pcm: Vec<i16> = Vec::with_capacity(CHUNK * 2);
    let mut waiting_for_resume = false;
    info!("listening for the wake word");

    loop {
        loop {
            match control.try_recv() {
                Ok(Control::Quit) | Err(TryRecvError::Disconnected) => return Ok(0),
                Ok(Control::Resume) => {
                    if waiting_for_resume {
                        recognizer.reset();
                        resampler = Resampler::new(sample_rate);
                        pcm.clear();
                        waiting_for_resume = false;
                        info!("listening for the wake word again");
                    }
                }
                Ok(Control::Ping) => emit("pong"),
                Ok(Control::Start | Control::Cancel) => {}
                Ok(Control::Unknown) => emit(event::ERROR),
                Err(TryRecvError::Empty) => break,
            }
        }

        let samples = match frames.recv_timeout(Duration::from_millis(100)) {
            Ok(samples) => samples,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::VoiceUnavailable {
                    reason: "the input stream stopped",
                })
            }
        };
        if waiting_for_resume {
            continue; // the call is being handled elsewhere; this audio is dropped
        }

        resampler.push(&samples, &mut pcm);
        if pcm.len() < CHUNK {
            continue;
        }
        let heard = match recognizer.accept_waveform(&pcm) {
            Ok(DecodingState::Finalized) => recognizer
                .result()
                .single()
                .is_some_and(|result| is_wake_phrase(result.text)),
            Ok(DecodingState::Running) => is_wake_phrase(recognizer.partial_result().partial),
            Ok(DecodingState::Failed) | Err(_) => false,
        };
        pcm.clear();

        if heard {
            info!("wake word heard");
            recognizer.reset();
            waiting_for_resume = true;
            emit(event::WAKE);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    /// Live: `UROPAY_DRAFT_WAV=<16-bit mono WAV> UROPAY_VOSK_MODEL=<dir> cargo test -p
    /// voice-listener --features wake -- --ignored text_of`. Prints the text of one file.
    #[test]
    #[ignore = "needs the Vosk model and a WAV file"]
    fn text_of_a_recorded_command() {
        let wav = std::fs::read(std::env::var("UROPAY_DRAFT_WAV").unwrap()).unwrap();
        let model = super::load(std::path::Path::new(
            &std::env::var("UROPAY_VOSK_MODEL").unwrap(),
        ))
        .unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let samples: Vec<i16> = wav[data..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        let heard = super::transcribe(&model, &samples, 16_000).expect("text");
        println!("text: {:?} confidence {:.3}", heard.text, heard.confidence);
    }
}
