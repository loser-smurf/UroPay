//! Control commands and event names.
//!
//! stdin carries control, one command per line, and nothing else. Anything unrecognised is
//! reported as an error event instead of being ignored: an app that sends a typo should
//! learn about it, not wait for a recording that will never start.

/// One control line from the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Start recording one command.
    Start,
    /// Cancel the current command; nothing is sent.
    Cancel,
    /// Stop the listener process.
    Quit,
    /// Health check.
    Ping,
    /// Wake mode: listen for the wake word again after a handled call.
    Resume,
    /// A line UroPay does not understand.
    Unknown,
}

/// Parses one control line, trimming spaces and accepting `COMMAND` case-insensitively.
#[must_use]
pub fn parse_control(line: &str) -> Control {
    match line.trim().to_ascii_lowercase().as_str() {
        "start" => Control::Start,
        "cancel" => Control::Cancel,
        "quit" => Control::Quit,
        "ping" => Control::Ping,
        "resume" => Control::Resume,
        _ => Control::Unknown,
    }
}

/// Event names on the stdout channel. Kept as constants so both sides cannot drift.
pub mod event {
    /// Listener is ready and waiting for `start`.
    pub const ARMED: &str = "armed";
    /// A command is being recorded.
    pub const RECORDING: &str = "recording";
    /// Speech started.
    pub const SPEECH: &str = "speech";
    /// Trailing silence ended the command.
    pub const SILENCE: &str = "silence";
    /// The duration limit truncated the command.
    pub const TRUNCATED: &str = "truncated";
    /// The user cancelled.
    pub const CANCELLED: &str = "cancelled";
    /// Nothing was said within the start timeout.
    pub const TIMEOUT: &str = "timeout";
    /// The command's audio has been sent in full; speech to text follows, then `done`. The
    /// app starts Apple's recognizer on the audio here, in parallel with Vosk (ADR 0033).
    pub const RECORDED: &str = "recorded";
    /// One command is over; `reason` and `decision` follow.
    pub const DONE: &str = "done";
    /// The listener failed; no audio follows.
    pub const ERROR: &str = "error";
    /// Wake mode: the wake word was heard. No text follows; the listener waits for
    /// `resume` before it listens for the wake word again.
    pub const WAKE: &str = "wake";
    /// Device enumeration answer.
    pub const DEVICES: &str = "devices";
    /// `--transcribe <file>`: the text recognized on this Mac (`text`, or `null`).
    pub const TRANSCRIPT: &str = "transcript";
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{event, parse_control, Control};

    #[test]
    fn control_lines_are_case_insensitive_and_trimmed() {
        assert_eq!(parse_control("start"), Control::Start);
        assert_eq!(parse_control("  START\n"), Control::Start);
        assert_eq!(parse_control("Cancel"), Control::Cancel);
        assert_eq!(parse_control("quit"), Control::Quit);
        assert_eq!(parse_control("ping"), Control::Ping);
        assert_eq!(parse_control("Resume"), Control::Resume);
    }

    #[test]
    fn anything_else_is_unknown_not_ignored() {
        for line in ["", "st art", "send 10", "start now", "стоп"] {
            assert_eq!(parse_control(line), Control::Unknown, "{line}");
        }
    }

    #[test]
    fn event_names_are_stable() {
        assert_eq!(event::ARMED, "armed");
        assert_eq!(event::RECORDING, "recording");
        assert_eq!(event::DONE, "done");
        assert_eq!(event::ERROR, "error");
        assert_eq!(event::WAKE, "wake");
    }
}
