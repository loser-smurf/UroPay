//! Prepares a recorded command for speech recognition.
//!
//! A quiet microphone (or a headset far from the mouth) gives a recording whose loudest
//! syllable sits at a few percent of full scale; recognition then guesses at the words. Before
//! the audio leaves the machine it is:
//!
//! 1. centred: the DC offset some microphones add is removed;
//! 2. levelled: a gain brings the loud part of the speech to about −3 dBFS. The "loud part" is
//!    the 99.9th percentile of `|sample|`, not the single peak, so one click does not hold the
//!    whole command quiet. The gain is capped at [`MAX_GAIN_PERCENT`] so a near-silent
//!    recording is not turned into loud noise, and it never lowers a recording that is
//!    already loud enough.
//!
//! Integer arithmetic only, like the rest of the voice path.

/// Level the loud part of the speech is brought to: about −3 dBFS.
pub const TARGET_LEVEL: i64 = 23_197;
/// Highest gain, in percent (8×).
pub const MAX_GAIN_PERCENT: i64 = 800;
/// Which part of `|sample|` counts as "loud", in tenths of a percent (99.9 %).
const LOUD_PERMILLE: usize = 999;

/// Sample rate the command is sent at: what speech recognition uses anyway, and a third of
/// the upload of a 48 kHz microphone.
pub const SEND_RATE: u32 = crate::wake::WAKE_SAMPLE_RATE;

/// Converts a recording at `rate` Hz to [`SEND_RATE`] (averaging resampler, integer).
#[must_use]
pub fn to_send_rate(samples: &[i16], rate: u32) -> Vec<i16> {
    if rate == SEND_RATE {
        return samples.to_vec();
    }
    let mut out = Vec::with_capacity(samples.len());
    crate::wake::Resampler::new(rate).push(samples, &mut out);
    out
}

/// Returns the recording centred and levelled for recognition. Empty in, empty out.
#[must_use]
pub fn condition(samples: &[i16]) -> Vec<i16> {
    if samples.is_empty() {
        return Vec::new();
    }
    let len = i64::try_from(samples.len()).unwrap_or(i64::MAX);
    let sum: i64 = samples.iter().map(|sample| i64::from(*sample)).sum();
    let offset = sum / len;
    let centred: Vec<i64> = samples
        .iter()
        .map(|sample| i64::from(*sample) - offset)
        .collect();

    let mut magnitudes: Vec<i64> = centred.iter().map(|sample| sample.abs()).collect();
    let index = (magnitudes.len() - 1) * LOUD_PERMILLE / 1_000;
    let (_, loud, _) = magnitudes.select_nth_unstable(index);
    let loud = *loud;

    let gain_percent = if loud == 0 {
        100
    } else {
        (TARGET_LEVEL * 100 / loud).clamp(100, MAX_GAIN_PERCENT)
    };
    centred
        .iter()
        .map(|sample| {
            let value =
                (sample * gain_percent / 100).clamp(i64::from(i16::MIN), i64::from(i16::MAX));
            i16::try_from(value).unwrap_or(0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{condition, to_send_rate, MAX_GAIN_PERCENT, SEND_RATE, TARGET_LEVEL};

    fn wave(amplitude: i16, len: usize) -> Vec<i16> {
        (0..len)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    fn peak(samples: &[i16]) -> i64 {
        samples.iter().map(|s| i64::from(*s).abs()).max().unwrap()
    }

    #[test]
    fn quiet_speech_is_brought_up_to_the_target() {
        let out = condition(&wave(4_000, 1_000));
        let level = peak(&out);
        assert!(
            (TARGET_LEVEL - 100..=TARGET_LEVEL).contains(&level),
            "{level}"
        );
    }

    #[test]
    fn the_gain_is_capped_so_near_silence_stays_quiet() {
        let out = condition(&wave(100, 1_000));
        assert_eq!(peak(&out), 100 * MAX_GAIN_PERCENT / 100);
    }

    #[test]
    fn loud_speech_is_not_lowered_and_nothing_overflows() {
        let loud = wave(30_000, 1_000);
        assert_eq!(condition(&loud), loud);
        let full = vec![i16::MIN, i16::MAX, i16::MIN, i16::MAX];
        assert_eq!(condition(&full).len(), 4);
    }

    #[test]
    fn a_single_click_does_not_hold_the_command_quiet() {
        let mut samples = wave(2_000, 10_000);
        samples[5_000] = 32_000;
        let out = condition(&samples);
        // The speech itself is levelled; the click is clipped instead of setting the gain.
        assert!(i64::from(out[0]).abs() > 10_000);
    }

    #[test]
    fn the_dc_offset_is_removed() {
        let samples: Vec<i16> = wave(1_000, 1_000).iter().map(|s| s + 3_000).collect();
        let out = condition(&samples);
        let sum: i64 = out.iter().map(|s| i64::from(*s)).sum();
        assert!(sum.abs() < 1_000, "{sum}");
    }

    #[test]
    fn a_48_khz_recording_is_sent_at_16_khz() {
        let second = vec![1_000_i16; 48_000];
        let out = to_send_rate(&second, 48_000);
        assert!((out.len() as i64 - i64::from(SEND_RATE)).abs() <= 1);
        assert!(out.iter().all(|s| *s == 1_000));
        assert_eq!(to_send_rate(&[1, 2, 3], SEND_RATE), vec![1, 2, 3]);
    }

    #[test]
    fn silence_and_empty_input_are_left_alone() {
        assert!(condition(&[]).is_empty());
        assert_eq!(condition(&[0; 16]), vec![0; 16]);
    }
}
