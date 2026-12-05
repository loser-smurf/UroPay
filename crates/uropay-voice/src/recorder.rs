//! The bounded recording state machine.
//!
//! One explicit activation gives one command, and the command has hard limits:
//!
//! | Limit | Value | What happens |
//! |---|---|---|
//! | start timeout | [`START_TIMEOUT_MS`] (3 s) | no speech → [`Step::NoSpeech`], no audio |
//! | trailing silence | [`SILENCE_AFTER_SPEECH_MS`] (2 s) | [`Step::Silence`], audio kept |
//! | total duration | [`MAX_DURATION_MS`] (15 s) | [`Step::MaxDuration`], audio truncated |
//!
//! Speech versus silence is an integer threshold on the RMS of each frame: no float in the
//! path, and a quiet room is silence rather than "0.003 noise". A frame that starts speech
//! is kept, so the first syllable is not lost.

/// Wait for the first speech frame, in milliseconds.
pub const START_TIMEOUT_MS: u64 = 3_000;
/// Silence after speech that ends the command, in milliseconds.
/// 2 s (ADR 0036): a pause to recall a name or an amount ("переведи… Виталику… пять
/// долларов") does not end the command, and the last, quieter word is not clipped. 1.2 s cut
/// commands off in the middle.
pub const SILENCE_AFTER_SPEECH_MS: u64 = 2_000;
/// Hard cap on one command, in milliseconds.
pub const MAX_DURATION_MS: u64 = 15_000;
/// Analysis frame, in milliseconds.
pub const FRAME_MS: u64 = 30;
/// RMS above which a frame counts as speech (16-bit samples).
pub const SPEECH_RMS: u64 = 500;
/// Once speech has started, a frame at least this share of [`SPEECH_RMS`] (in percent) still
/// counts as speech: the end of a phrase is said more quietly than its start, and it must not
/// start the silence that ends the command (ADR 0036).
pub const KEEP_SPEAKING_PERCENT: u64 = 60;
/// Hard cap on recorded PCM, in bytes (15 s at 16 kHz mono is 480 000 bytes).
pub const MAX_RECORDING_BYTES: usize = 4 * 1024 * 1024;

/// Why the command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoneReason {
    /// `2 s` of silence after speech.
    Silence,
    /// The duration limit was reached; the audio is truncated, not discarded.
    MaxDuration,
}

impl DoneReason {
    /// A stable event name for the IPC.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Silence => "silence",
            Self::MaxDuration => "truncated",
        }
    }
}

/// What one frame did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Still waiting for the first speech frame.
    Listening,
    /// Speech started with this frame.
    SpeechStarted,
    /// Speech is ongoing.
    Speaking,
    /// Done: trailing silence.
    Silence,
    /// Done: duration limit.
    MaxDuration,
    /// Done: nothing was said within the start timeout.
    NoSpeech,
    /// Done: the user cancelled; the audio is gone.
    Cancelled,
}

impl Step {
    /// Whether the command is over.
    #[must_use]
    pub const fn is_done(self) -> bool {
        matches!(
            self,
            Self::Silence | Self::MaxDuration | Self::NoSpeech | Self::Cancelled
        )
    }
}

/// Limits of one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecorderConfig {
    /// Wait for the first speech frame.
    pub start_timeout_ms: u64,
    /// Silence after speech that ends the command.
    pub silence_ms: u64,
    /// Hard cap on the whole command.
    pub max_duration_ms: u64,
    /// RMS above which a frame is speech.
    pub speech_rms: u64,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            start_timeout_ms: START_TIMEOUT_MS,
            silence_ms: SILENCE_AFTER_SPEECH_MS,
            max_duration_ms: MAX_DURATION_MS,
            speech_rms: SPEECH_RMS,
        }
    }
}

/// Records samples until one of the limits is reached.
#[derive(Debug)]
pub struct Recorder {
    config: RecorderConfig,
    frame_ms: u64,
    samples: Vec<i16>,
    elapsed_ms: u64,
    quiet_ms: u64,
    speech_started: bool,
    done: Option<Step>,
}

impl Recorder {
    /// A recorder for frames of `frame_ms` milliseconds.
    ///
    /// # Panics
    ///
    /// Never: a zero frame is treated as one millisecond, because a caller mistake must not
    /// hang the recording forever.
    #[must_use]
    pub fn new(config: RecorderConfig, frame_ms: u64) -> Self {
        Self {
            config,
            frame_ms: frame_ms.max(1),
            samples: Vec::new(),
            elapsed_ms: 0,
            quiet_ms: 0,
            speech_started: false,
            done: None,
        }
    }

    /// Pushes one analysis frame.
    pub fn push(&mut self, frame: &[i16]) -> Step {
        if let Some(step) = self.done {
            return step;
        }
        if frame.is_empty() {
            return Step::Listening;
        }

        let rms = rms(frame);
        let threshold = if self.speech_started {
            self.config.speech_rms * KEEP_SPEAKING_PERCENT / 100
        } else {
            self.config.speech_rms
        };
        let speech = rms >= threshold;

        // The frame that starts speech is kept whole: cutting it loses the first syllable.
        self.samples.extend_from_slice(frame);
        self.elapsed_ms += self.frame_ms;
        if self.samples.len() * 2 > MAX_RECORDING_BYTES {
            return self.finish(Step::MaxDuration);
        }

        let step = if !self.speech_started {
            if speech {
                self.speech_started = true;
                self.quiet_ms = 0;
                Step::SpeechStarted
            } else if self.elapsed_ms >= self.config.start_timeout_ms {
                return self.finish(Step::NoSpeech);
            } else {
                Step::Listening
            }
        } else if speech {
            self.quiet_ms = 0;
            Step::Speaking
        } else {
            self.quiet_ms += self.frame_ms;
            if self.quiet_ms >= self.config.silence_ms {
                return self.finish(Step::Silence);
            }
            Step::Speaking
        };

        if self.elapsed_ms >= self.config.max_duration_ms {
            return self.finish(Step::MaxDuration);
        }

        step
    }

    /// Cancels the recording. The samples are dropped, because a cancelled command must not
    /// be sent anywhere.
    pub fn cancel(&mut self) -> Step {
        self.samples.clear();
        self.finish(Step::Cancelled)
    }

    fn finish(&mut self, step: Step) -> Step {
        self.done = Some(step);
        step
    }

    /// The recorded samples, in order.
    #[must_use]
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    /// Milliseconds recorded so far.
    #[must_use]
    pub const fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }

    /// Whether speech was heard.
    #[must_use]
    pub const fn speech_started(&self) -> bool {
        self.speech_started
    }

    /// The terminal step, if the command is over.
    #[must_use]
    pub const fn done(&self) -> Option<Step> {
        self.done
    }
}

/// Integer RMS of a frame, saturating instead of overflowing.
fn rms(frame: &[i16]) -> u64 {
    if frame.is_empty() {
        return 0;
    }
    let mut sum: u64 = 0;
    for sample in frame {
        let value = u64::from(sample.unsigned_abs());
        sum = sum.saturating_add(value.saturating_mul(value));
    }
    // Integer square root by Newton's method: no float, no dependency.
    let mean = sum / frame.len() as u64;
    isqrt(mean)
}

fn isqrt(value: u64) -> u64 {
    if value < 2 {
        return value;
    }
    let mut x = value;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{
        isqrt, rms, DoneReason, Recorder, RecorderConfig, Step, MAX_DURATION_MS,
        SILENCE_AFTER_SPEECH_MS, START_TIMEOUT_MS,
    };

    const QUIET: [i16; 480] = [0; 480];
    const LOUD: [i16; 480] = [4_000; 480];

    fn recorder() -> Recorder {
        Recorder::new(RecorderConfig::default(), super::FRAME_MS)
    }

    #[test]
    fn the_start_timeout_counts_only_silence() {
        let mut recorder = recorder();
        let frames = START_TIMEOUT_MS / super::FRAME_MS;
        for _ in 0..frames - 1 {
            assert_eq!(recorder.push(&QUIET), Step::Listening);
        }
        assert_eq!(recorder.push(&QUIET), Step::NoSpeech);
        // The audio before speech is kept while waiting (no first syllable is lost), but a
        // command that never started is never sent: the listener drops it on `NoSpeech`.
        assert_eq!(recorder.done(), Some(Step::NoSpeech));
        assert!(!recorder.speech_started());
    }

    #[test]
    fn speech_starts_and_trailing_silence_ends_the_command() {
        let mut recorder = recorder();
        assert_eq!(recorder.push(&QUIET), Step::Listening);
        assert_eq!(recorder.push(&LOUD), Step::SpeechStarted);

        // The trailing silence after speech, frame by frame (rounded up to whole frames).
        let quiet_frames = SILENCE_AFTER_SPEECH_MS.div_ceil(super::FRAME_MS);
        for _ in 0..quiet_frames - 1 {
            assert_eq!(recorder.push(&QUIET), Step::Speaking);
        }
        assert_eq!(recorder.push(&QUIET), Step::Silence);
        assert_eq!(recorder.done(), Some(Step::Silence));
        assert!(recorder.samples().len() > quiet_frames as usize * QUIET.len());
    }

    #[test]
    fn a_noisy_frame_resets_the_silence_counter() {
        let mut recorder = recorder();
        recorder.push(&LOUD);

        let quiet_frames = SILENCE_AFTER_SPEECH_MS.div_ceil(super::FRAME_MS);
        for _ in 0..quiet_frames - 1 {
            recorder.push(&QUIET);
        }
        assert_eq!(recorder.push(&LOUD), Step::Speaking);
        assert_eq!(recorder.push(&QUIET), Step::Speaking);
        assert_eq!(recorder.push(&QUIET), Step::Speaking);
    }

    #[test]
    fn a_quieter_end_of_the_phrase_is_still_speech() {
        // Below the start threshold, above its share kept once speech is going.
        const SOFT: [i16; 480] = [400; 480];
        let mut recorder = recorder();
        assert_eq!(recorder.push(&SOFT), Step::Listening);
        assert_eq!(recorder.push(&LOUD), Step::SpeechStarted);
        let quiet_frames = SILENCE_AFTER_SPEECH_MS.div_ceil(super::FRAME_MS);
        for _ in 0..quiet_frames * 2 {
            assert_eq!(recorder.push(&SOFT), Step::Speaking);
        }
    }

    #[test]
    fn the_duration_limit_truncates_instead_of_dropping() {
        let mut recorder = recorder();
        let frames = MAX_DURATION_MS / super::FRAME_MS;
        let mut last = Step::Listening;
        for _ in 0..frames {
            last = recorder.push(&LOUD);
            if last.is_done() {
                break;
            }
        }
        assert_eq!(last, Step::MaxDuration);
        assert!(!recorder.samples().is_empty());
    }

    #[test]
    fn cancel_drops_everything_and_is_terminal() {
        let mut recorder = recorder();
        recorder.push(&LOUD);
        assert!(!recorder.samples().is_empty());

        assert_eq!(recorder.cancel(), Step::Cancelled);
        assert!(recorder.samples().is_empty());
        assert_eq!(recorder.push(&LOUD), Step::Cancelled);
    }

    #[test]
    fn empty_frames_do_not_advance_time() {
        let mut recorder = recorder();
        for _ in 0..100 {
            assert_eq!(recorder.push(&[]), Step::Listening);
        }
        assert_eq!(recorder.elapsed_ms(), 0);
    }

    #[test]
    fn rms_and_integer_square_root_are_plain_integers() {
        assert_eq!(rms(&[]), 0);
        assert_eq!(rms(&QUIET), 0);
        assert_eq!(rms(&[-4_000i16, 4_000, -4_000, 4_000]), 4_000);
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(1), 1);
        assert_eq!(isqrt(15), 3);
        assert_eq!(isqrt(16), 4);
        assert_eq!(isqrt(17), 4);
        assert_eq!(isqrt(u64::MAX), 4_294_967_295);
    }

    #[test]
    fn a_custom_threshold_is_respected() {
        let config = RecorderConfig {
            speech_rms: 5_000,
            ..RecorderConfig::default()
        };
        let mut recorder = Recorder::new(config, super::FRAME_MS);
        assert_eq!(recorder.push(&LOUD), Step::Listening);
        assert_eq!(recorder.push(&[8_000; 480]), Step::SpeechStarted);
    }

    #[test]
    fn done_reason_names_are_stable_for_the_ipc() {
        assert_eq!(DoneReason::Silence.as_str(), "silence");
        assert_eq!(DoneReason::MaxDuration.as_str(), "truncated");
    }
}
