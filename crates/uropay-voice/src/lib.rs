//! UroPay voice: one explicitly activated command, bounded in time.
//!
//! The engine is pure logic around integer samples, so everything except the microphone
//! itself is testable without hardware:
//!
//! - [`Recorder`] is a state machine: wait for speech (`3 s`), record until `1.2 s` of
//!   silence, and stop at the duration limit regardless of what is said;
//! - [`frame`] writes a plain 16-bit mono WAV from integer samples and defines the stdout
//!   framing for the listener (`URP1` magic, typed frames, explicit length);
//! - [`vocabulary`] lists the words of a command and the user's contact names, for a
//!   second, grammar-bound recognition pass (ADR 0028);
//! - [`wake`] spots the wake word «Уро» in local recognizer text and resamples to 16 kHz;
//! - [`ipc`] parses stdin control lines (`start`, `cancel`, `quit`) and builds the event
//!   JSON. Control goes in on stdin, events and audio out on stdout, logs on stderr.
//!
//! This crate never imports `uropay-signer` and never touches the Keychain: the listener is
//! a separate process that must not be able to read the wallet key (stage 6.8). There is
//! no float in the signal path: sample energy is computed in integers, because silence is
//! a threshold, not a physical unit.
//!
//! Live microphone access is the only part that needs a real machine, and it lives in
//! `apps/voice-listener`.

pub mod condition;
pub mod frame;
pub mod ipc;
pub mod recorder;
pub mod vocabulary;
pub mod wake;

pub use condition::{condition, to_send_rate, SEND_RATE};
pub use frame::{read_frame, read_wav_i16, wav_16k_mono, write_frame, Frame, OwnedFrame};
pub use ipc::Control;
pub use recorder::{
    DoneReason, Recorder, RecorderConfig, Step, FRAME_MS, MAX_DURATION_MS, MAX_RECORDING_BYTES,
    SILENCE_AFTER_SPEECH_MS, SPEECH_RMS, START_TIMEOUT_MS,
};

/// Sample rate of the WAV the listener emits.
pub const SAMPLE_RATE: u32 = 16_000;

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    /// The listener has no path to the key: no signer dependency, no Keychain call.
    #[test]
    fn the_voice_crate_cannot_reach_the_key() {
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("uropay-signer"));
        for source in [
            include_str!("recorder.rs"),
            include_str!("frame.rs"),
            include_str!("ipc.rs"),
            include_str!("wake.rs"),
        ] {
            for forbidden in ["Keychain", "uropay_signer", "PRIVATE_KEY", "WalletKey"] {
                assert!(
                    !source.contains(forbidden),
                    "voice must not mention {forbidden}"
                );
            }
        }
    }
}
