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
