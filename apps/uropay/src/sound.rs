//! System output volume ducking while the microphone is open (stage 9.7).
//!
//! The mechanism is the macOS output volume, read and set through the same system that
//! CoreAudio exposes to `osascript`. It is deliberately conservative:
//!
//! - the original volume is remembered before the first change;
//! - the volume is lowered once per recording and restored when the guard is dropped, on
//!   success, error or Ctrl-C alike;
//! - if the user changed the volume by hand while recording, the restore does **not**
//!   fight them: the user's value wins;
//! - a device that does not answer, or a system that denies scripting, is not an error for
//!   UroPay: the guard becomes a no-op and the voice path continues.
//!
//! Nothing here records, stores or logs audio; the only state is one number.

use std::process::Command;

use uropay_core::Config;

/// Highest volume UroPay keeps while listening; loud enough to hear a notification, quiet
/// enough not to feed the microphone.
pub const DUCKED_VOLUME: u8 = 20;

/// Reads the current output volume, or `None` when the system does not answer.
#[must_use]
pub fn current_volume() -> Option<u8> {
    let output = Command::new("osascript")
        .args(["-e", "output volume of (get volume settings)"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    parse_volume(&text)
}

/// Parses the answer of `get volume settings`, which is either a number or a list.
#[must_use]
pub fn parse_volume(text: &str) -> Option<u8> {
    let trimmed = text.trim();
    if let Some(volume) = trimmed
        .strip_prefix("output volume:")
        .and_then(|rest| rest.split(',').next())
    {
        return volume.trim().parse().ok();
    }
    trimmed.parse().ok()
}

fn set_volume(volume: u8) -> bool {
    Command::new("osascript")
        .args(["-e", &format!("set volume output volume {volume}")])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// The decision at the end of a recording.
///
/// `None` means "leave the current volume alone": the user changed it by hand, or the
/// original value is unknown.
#[must_use]
pub fn restore_volume(original: Option<u8>, ducked: Option<u8>, current: Option<u8>) -> Option<u8> {
    let original = original?;
    let ducked = ducked?;
    let current = current?;
    if current == ducked {
        Some(original)
    } else {
        None
    }
}

/// Restores the original volume when dropped.
pub struct DuckGuard {
    original: Option<u8>,
    ducked: Option<u8>,
    active: bool,
}

impl Drop for DuckGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let current = current_volume();
        if let Some(volume) = restore_volume(self.original, self.ducked, current) {
            let _ = set_volume(volume);
        }
    }
}

/// Lowers the output volume if the setting allows it. Never fails the caller.
pub fn duck(config: &Config) -> DuckGuard {
    if !config.sound_ducking {
        return DuckGuard {
            original: None,
            ducked: None,
            active: false,
        };
    }

    let original = current_volume();
    let Some(original) = original else {
        tracing::debug!("sound ducking skipped: the system did not report a volume");
        return DuckGuard {
            original: None,
            ducked: None,
            active: false,
        };
    };

    let target = original.min(DUCKED_VOLUME);
    let active = target != original && set_volume(target);
    DuckGuard {
        original: Some(original),
        ducked: if active { Some(target) } else { None },
        active,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{parse_volume, restore_volume, DUCKED_VOLUME};

    #[test]
    fn volume_answers_are_parsed() {
        assert_eq!(parse_volume("50"), Some(50));
        assert_eq!(parse_volume(" 7\n"), Some(7));
        assert_eq!(
            parse_volume(
                "output volume: 42, input volume: 10, alert volume: 100, output muted: false"
            ),
            Some(42)
        );
        assert_eq!(parse_volume("not a number"), None);
        assert_eq!(parse_volume(""), None);
    }

    #[test]
    fn the_restore_leaves_a_manual_change_alone() {
        assert_eq!(restore_volume(Some(70), Some(20), Some(20)), Some(70));
        // The user turned it to 35 while listening: do not snap back to 70.
        assert_eq!(restore_volume(Some(70), Some(20), Some(35)), None);
        assert_eq!(restore_volume(None, Some(20), Some(20)), None);
        assert_eq!(restore_volume(Some(70), None, Some(20)), None);
    }

    #[test]
    fn an_already_quiet_system_is_not_made_louder() {
        assert_eq!(DUCKED_VOLUME, 20);
        assert!(5u8.min(DUCKED_VOLUME) == 5);
        assert!(80u8.min(DUCKED_VOLUME) == 20);
    }
}
