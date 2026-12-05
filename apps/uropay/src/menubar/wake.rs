//! The wake-word supervisor of the menu-bar item (stages 6.6 and 7.2, ADR 0017).
//!
//! A background thread keeps one `voice-listener --wake-model <dir>` running. On `wake` it
//! starts `uropay menubar --overlay`, waits for that panel to close and sends `resume`, so a
//! second «Уро» cannot open a second panel. The listener emits only events here: the audio it
//! hears while waiting never leaves it.
//!
//! - A listener that dies is restarted with a growing pause; after [`MAX_RESTARTS`] quick
//!   failures in a row the supervisor gives up and logs why, instead of looping forever.
//! - "Listen for «Uro»" in the menu turns the listener off (the process is stopped, the
//!   microphone is released) and on again.
//! - This thread holds no secret: the Gemini key and the wallet key are read only by the
//!   panel process.

use std::io::{BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uropay_voice::frame::{read_frame, OwnedFrame};
use uropay_voice::ipc::event;

use uropay_core::SpeechLanguage;

use crate::voice;

/// Folder name of the wake-word model inside `<data dir>/models` (`scripts/fetch_vosk.sh`).
pub const MODEL_NAME: &str = "vosk-model-small-ru-0.22";

/// Quick failures in a row before the supervisor stops trying.
const MAX_RESTARTS: u32 = 5;
/// A listener that lived this long was healthy; its exit does not count as a failure streak.
const HEALTHY_AFTER: Duration = Duration::from_secs(60);

/// The English model for commands (`scripts/fetch_vosk.sh`, ADR 0027). Not used for the wake
/// word, which is Russian.
pub const EN_MODEL_NAME: &str = "vosk-model-small-en-us-0.15";

/// Speech-to-text models for the language chosen in the settings (ADR 0029) that are
/// downloaded: Russian first, then English.
#[must_use]
pub fn speech_model_dirs() -> Vec<PathBuf> {
    let language = uropay_core::config::default_path()
        .and_then(|path| uropay_core::Config::load_or_default(&path))
        .map(|config| config.speech_language)
        .unwrap_or_default();
    speech_model_dirs_for(language)
}

/// The model folders a language uses, by name.
#[must_use]
pub fn speech_model_names(language: SpeechLanguage) -> &'static [&'static str] {
    match language {
        SpeechLanguage::Auto => &[MODEL_NAME, EN_MODEL_NAME],
        SpeechLanguage::Ru => &[MODEL_NAME],
        SpeechLanguage::En => &[EN_MODEL_NAME],
    }
}

/// Downloaded speech models of `language`.
#[must_use]
pub fn speech_model_dirs_for(language: SpeechLanguage) -> Vec<PathBuf> {
    let Ok(models) = uropay_core::config::default_data_dir().map(|dir| dir.join("models")) else {
        return Vec::new();
    };
    speech_model_names(language)
        .iter()
        .map(|name| models.join(name))
        .filter(|dir| model_present(dir))
        .collect()
}

/// Where the model is expected, if the data directory is known.
#[must_use]
pub fn model_dir() -> Option<PathBuf> {
    uropay_core::config::default_data_dir()
        .ok()
        .map(|dir| dir.join("models").join(MODEL_NAME))
}

/// Whether a model folder looks complete enough to try.
#[must_use]
pub fn model_present(dir: &Path) -> bool {
    dir.join("am").is_dir() && dir.join("conf").is_dir() && dir.join("graph").is_dir()
}

/// Handle to the supervisor thread.
pub struct Supervisor {
    enabled: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Supervisor {
    /// Starts supervising a wake listener for `model` on `device` (`None`: system default).
    #[must_use]
    pub fn start(model: PathBuf, device: Option<String>) -> Self {
        let enabled = Arc::new(AtomicBool::new(true));
        let child = Arc::new(Mutex::new(None));
        let (thread_enabled, thread_child) = (Arc::clone(&enabled), Arc::clone(&child));
        std::thread::spawn(move || {
            supervise(&model, device.as_deref(), &thread_enabled, &thread_child)
        });
        Self { enabled, child }
    }

    /// Turns listening on or off. Off stops the listener and releases the microphone.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
        if !on {
            stop(&self.child);
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

fn stop(slot: &Mutex<Option<Child>>) {
    if let Ok(mut slot) = slot.lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn supervise(
    model: &Path,
    device: Option<&str>,
    enabled: &AtomicBool,
    slot: &Mutex<Option<Child>>,
) {
    let mut failures: u32 = 0;
    loop {
        if !enabled.load(Ordering::SeqCst) {
            failures = 0;
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        let started = Instant::now();
        if let Err(reason) = listen_once(model, device, enabled, slot) {
            tracing::warn!(reason, "wake listener stopped");
        }
        stop(slot);
        if !enabled.load(Ordering::SeqCst) {
            continue; // turned off from the menu: not a failure
        }
        if started.elapsed() >= HEALTHY_AFTER {
            failures = 0;
        }
        failures += 1;
        if failures > MAX_RESTARTS {
            tracing::error!(
                failures,
                "wake listener keeps failing; «Уро» is off until UroPay restarts"
            );
            enabled.store(false, Ordering::SeqCst);
            return;
        }
        std::thread::sleep(Duration::from_secs(1 << failures.min(5)));
    }
}

/// Runs one listener until it exits. Each `wake` opens the panel and waits for it.
fn listen_once(
    model: &Path,
    device: Option<&str>,
    enabled: &AtomicBool,
    slot: &Mutex<Option<Child>>,
) -> Result<(), &'static str> {
    let mut command = voice::listener_command();
    command
        .arg("--wake-model")
        .arg(model)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(device) = device {
        command.arg("--device").arg(device);
    }
    let mut child = command
        .spawn()
        .map_err(|_| "cannot start the voice listener")?;
    let mut stdin = child.stdin.take().ok_or("the listener has no stdin")?;
    let stdout = child.stdout.take().ok_or("the listener has no stdout")?;
    slot.lock()
        .map_err(|_| "listener slot poisoned")?
        .replace(child);
    let mut stdout = BufReader::new(stdout);

    loop {
        match read_frame(&mut stdout) {
            Ok(Some(OwnedFrame::Event(value))) => {
                match value.get("event").and_then(serde_json::Value::as_str) {
                    Some(event::WAKE) => {
                        if enabled.load(Ordering::SeqCst) {
                            open_panel();
                        }
                        writeln!(stdin, "resume")
                            .and_then(|()| stdin.flush())
                            .map_err(|_| "cannot resume the listener")?;
                    }
                    Some(event::ARMED) => tracing::info!("listening for «Уро»"),
                    Some(event::ERROR) => {
                        // `kind` and `message` are fixed strings from the listener, no audio.
                        let message = value
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("unknown");
                        tracing::warn!(message, "wake listener error");
                    }
                    _ => {}
                }
            }
            Ok(Some(OwnedFrame::Audio { .. })) => return Err("audio from a wake listener"),
            Ok(None) => return Err("the listener exited"),
            Err(_) => return Err("broken framing from the listener"),
        }
    }
}

/// Starts the panel and blocks until it closes.
fn open_panel() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            tracing::error!(%error, "cannot locate own executable");
            return;
        }
    };
    match Command::new(exe).args(["menubar", "--overlay"]).status() {
        Ok(status) if !status.success() => tracing::warn!(%status, "the panel exited"),
        Ok(_) => {}
        Err(error) => tracing::error!(%error, "cannot start the panel"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{model_present, speech_model_names, EN_MODEL_NAME, MODEL_NAME};
    use uropay_core::SpeechLanguage;

    #[test]
    fn the_command_language_picks_the_speech_models() {
        assert_eq!(
            speech_model_names(SpeechLanguage::Auto),
            [MODEL_NAME, EN_MODEL_NAME]
        );
        assert_eq!(speech_model_names(SpeechLanguage::Ru), [MODEL_NAME]);
        assert_eq!(speech_model_names(SpeechLanguage::En), [EN_MODEL_NAME]);
    }

    #[test]
    fn an_incomplete_model_folder_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_NAME);
        assert!(!model_present(&model));
        for part in ["am", "conf"] {
            std::fs::create_dir_all(model.join(part)).unwrap();
        }
        assert!(!model_present(&model));
        std::fs::create_dir_all(model.join("graph")).unwrap();
        assert!(model_present(&model));
    }

    #[test]
    fn the_supervisor_never_touches_a_key() {
        let source = include_str!("wake.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        for forbidden in ["Keychain", "uropay_signer", "flow::", "Item::"] {
            assert!(!production.contains(forbidden), "{forbidden}");
        }
    }
}
