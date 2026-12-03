//! `uropay voice`: one bounded command from the microphone, then the same strict path.
//!
//! The microphone lives in a separate process (`voice-listener`, stage 6.4). This command
//! only orchestrates it:
//!
//! 1. spawn the listener, wait for `armed`;
//! 2. send `start` — the only activation, explicit and user-initiated;
//! 3. collect framed events and audio; the listener enforces 3 s / 0.8 s / 15 s;
//! 4. `no_speech` and `cancelled` become errors and nothing is sent;
//! 5. otherwise the WAV is built in memory, sent to Gemini, validated by
//!    `uropay_intent::Intent::from_model_json` and planned by the usual planner.
//!
//! Ctrl-C during a recording sends `cancel` to the listener: the process stays alive until
//! it answers `done`, and no audio is produced. No audio file is written and no transcript
//! is kept. The listener has no access to the wallet key.

use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;
use zeroize::Zeroizing;

use uropay_core::{Config, Error, Result};
use uropay_intent::MAX_AUDIO_BYTES;
use uropay_signer::macos::MacKeychain;
use uropay_signer::{Item, KeychainStore};
use uropay_voice::frame::{read_frame, OwnedFrame};
use uropay_voice::ipc::event;
use uropay_voice::wav_16k_mono;

use crate::cli::{IntentArgs, VoiceArgs};
use crate::intent;

/// What the listener said about one command.
struct Recording {
    sample_rate: u32,
    truncated: bool,
    samples: Vec<i16>,
}

/// The stdin handle of the currently recording listener, for the Ctrl-C handler.
static CANCEL_HANDLE: OnceLock<Mutex<Option<Arc<Mutex<ChildStdin>>>>> = OnceLock::new();

fn cancel_handle() -> &'static Mutex<Option<Arc<Mutex<ChildStdin>>>> {
    CANCEL_HANDLE.get_or_init(|| Mutex::new(None))
}

/// Ctrl-C cancels the recording instead of killing the process mid-frame. The listener
/// still answers `done`, so the app exits with a clean `VoiceCancelled`.
fn install_cancel_handler() -> Result<()> {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    if *INSTALLED.get_or_init(|| {
        ctrlc::set_handler(|| {
            if let Ok(handle) = cancel_handle().lock() {
                if let Some(stdin) = handle.as_ref() {
                    if let Ok(mut stdin) = stdin.lock() {
                        let _ = writeln!(stdin, "cancel");
                        let _ = stdin.flush();
                    }
                }
            }
        })
        .is_ok()
    }) {
        Ok(())
    } else {
        Err(Error::VoiceUnavailable {
            reason: "cannot install the cancel handler",
        })
    }
}

/// Locates the listener binary next to this executable, then in the build tree, then PATH.
fn listener_command() -> Command {
    if let Ok(current) = std::env::current_exe() {
        let beside = current.with_file_name("voice-listener");
        if beside.is_file() {
            return Command::new(beside);
        }
    }
    Command::new("voice-listener")
}

struct Listener {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
}

impl Listener {
    fn spawn(args: &VoiceArgs) -> Result<Self> {
        let mut command = listener_command();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(device) = &args.device {
            command.arg("--device").arg(device);
        }
        if args.list_devices {
            command.arg("--list-devices");
        }

        let mut child = command.spawn().map_err(|_| Error::VoiceUnavailable {
            reason: "cannot start the voice listener",
        })?;
        let stdin = child.stdin.take().ok_or(Error::VoiceUnavailable {
            reason: "the voice listener has no stdin",
        })?;
        let stdout = child.stdout.take().ok_or(Error::VoiceUnavailable {
            reason: "the voice listener has no stdout",
        })?;
        Ok(Self {
            child,
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: BufReader::new(stdout),
        })
    }

    fn send(&self, control: &str) -> Result<()> {
        let mut stdin = self.stdin.lock().map_err(|_| Error::VoiceUnavailable {
            reason: "the listener stdin lock is poisoned",
        })?;
        writeln!(stdin, "{control}")
            .and_then(|()| stdin.flush())
            .map_err(|_| Error::VoiceUnavailable {
                reason: "cannot send control to the voice listener",
            })
    }

    fn next(&mut self) -> Result<Value> {
        match read_frame(&mut self.stdout).map_err(|_| Error::VoiceUnavailable {
            reason: "broken framing from the voice listener",
        })? {
            Some(OwnedFrame::Event(value)) => Ok(value),
            Some(OwnedFrame::Audio { .. }) => Err(Error::VoiceUnavailable {
                reason: "audio before the listener was armed",
            }),
            None => Err(Error::VoiceUnavailable {
                reason: "the voice listener exited",
            }),
        }
    }

    fn await_event(&mut self, wanted: &str) -> Result<Value> {
        loop {
            let event_value = self.next()?;
            match event_value.get("event").and_then(Value::as_str) {
                Some(name) if name == wanted => return Ok(event_value),
                Some(event::ERROR) => {
                    return Err(Error::VoiceUnavailable {
                        reason: "the voice listener reported an error",
                    })
                }
                Some(_) => {}
                None => {
                    return Err(Error::VoiceUnavailable {
                        reason: "an event without a name",
                    })
                }
            }
        }
    }

    fn record(&mut self) -> Result<Recording> {
        self.send("start")?;

        let mut sample_rate: u32 = uropay_voice::SAMPLE_RATE;
        let mut samples: Vec<i16> = Vec::new();
        let mut expected_seq: u32 = 0;
        let mut truncated = false;

        loop {
            match read_frame(&mut self.stdout).map_err(|_| Error::VoiceUnavailable {
                reason: "broken framing from the voice listener",
            })? {
                Some(OwnedFrame::Audio {
                    seq,
                    samples: chunk,
                }) => {
                    if seq != expected_seq {
                        return Err(Error::VoiceUnavailable {
                            reason: "audio frames arrived out of order",
                        });
                    }
                    expected_seq += 1;
                    if (samples.len() + chunk.len()) * 2 > MAX_AUDIO_BYTES {
                        return Err(Error::AudioTooLarge {
                            max_bytes: MAX_AUDIO_BYTES,
                        });
                    }
                    samples.extend_from_slice(&chunk);
                }
                Some(OwnedFrame::Event(value)) => {
                    match value.get("event").and_then(Value::as_str) {
                        Some(event::ARMED) => {
                            sample_rate = value
                                .get("sample_rate")
                                .and_then(Value::as_u64)
                                .and_then(|rate| u32::try_from(rate).ok())
                                .ok_or(Error::VoiceUnavailable {
                                    reason: "the listener did not report a sample rate",
                                })?;
                        }
                        Some(event::TRUNCATED) => truncated = true,
                        Some(event::DONE) => {
                            let decision = value
                                .get("decision")
                                .and_then(Value::as_str)
                                .unwrap_or("none");
                            return match decision {
                                "send" => Ok(Recording {
                                    sample_rate,
                                    truncated,
                                    samples,
                                }),
                                _ => match value.get("reason").and_then(Value::as_str) {
                                    Some("cancelled") => Err(Error::VoiceCancelled),
                                    _ => Err(Error::VoiceNoSpeech),
                                },
                            };
                        }
                        Some(event::ERROR) => {
                            return Err(Error::VoiceUnavailable {
                                reason: "the voice listener reported an error",
                            })
                        }
                        Some(_) => {}
                        None => {
                            return Err(Error::VoiceUnavailable {
                                reason: "an event without a name",
                            })
                        }
                    }
                }
                None => {
                    return Err(Error::VoiceUnavailable {
                        reason: "the voice listener exited",
                    })
                }
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Ok(mut handle) = cancel_handle().lock() {
            *handle = None;
        }
        let _ = self.send("quit");
        let _ = self.child.wait();
    }
}

/// Records exactly one command, or explains why there is none.
fn resolved(args: &VoiceArgs, config: &Config) -> VoiceArgs {
    VoiceArgs {
        device: args.device.clone().or_else(|| config.voice_device.clone()),
        ..args.clone()
    }
}

fn record_command(args: &VoiceArgs) -> Result<Recording> {
    install_cancel_handler()?;
    let mut listener = Listener::spawn(args)?;
    listener.await_event(event::ARMED)?;
    if let Ok(mut handle) = cancel_handle().lock() {
        *handle = Some(Arc::clone(&listener.stdin));
    }
    listener.record()
}

/// Reports the length of one command without Gemini and without a plan.
fn record_only(args: &VoiceArgs) -> Result<()> {
    let recording = record_command(args)?;
    let ms = u64::try_from(recording.samples.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(1_000)
        / u64::from(recording.sample_rate.max(1));
    println!(
        "Recorded {} ms at {} Hz{}.",
        ms,
        recording.sample_rate,
        if recording.truncated {
            " (truncated at the duration limit)"
        } else {
            ""
        }
    );
    println!("Record only: the audio was not sent anywhere and not saved.");
    Ok(())
}

/// Records and understands one command. The only activation is the explicit `start`.
///
/// # Errors
///
/// [`Error::VoiceNoSpeech`] / [`Error::VoiceCancelled`] when there is no command,
/// [`Error::VoiceUnavailable`] when the listener cannot run, plus Gemini and strict-intent
/// errors. Never signs or sends.
pub async fn capture_intent(
    config: &Config,
    model: &str,
    device: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let args = VoiceArgs {
        list_devices: false,
        device: device.map(ToOwned::to_owned),
        model: model.to_owned(),
        record_only: false,
        contacts: None,
    };
    let duck = crate::sound::duck(config);
    let recording = record_command(&args)?;
    drop(duck);

    let wav = Zeroizing::new(wav_16k_mono(&recording.samples, recording.sample_rate));
    let key = MacKeychain::new().load(Item::GEMINI_KEY)?;
    let client = uropay_intent::Client::new(key, model)?;
    client.understand(&wav, "audio/wav").await
}

/// Runs `uropay voice` (plan only; `--record-only`; `--list-devices`).
///
/// # Errors
///
/// [`Error::VoiceNoSpeech`] / [`Error::VoiceCancelled`] when nothing is sent,
/// [`Error::VoiceUnavailable`] when the listener cannot run, plus the usual Gemini, intent
/// and planning errors. Nothing here can sign or send.
pub async fn run(config: &Config, args: &VoiceArgs) -> Result<()> {
    if args.list_devices {
        let mut listener = Listener::spawn(args)?;
        let value = listener.await_event(event::DEVICES)?;
        let names = value
            .get("names")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for name in names {
            if let Some(name) = name.as_str() {
                println!("{name}");
            }
        }
        return Ok(());
    }

    if args.record_only {
        return record_only(&resolved(args, config));
    }

    let device = args.device.as_deref().or(config.voice_device.as_deref());
    let intent = capture_intent(config, &args.model, device).await?;
    let intent_args = IntentArgs {
        audio: None,
        response: None,
        model: args.model.clone(),
        contacts: args.contacts.clone(),
    };
    intent::run_intent(config, &intent_args, intent).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    #[test]
    fn the_listener_is_a_separate_program_not_a_crate_import() {
        // The voice command must not capture audio in-process: it spawns the listener, and
        // the app does not depend on the audio host library at all.
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("cpal"));
        assert!(!manifest.contains("voice-listener"));

        let source = include_str!("voice.rs");
        assert!(source.contains("Command::new"));
        assert!(source.contains("\"start\""));
        assert!(source.contains("\"cancel\""));
    }
}
