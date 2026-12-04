//! Wake word «Уро»: the pure part, testable without a microphone or a model.
//!
//! The listener feeds the microphone to a local Vosk model in free recognition and looks only
//! at the **first word** of what Vosk hears. The small Russian model has no «уро» in its
//! vocabulary and hears it as «ура»; a closed grammar `["уро", "[unk]"]` was measured and
//! rejected because it forces any speech onto «уро» with full confidence (ADR 0017).
//!
//! Nothing Vosk hears leaves the listener: on a match it emits one `wake` event, no text.

/// Words that wake UroPay when they open an utterance.
///
/// «ура» is how the small Russian model hears «Уро»; «уро»/«юро» are kept for a model that
/// knows the word. «юра» is deliberately absent: it is a common name.
pub const WAKE_WORDS: [&str; 3] = ["ура", "уро", "юро"];

/// Sample rate the wake-word model expects.
pub const WAKE_SAMPLE_RATE: u32 = 16_000;

/// Whether `text` (Vosk's partial or final result) starts with a wake word.
///
/// Only the first word counts: «ура» in the middle of a sentence is not a call. Case and
/// punctuation around the word are ignored.
#[must_use]
pub fn is_wake_phrase(text: &str) -> bool {
    text.split_whitespace().next().is_some_and(|first| {
        let word: String = first
            .chars()
            .filter(|character| character.is_alphabetic())
            .flat_map(char::to_lowercase)
            .collect();
        WAKE_WORDS.contains(&word.as_str())
    })
}

/// Integer resampler from the device rate to [`WAKE_SAMPLE_RATE`].
///
/// Downsampling averages the input samples that fall into one output sample (a box filter,
/// enough for speech recognition); upsampling repeats samples. No float.
#[derive(Debug, Clone)]
pub struct Resampler {
    from: u64,
    phase: u64,
    sum: i64,
    count: i64,
    last: i16,
}

impl Resampler {
    /// A resampler from `from` Hz. A zero rate is treated as 1 Hz instead of dividing by zero.
    #[must_use]
    pub fn new(from: u32) -> Self {
        Self {
            from: u64::from(from.max(1)),
            phase: 0,
            sum: 0,
            count: 0,
            last: 0,
        }
    }

    /// Converts `input` and appends the 16 kHz samples to `output`.
    pub fn push(&mut self, input: &[i16], output: &mut Vec<i16>) {
        let to = u64::from(WAKE_SAMPLE_RATE);
        for &sample in input {
            self.sum += i64::from(sample);
            self.count += 1;
            self.phase += to;
            while self.phase >= self.from {
                self.phase -= self.from;
                if self.count > 0 {
                    // The mean of i16 values fits in i16.
                    self.last = i16::try_from(self.sum / self.count).unwrap_or(self.last);
                    self.sum = 0;
                    self.count = 0;
                }
                output.push(self.last);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{is_wake_phrase, Resampler};

    #[test]
    fn the_wake_word_must_open_the_utterance() {
        for text in [
            "ура",
            "уро",
            "Ура переведи виталику десять долларов",
            "юро,",
            "УРА!",
        ] {
            assert!(is_wake_phrase(text), "{text}");
        }
        for text in [
            "",
            "привет как дела ура",
            "переведи виталику десять долларов",
            "юра привет",
            "урожай",
            "[unk] ура",
        ] {
            assert!(!is_wake_phrase(text), "{text}");
        }
    }

    #[test]
    fn downsampling_averages_and_keeps_the_length_ratio() {
        let mut resampler = Resampler::new(48_000);
        let mut out = Vec::new();
        resampler.push(&[300, 600, 900, -300, -600, -900], &mut out);
        assert_eq!(out, vec![600, -600]);

        let mut out = Vec::new();
        let mut resampler = Resampler::new(44_100);
        resampler.push(&vec![1_000; 44_100], &mut out);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|sample| *sample == 1_000));
    }

    #[test]
    fn sixteen_kilohertz_passes_through_and_upsampling_repeats() {
        let mut out = Vec::new();
        Resampler::new(16_000).push(&[1, 2, 3], &mut out);
        assert_eq!(out, vec![1, 2, 3]);

        let mut out = Vec::new();
        Resampler::new(8_000).push(&[5, 7], &mut out);
        assert_eq!(out, vec![5, 5, 7, 7]);
    }

    #[test]
    fn state_carries_across_chunks() {
        let mut resampler = Resampler::new(48_000);
        let mut out = Vec::new();
        resampler.push(&[300, 600], &mut out);
        assert!(out.is_empty());
        resampler.push(&[900], &mut out);
        assert_eq!(out, vec![600]);
    }
}
