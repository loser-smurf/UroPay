//! `uropay voice`: one bounded command from the microphone, then the same strict path.
//!
//! The microphone lives in a separate process (`voice-listener`, stage 6.4). This command
//! only orchestrates it:
//!
//! 1. spawn the listener, wait for `armed`;
//! 2. send `start` — the only activation, explicit and user-initiated;
//! 3. collect framed events and audio; the listener enforces 3 s / 1.2 s / 15 s;
//! 4. `no_speech` and `cancelled` become errors and nothing is sent;
//! 5. otherwise the listener has already turned the command into text **on this Mac**
//!    (Vosk, ADR 0026); number words become digits locally, and only that text goes to
//!    Gemini, which answers JSON. The answer is validated by
//!    `uropay_intent::Intent::from_model_json`, its amount is checked against the local
//!    text, and it is planned by the usual planner.
//!
//! Audio never leaves the Mac. Ctrl-C during a recording sends `cancel` to the listener: the
//! process stays alive until it answers `done`, and no audio is produced. No audio file is
//! written and no transcript is kept. The listener has no access to the wallet key.

use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use uropay_core::{Config, Error, Result};
use uropay_voice::frame::{read_frame, OwnedFrame};
use uropay_voice::ipc::event;

use crate::cli::{IntentArgs, VoiceArgs};
use crate::intent;

/// Largest command kept in memory, in bytes of 16-bit audio (about four minutes at 16 kHz;
/// the listener stops a command at 15 s).
const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;

/// The local speech models (`scripts/fetch_vosk.sh`) that are downloaded: Russian and
/// English. The listener keeps the most confident text of the two.
fn speech_models() -> Vec<std::path::PathBuf> {
    crate::menubar::wake::speech_model_dirs()
}

/// What the listener said about one command. Lives in memory only; never written to disk.
pub struct Recording {
    /// Sample rate reported by the listener.
    pub sample_rate: u32,
    /// The 15 s cap cut the command short.
    pub truncated: bool,
    /// The command as text, recognized on this Mac by the listener's Vosk model. `None`
    /// without the model or when nothing was recognized.
    pub text: Option<String>,
    /// Whether the listener heard the numbers of [`Recording::text`] confidently and its two
    /// readings agreed on them (ADR 0028). `false`: an amount is refused.
    pub amount_sure: bool,
    samples: Vec<i16>,
}

/// Input levels of a recording, in whole percent of full scale. Integers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levels {
    /// Loudest sample.
    pub peak_percent: u8,
    /// Root mean square over the whole command.
    pub rms_percent: u8,
}

impl Recording {
    /// Length of the command in milliseconds.
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        u64::try_from(self.samples.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(1_000)
            / u64::from(self.sample_rate.max(1))
    }

    /// Peak and RMS level, for the microphone test.
    #[must_use]
    pub fn levels(&self) -> Levels {
        levels_of(&self.samples)
    }
}

/// Integer peak and RMS of `samples` as percent of `i16` full scale.
fn levels_of(samples: &[i16]) -> Levels {
    const FULL_SCALE: u64 = 32_767;
    if samples.is_empty() {
        return Levels {
            peak_percent: 0,
            rms_percent: 0,
        };
    }
    let peak = samples
        .iter()
        .map(|sample| u64::from(sample.unsigned_abs()))
        .max()
        .unwrap_or(0)
        .min(FULL_SCALE);
    let squares: u128 = samples
        .iter()
        .map(|sample| u128::from(sample.unsigned_abs()).pow(2))
        .sum();
    let count = u128::try_from(samples.len()).unwrap_or(u128::MAX);
    let mean = u64::try_from(squares / count).unwrap_or(u64::MAX);
    let rms = mean.isqrt().min(FULL_SCALE);
    let percent = |value: u64| u8::try_from(value * 100 / FULL_SCALE).unwrap_or(100);
    Levels {
        peak_percent: percent(peak),
        rms_percent: percent(rms),
    }
}

/// The stdin handle of the currently recording listener, for the Ctrl-C handler.
static CANCEL_HANDLE: OnceLock<Mutex<Option<Arc<Mutex<ChildStdin>>>>> = OnceLock::new();

fn cancel_handle() -> &'static Mutex<Option<Arc<Mutex<ChildStdin>>>> {
    CANCEL_HANDLE.get_or_init(|| Mutex::new(None))
}

/// Asks the listener that is recording right now to cancel. No-op when nothing records.
///
/// The listener answers `done`/cancelled and produces no audio, so the caller gets a clean
/// [`Error::VoiceCancelled`]. Used by Ctrl-C and by the settings window's cancel button.
pub fn cancel_current() {
    if let Ok(handle) = cancel_handle().lock() {
        if let Some(stdin) = handle.as_ref() {
            if let Ok(mut stdin) = stdin.lock() {
                let _ = writeln!(stdin, "cancel");
                let _ = stdin.flush();
            }
        }
    }
}

/// Ctrl-C cancels the recording instead of killing the process mid-frame. The listener
/// still answers `done`, so the app exits with a clean `VoiceCancelled`.
fn install_cancel_handler() -> Result<()> {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    if *INSTALLED.get_or_init(|| ctrlc::set_handler(cancel_current).is_ok()) {
        Ok(())
    } else {
        Err(Error::VoiceUnavailable {
            reason: "cannot install the cancel handler",
        })
    }
}

/// Locates the listener binary next to this executable, then in the build tree, then PATH.
pub(crate) fn listener_command() -> Command {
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
        } else {
            // The command is turned into text on this Mac, in Russian or English.
            for model in speech_models() {
                command.arg("--speech-model").arg(model);
            }
            // Contact names (never addresses) help the recognizer hear them (ADR 0028).
            for name in intent::contact_names(args.contacts.as_deref()) {
                command.arg(format!("--name={name}"));
            }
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

    /// Records one command; `on_event` sees every named listener event as it arrives.
    fn record(&mut self, on_event: &mut dyn FnMut(&str)) -> Result<Recording> {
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
                    if let Some(name) = value.get("event").and_then(Value::as_str) {
                        on_event(name);
                    }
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
                                    text: value
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned),
                                    amount_sure: value
                                        .get("amount_sure")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false),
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

fn record_command(args: &VoiceArgs, on_event: &mut dyn FnMut(&str)) -> Result<Recording> {
    install_cancel_handler()?;
    let mut listener = Listener::spawn(args)?;
    listener.await_event(event::ARMED)?;
    if let Ok(mut handle) = cancel_handle().lock() {
        *handle = Some(Arc::clone(&listener.stdin));
    }
    listener.record(on_event)
}

fn listener_args(device: Option<&str>, list_devices: bool) -> VoiceArgs {
    VoiceArgs {
        list_devices,
        device: device.map(ToOwned::to_owned),
        model: uropay_intent::DEFAULT_MODEL.to_owned(),
        record_only: false,
        contacts: None,
    }
}

/// Input device names, as the listener sees them. Records nothing.
///
/// # Errors
///
/// [`Error::VoiceUnavailable`] when the listener cannot run.
pub fn list_devices() -> Result<Vec<String>> {
    let mut listener = Listener::spawn(&listener_args(None, true))?;
    let value = listener.await_event(event::DEVICES)?;
    Ok(value
        .get("names")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default())
}

/// Records one bounded command through the listener, without Gemini. The microphone test.
///
/// # Errors
///
/// [`Error::VoiceNoSpeech`], [`Error::VoiceCancelled`], [`Error::VoiceUnavailable`].
pub fn record(device: Option<&str>, on_event: &mut dyn FnMut(&str)) -> Result<Recording> {
    record_command(&listener_args(device, false), on_event)
}

/// The command text of a recording, or why there is none. Nothing is sent without it:
/// audio never goes to Gemini.
///
/// # Errors
///
/// [`Error::VoiceUnavailable`] without the local speech model, [`Error::VoiceNoSpeech`]
/// when it recognized nothing.
fn command_text(recording: &Recording) -> Result<&str> {
    match recording.text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => Ok(text),
        _ if speech_models().is_empty() => Err(Error::VoiceUnavailable {
            reason: "the local speech model is missing: run scripts/fetch_vosk.sh",
        }),
        _ => Err(Error::VoiceNoSpeech),
    }
}

/// Sends the text of one recording to Gemini and validates the answer strictly. Reads the
/// Gemini key from the Keychain (no Touch ID). Never plans, signs or sends.
///
/// # Errors
///
/// [`command_text`] errors, Keychain, Gemini and strict-intent errors.
pub async fn understand(
    recording: &Recording,
    model: &str,
    contacts: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let text = command_text(recording)?;
    let key = crate::gemini_key::load()?;
    let client = uropay_intent::Client::new(key, model)?;
    let names = intent::contact_names(contacts);
    let heard = LocalText {
        text: text.to_owned(),
        amount_sure: recording.amount_sure,
    };
    understand_checked(&client, &heard, &names).await
}

/// The local text as it is sent and checked: number words → digits, scrubbed, capped.
pub(crate) fn local_command(text: &str) -> uropay_intent::Transcript {
    uropay_intent::Transcript::from_untrusted(&uropay_intent::digits(text))
}

/// Understands one command the way every voice path does: the local text goes to Gemini,
/// and the intent must agree with that same local text ([`cross_check`]) — the amount in
/// Gemini's JSON is checked against digits made on this Mac.
///
/// # Errors
///
/// Gemini and strict-intent errors, [`Error::AmountMismatch`] and
/// [`Error::CommandIncomplete`] from the cross-check, [`Error::AmountUnverified`] for an
/// amount the recognizer was not sure of.
pub(crate) async fn understand_checked(
    client: &uropay_intent::Client,
    heard: &LocalText,
    names: &[String],
) -> Result<uropay_intent::Intent> {
    let local = local_command(&heard.text);
    let understood = client.understand_text(&local, names).await?;
    require_sure_amount(
        cross_check(understood.intent, Some(&local)),
        heard.amount_sure,
    )
}

/// A command recognized on this Mac.
pub struct LocalText {
    /// The text as the recognizer heard it.
    pub text: String,
    /// Whether its numbers were heard confidently (ADR 0028); typed text is sure.
    pub amount_sure: bool,
}

/// Refuses an amount the recognizer was not sure of ([`Error::AmountUnverified`]: «repeat
/// the command»). The cross-check cannot catch a misheard number: the local text and Gemini
/// then agree on the same wrong amount, as «zero point zero one» heard as «point zero one».
/// A command without an amount (balance) passes.
fn require_sure_amount(
    intent: Result<uropay_intent::Intent>,
    amount_sure: bool,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if !amount_sure && intent.amount().is_some() {
        return Err(Error::AmountUnverified);
    }
    Ok(intent)
}

/// Reports the length of one command without Gemini and without a plan.
fn record_only(args: &VoiceArgs) -> Result<()> {
    let recording = record_command(args, &mut |_| {})?;
    let ms = recording.duration_ms();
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
    contacts: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let args = VoiceArgs {
        list_devices: false,
        device: device.map(ToOwned::to_owned),
        model: model.to_owned(),
        record_only: false,
        contacts: contacts.map(ToOwned::to_owned),
    };
    capture_intent_reporting(config, &args, &mut |_| {}).await
}

/// [`capture_intent`] with listener progress reported to `on_event`, plus `"understanding"`
/// once the audio goes to Gemini. Used by the settings window.
///
/// # Errors
///
/// As [`capture_intent`].
pub async fn capture_intent_reporting(
    config: &Config,
    args: &VoiceArgs,
    on_event: &mut dyn FnMut(&str),
) -> Result<uropay_intent::Intent> {
    let duck = crate::sound::duck(config);
    let recording = record_command(args, on_event);
    drop(duck);
    let recording = recording?;

    on_event(UNDERSTANDING);
    understand(
        &recording,
        &model_for(config, &args.model),
        args.contacts.as_deref(),
    )
    .await
}

/// Progress name reported after recording, while Gemini is working.
pub const UNDERSTANDING: &str = "understanding";

/// What the settings window shows after recognition: what was said and what it means.
/// Each half fails on its own, so a failed transcript does not hide the intent.
pub struct Recognition {
    /// The command as recognized on this Mac, with digits — exactly what went to Gemini.
    pub transcript: Result<uropay_intent::Transcript>,
    /// The strictly validated intent, from the usual request.
    pub intent: Result<uropay_intent::Intent>,
    /// The model's JSON behind `intent`, pretty-printed, when the parser accepted it.
    pub json: Option<String>,
}

/// Refuses an intent whose amount disagrees with the digits in the transcript of the same
/// audio: the two readings disagree on how much money moves, so nothing goes further.
/// A transfer or a swap without a transcript is refused too ([`Error::AmountUnverified`]):
/// an unchecked amount is not good enough to move money. A balance request needs no check.
fn cross_check(
    intent: Result<uropay_intent::Intent>,
    transcript: Option<&uropay_intent::Transcript>,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if transcript.is_none() && intent.amount().is_some() {
        return Err(Error::AmountUnverified);
    }
    if let (Some(transcript), uropay_intent::Intent::Swap(_)) = (transcript, &intent) {
        if uropay_intent::buy_without_payment(transcript.as_str()) {
            return Err(Error::CommandIncomplete { missing: "amount" });
        }
    }
    match (transcript, intent.amount()) {
        (Some(transcript), Some(amount))
            if !uropay_intent::amount_agrees_with_transcript(&intent, transcript.as_str()) =>
        {
            Err(Error::AmountMismatch {
                understood: amount.to_string(),
            })
        }
        _ => Ok(intent),
    }
}

/// The Gemini model to use: an explicit `--model` wins; the CLI default gives way to
/// `gemini_model` from the settings.
#[must_use]
pub fn model_for(config: &Config, requested: &str) -> String {
    if requested == uropay_intent::DEFAULT_MODEL {
        config
            .gemini_model
            .clone()
            .unwrap_or_else(|| requested.to_owned())
    } else {
        requested.to_owned()
    }
}

/// Recognition for the settings window and the voice panel: one command, recognized on this
/// Mac, then one Gemini request with its text. Never plans, signs or sends.
///
/// # Errors
///
/// Recording errors and [`command_text`] errors; Gemini errors are reported in
/// [`Recognition::intent`], next to what was said.
pub async fn recognize(
    config: &Config,
    device: Option<&str>,
    on_event: &mut dyn FnMut(&str),
) -> Result<Recognition> {
    let args = listener_args(device, false);
    let duck = crate::sound::duck(config);
    let recording = record_command(&args, on_event);
    drop(duck);
    let recording = recording?;
    let local = local_command(command_text(&recording)?);

    on_event(UNDERSTANDING);
    let key = crate::gemini_key::load()?;
    let names = intent::contact_names(None);
    let client = uropay_intent::Client::new(key, &model_for(config, &args.model))?;
    let (intent, json) = match client.understand_text(&local, &names).await {
        Ok(understood) => (understood.intent, Some(understood.json)),
        Err(error) => (Err(error), None),
    };
    let intent = require_sure_amount(cross_check(intent, Some(&local)), recording.amount_sure);
    Ok(Recognition {
        transcript: Ok(local),
        intent,
        json,
    })
}

/// Recognizes a 16-bit PCM WAV file on this Mac through the listener (`--transcribe`), for
/// `uropay intent --audio` and the recognition check. The file never leaves the Mac.
///
/// # Errors
///
/// [`Error::VoiceUnavailable`] without the speech model or for an unreadable file,
/// [`Error::VoiceNoSpeech`] when nothing was recognized.
pub fn transcribe_file(path: &std::path::Path, contacts: Option<&str>) -> Result<LocalText> {
    let models = speech_models();
    if models.is_empty() {
        return Err(Error::VoiceUnavailable {
            reason: "the local speech model is missing: run scripts/fetch_vosk.sh",
        });
    }
    let mut command = listener_command();
    for model in models {
        command.arg("--speech-model").arg(model);
    }
    for name in intent::contact_names(contacts) {
        command.arg(format!("--name={name}"));
    }
    command
        .arg("--transcribe")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = command.spawn().map_err(|_| Error::VoiceUnavailable {
        reason: "cannot start the voice listener",
    })?;
    let stdout = child.stdout.take().ok_or(Error::VoiceUnavailable {
        reason: "the voice listener has no stdout",
    })?;
    let mut reader = BufReader::new(stdout);
    let answer = loop {
        match read_frame(&mut reader) {
            Ok(Some(OwnedFrame::Event(value))) => {
                match value.get("event").and_then(Value::as_str) {
                    Some(event::TRANSCRIPT) => break Ok(value),
                    Some(event::ERROR) => {
                        break Err(Error::VoiceUnavailable {
                            reason: "the voice listener could not read the file",
                        })
                    }
                    _ => {}
                }
            }
            Ok(Some(OwnedFrame::Audio { .. })) => {}
            Ok(None) | Err(_) => {
                break Err(Error::VoiceUnavailable {
                    reason: "the voice listener exited",
                })
            }
        }
    };
    let _ = child.wait();
    let answer = answer?;
    let text = answer
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
        .ok_or(Error::VoiceNoSpeech)?;
    Ok(LocalText {
        text,
        amount_sure: answer
            .get("amount_sure")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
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
        for name in list_devices()? {
            println!("{name}");
        }
        return Ok(());
    }

    if args.record_only {
        return record_only(&resolved(args, config));
    }

    let device = args.device.as_deref().or(config.voice_device.as_deref());
    let intent = capture_intent(config, &args.model, device, args.contacts.as_deref()).await?;
    let intent_args = IntentArgs {
        audio: None,
        text: None,
        response: None,
        model: args.model.clone(),
        contacts: args.contacts.clone(),
        understand_only: false,
    };
    intent::run_intent(config, &intent_args, intent).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{levels_of, Levels};

    #[test]
    fn an_amount_the_recognizer_was_not_sure_of_is_refused_and_a_balance_is_not() {
        use super::require_sure_amount;
        use uropay_core::Error;
        use uropay_intent::Intent;

        // «zero point zero one» heard as «point zero one»: text and Gemini agree on 0.1, so
        // only the listener's doubt can stop it.
        let transfer = Intent::from_model_json(
            r#"{"action":"transfer","recipient":"Vitalik","token":"ETH","amount":"0.1"}"#,
        )
        .expect("valid");
        assert!(matches!(
            require_sure_amount(Ok(transfer.clone()), false),
            Err(Error::AmountUnverified)
        ));
        assert_eq!(
            require_sure_amount(Ok(transfer.clone()), true).expect("sure"),
            transfer
        );
        assert_eq!(
            require_sure_amount(Ok(Intent::Balance), false).expect("no amount"),
            Intent::Balance
        );
        assert!(matches!(
            require_sure_amount(Err(Error::CommandNotUnderstood), true),
            Err(Error::CommandNotUnderstood)
        ));
    }

    #[test]
    fn local_number_words_check_the_amount_gemini_returns() {
        use super::{cross_check, local_command};
        use uropay_core::Error;
        use uropay_intent::Intent;

        // What Vosk writes: words, lowercase, no punctuation.
        let local = local_command("свапни ноль целых одну десятую доллара на эфир");
        assert_eq!(local.as_str(), "свапни 0.1 доллара на эфир");
        let swap = |amount: &str| {
            Intent::from_model_json(&format!(
                r#"{{"action":"swap","token_in":"USDC","token_out":"ETH","amount_in":"{amount}"}}"#
            ))
            .expect("valid")
        };
        assert_eq!(
            cross_check(Ok(swap("0.1")), Some(&local)).expect("agrees"),
            swap("0.1")
        );
        assert!(matches!(
            cross_check(Ok(swap("1")), Some(&local)),
            Err(Error::AmountMismatch { .. })
        ));
        let cents = local_command("переведи виталику пятьдесят центов");
        let transfer = Intent::from_model_json(
            r#"{"action":"transfer","recipient":"Виталик","token":"USDC","amount":"0.5"}"#,
        )
        .expect("valid");
        assert!(cross_check(Ok(transfer), Some(&cents)).is_ok());
    }

    #[test]
    fn the_cross_check_refuses_what_was_not_said_and_keeps_what_was() {
        use super::cross_check;
        use uropay_core::Error;
        use uropay_intent::{Intent, Transcript};

        let swap = |amount: &str, from: &str, to: &str| {
            Intent::from_model_json(&format!(
                r#"{{"action":"swap","token_in":"{from}","token_out":"{to}","amount_in":"{amount}"}}"#
            ))
            .expect("valid")
        };
        let said = |text: &str| Transcript::from_untrusted(text);

        // "0.1" said, "1" understood: refused.
        assert!(matches!(
            cross_check(
                Ok(swap("1", "USDC", "ETH")),
                Some(&said("Свапни 0.1 доллара на эфир."))
            ),
            Err(Error::AmountMismatch { .. })
        ));
        // Buying with nothing said about the payment: incomplete, not a sale.
        assert!(matches!(
            cross_check(
                Ok(swap("0.01", "ETH", "USDC")),
                Some(&said("Купи 0.01 эфира"))
            ),
            Err(Error::CommandIncomplete { missing: "amount" })
        ));
        // No number at all in the speech: refused.
        assert!(matches!(
            cross_check(
                Ok(swap("1", "ETH", "USDC")),
                Some(&said("Обменяй эфир на доллары"))
            ),
            Err(Error::AmountMismatch { .. })
        ));
        // Agreement, and no transcript at all: the intent stands.
        let ok = swap("0.1", "USDC", "ETH");
        assert_eq!(
            cross_check(Ok(ok.clone()), Some(&said("Свапни 0.1 доллара на эфир"))).expect("ok"),
            ok
        );
        // Without a transcript a money-moving intent is not trusted; a balance request is.
        assert!(matches!(
            cross_check(Ok(ok), None),
            Err(Error::AmountUnverified)
        ));
        assert_eq!(
            cross_check(Ok(Intent::Balance), None).expect("balance"),
            Intent::Balance
        );
    }

    #[test]
    fn levels_are_integer_percent_of_full_scale() {
        assert_eq!(
            levels_of(&[]),
            Levels {
                peak_percent: 0,
                rms_percent: 0
            }
        );
        let full = levels_of(&[i16::MIN, i16::MAX, -32_767]);
        assert_eq!(full.peak_percent, 100);
        assert_eq!(full.rms_percent, 100);
        // A square wave at half scale: peak and RMS are both 50 %.
        let half = levels_of(&[16_384, -16_384, 16_384, -16_384]);
        assert_eq!((half.peak_percent, half.rms_percent), (50, 50));
        // Mostly silence with one click: loud peak, quiet RMS.
        let mut click = vec![0i16; 99];
        click.push(32_767);
        let click = levels_of(&click);
        assert_eq!(click.peak_percent, 100);
        // isqrt(32767² / 100) = 3276 → 9.997 %, floored to 9: integers round down.
        assert_eq!(click.rms_percent, 9);
    }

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
