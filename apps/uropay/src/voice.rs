//! `uropay voice`: one bounded command from the microphone, then the same strict path.
//!
//! The microphone lives in a separate process (`voice-listener`, stage 6.4). This command
//! only orchestrates it:
//!
//! 1. spawn the listener, wait for `armed`;
//! 2. send `start` — the only activation, explicit and user-initiated;
//! 3. collect framed events and audio; the listener enforces 3 s / 2 s / 15 s;
//! 4. `no_speech` and `cancelled` become errors and nothing is sent;
//! 5. otherwise the listener has already turned the command into text **on this Mac**
//!    (Vosk, ADR 0026); number words become digits locally, and only that text goes to
//!    Gemini, which answers JSON. The answer is validated by
//!    `uropay_intent::Intent::from_model_json`, its amount is checked against the local
//!    text, and it is planned by the usual planner.
//!
//! Only the recording of the command itself goes to Gemini, with its text (ADR 0032); nothing
//! else heard leaves the Mac. Ctrl-C during a recording sends `cancel` to the listener: the
//! process stays alive until it answers `done`, and no audio is produced. No audio file is
//! written and no transcript is kept. The listener has no access to the wallet key.

use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use uropay_core::{Config, Error, Result};
use uropay_voice::frame::{read_frame, OwnedFrame};
use uropay_voice::ipc::event;
use uropay_voice::vocabulary::Language;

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
    /// The language the listener heard, for Apple's recognizer (ADR 0030).
    pub language: Option<Language>,
    samples: Vec<i16>,
    /// Apple's recognizer started on the audio while Vosk was still working (ADR 0033).
    early_apple: std::sync::Mutex<Option<EarlyApple>>,
}

/// Apple's recognizer running on a command in a guessed language, started as soon as the
/// audio is complete, so it runs while Vosk does.
pub(crate) struct EarlyApple {
    language: Language,
    readings: std::thread::JoinHandle<Option<Vec<String>>>,
}

impl EarlyApple {
    /// Starts Apple's recognizer on `wav` in the language the command is most likely in.
    fn start(wav: Vec<u8>, names: Vec<String>) -> Self {
        let language = guessed_language();
        Self {
            language,
            readings: std::thread::spawn(move || {
                crate::apple_speech::transcribe(&wav, language, &names)
            }),
        }
    }

    /// The readings in `language`, if this run was in it; waits for it to finish.
    fn readings(self) -> (Language, Option<Vec<String>>) {
        (self.language, self.readings.join().ok().flatten())
    }
}

/// The command language before Vosk has said: the one from «Command language», or with
/// «Auto» the interface language.
fn guessed_language() -> Language {
    let config = uropay_core::config::default_path()
        .and_then(|path| Config::load_or_default(&path))
        .ok();
    match config.map(|config| (config.speech_language, config.locale)) {
        Some((uropay_core::SpeechLanguage::Ru, _)) => Language::Russian,
        Some((uropay_core::SpeechLanguage::En, _)) => Language::English,
        Some((uropay_core::SpeechLanguage::Auto, uropay_core::Locale::Ru)) => Language::Russian,
        _ => Language::English,
    }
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
    /// `names`: start Apple's recognizer with these contact names when the audio is complete.
    fn record(
        &mut self,
        names: Option<Vec<String>>,
        on_event: &mut dyn FnMut(&str),
    ) -> Result<Recording> {
        self.send("start")?;
        let mut early_apple = None;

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
                        Some(event::RECORDED) => {
                            if let Some(names) = names.clone() {
                                let wav = uropay_voice::wav_16k_mono(&samples, sample_rate);
                                early_apple = Some(EarlyApple::start(wav, names));
                            }
                        }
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
                                    language: language_of(&value),
                                    samples,
                                    early_apple: std::sync::Mutex::new(early_apple),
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

/// `apple`: start Apple's recognizer as soon as the audio is complete (a command that goes
/// on to Gemini); not for the microphone test.
fn record_command(
    args: &VoiceArgs,
    apple: bool,
    on_event: &mut dyn FnMut(&str),
) -> Result<Recording> {
    install_cancel_handler()?;
    let mut listener = Listener::spawn(args)?;
    listener.await_event(event::ARMED)?;
    if let Ok(mut handle) = cancel_handle().lock() {
        *handle = Some(Arc::clone(&listener.stdin));
    }
    let names = apple.then(|| intent::contact_names(args.contacts.as_deref()));
    listener.record(names, on_event)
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
    record_command(&listener_args(device, false), false, on_event)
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
    let names = intent::contact_names(contacts);
    let heard = reading_of(recording, &names)?;
    let key = crate::gemini_key::load()?;
    let client = uropay_intent::Client::new(key, model)?;
    understand_checked(&client, &heard, &names).await
}

/// The local text as it is sent and checked: amounts as said («$10», «005», number words)
/// → plain digits, scrubbed, capped.
pub(crate) fn local_command(text: &str) -> uropay_intent::Transcript {
    uropay_intent::Transcript::from_untrusted(&uropay_intent::normalize_dictation(text))
}

/// `ru` / `en` from a listener event.
fn language_of(value: &Value) -> Option<Language> {
    match value.get("language").and_then(Value::as_str) {
        Some("ru") => Some(Language::Russian),
        Some("en") => Some(Language::English),
        _ => None,
    }
}

/// The two readings of one command (ADR 0030): Apple's on-device recognizer gives the text,
/// Vosk's independent text checks the amount. Without Apple's text (no helper, no
/// permission, no on-device model) the Vosk text is used alone, with its own doubt.
fn hybrid_reading(
    vosk: &str,
    amount_sure: bool,
    language: Option<Language>,
    wav: &[u8],
    names: &[String],
    early: Option<EarlyApple>,
) -> LocalText {
    let both_languages = speech_models().len() > 1;
    let started = std::time::Instant::now();
    let early = early.map(EarlyApple::readings);
    let apple = apple_text(language, both_languages, wav, names, early);
    tracing::info!(ms = started.elapsed().as_millis(), "speech to text (Apple)");
    if let Some(readings) = apple {
        let apple = ether_from_vosk(confirmed_reading(readings, vosk), vosk, names);
        tracing::info!("command text from Apple's on-device recognizer; Vosk checks the amount");
        return LocalText {
            text: apple,
            amount_sure: true,
            second: Some(vosk.to_owned()),
            audio: Some(wav.to_vec()),
        };
    }
    LocalText {
        text: vosk.to_owned(),
        amount_sure,
        second: None,
        audio: Some(wav.to_vec()),
    }
}

/// Apple's readings in the language Vosk heard. With both languages on («Auto») and fewer
/// than two command words in that text, Apple hears the command in the other language too and
/// the text with more command words wins (ADR 0031), so a wrong guess by Vosk does not turn
/// Russian speech into English words. One after the other: two recognitions at once fail.
fn apple_text(
    language: Option<Language>,
    both_languages: bool,
    wav: &[u8],
    names: &[String],
    early: Option<(Language, Option<Vec<String>>)>,
) -> Option<Vec<String>> {
    let first = language?;
    // What the early run (ADR 0033) heard in a language, else a new run in it.
    let mut early = early;
    let mut readings_in = |wanted: Language| match early.take() {
        Some((language, readings)) if language == wanted => readings,
        other => {
            early = other;
            crate::apple_speech::transcribe(wav, wanted, names)
        }
    };
    let mine = readings_in(first);
    let mine_words = mine
        .as_ref()
        .map_or(0, |readings| command_words(first, &readings[0]));
    if !both_languages || mine_words >= 2 {
        return mine;
    }
    let other = match first {
        Language::Russian => Language::English,
        Language::English => Language::Russian,
    };
    let theirs = readings_in(other);
    // Counts only, never the text.
    tracing::debug!(
        ?first,
        mine_words,
        mine = mine.is_some(),
        theirs_words = theirs
            .as_ref()
            .map_or(0, |readings| command_words(other, &readings[0])),
        "Apple heard the command in both languages"
    );
    match (mine, theirs) {
        (Some(mine), Some(theirs)) => {
            // Vosk's language holds unless the other text clearly carries more of a command.
            if command_words(other, &theirs[0]) > mine_words + 1 {
                Some(theirs)
            } else {
                Some(mine)
            }
        }
        (mine, theirs) => mine.or(theirs),
    }
}

/// Apple's best reading whose numbers the Vosk reading also heard, else Apple's first one.
///
/// Apple sometimes glues «ether» to the number («zero point zero one ether» → «0.018») while
/// its next reading has it right («0.01 ether»); Vosk does not make that error. When Vosk heard
/// no number there is nothing to choose by, and the first reading stays.
fn confirmed_reading(readings: Vec<String>, vosk: &str) -> String {
    let heard: Vec<String> = numbers_in(vosk);
    let readings: Vec<String> = readings
        .into_iter()
        .map(|reading| ether_as_eight(&reading, &heard))
        .collect();
    let confirmed = (!heard.is_empty())
        .then(|| {
            readings.iter().position(|reading| {
                let numbers = numbers_in(reading);
                !numbers.is_empty() && numbers.iter().all(|number| heard.contains(number))
            })
        })
        .flatten()
        .unwrap_or(0);
    readings.into_iter().nth(confirmed).unwrap_or_default()
}

/// Apple writes «zero point one ether» as «0.18»: «eth» heard as «eight». A decimal ending
/// in 8 with no unit after it becomes «0.1 ether» when Vosk heard exactly «0.1» — two
/// independent readings then agree, and the card before Touch ID shows the amount.
fn ether_as_eight(reading: &str, heard: &[String]) -> String {
    let words: Vec<&str> = reading.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let unit_follows = words.get(index + 1).is_some_and(|next| {
            let next = next.to_lowercase();
            next.starts_with("ether")
                || next.starts_with("eth")
                || next.starts_with("эфир")
                || next.starts_with("dollar")
                || next.starts_with("usdc")
                || next.starts_with("cent")
                || next.starts_with("buck")
        });
        let stripped = word.strip_suffix('8').filter(|rest| {
            rest.contains('.') && !rest.ends_with('.') && heard.iter().any(|number| number == rest)
        });
        match stripped {
            Some(rest) if !unit_follows && !heard.iter().any(|number| number == word) => {
                out.push(rest.to_owned());
                out.push("ether".to_owned());
            }
            _ => out.push((*word).to_owned()),
        }
    }
    out.join(" ")
}

/// Apple's text with the ether Vosk heard, when Apple lost the word (ADR 0035).
///
/// Apple writes «изер» as «нае», «резер», «и сер» or drops it («отправь виталику 0.01»),
/// while Vosk's grammar holds «эфир». The word goes where Vosk heard it: after the same word
/// as in Vosk's reading, replacing a misheard word there (one that is neither a number nor a
/// command word) or inserted; without that word, in place of a misheard last word, else at
/// the end. Apple's text is unchanged when it names ether itself or Vosk did not hear it.
fn ether_from_vosk(apple: String, vosk: &str, names: &[String]) -> String {
    let is_ether =
        |word: &str| word == "eth" || word.starts_with("эфир") || word.starts_with("ether");
    let theirs = local_command(vosk);
    let theirs: Vec<&str> = theirs.as_str().split_whitespace().collect();
    let Some(at) = theirs.iter().position(|word| is_ether(word)) else {
        return apple;
    };
    let normalized = local_command(&apple);
    let mut mine: Vec<String> = normalized
        .as_str()
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect();
    if mine.iter().any(|word| is_ether(word)) {
        return apple;
    }
    let ether = theirs[at].to_owned();
    let vocabularies = [Language::Russian, Language::English]
        .map(|language| uropay_voice::vocabulary::Vocabulary::for_language(language, names));
    // A number or any word of a command (verbs, units, «на», contact names) is never
    // replaced; only a word no vocabulary knows counts as misheard.
    let misheard = |word: &str| {
        !word.bytes().any(|b| b.is_ascii_digit())
            && !vocabularies
                .iter()
                .any(|vocabulary| vocabulary.grammar().contains(&word))
    };
    let anchor = at
        .checked_sub(1)
        .and_then(|before| mine.iter().position(|word| word == theirs[before]));
    match anchor {
        Some(before) => match mine.get(before + 1) {
            Some(next) if misheard(next) && theirs.get(at + 1) != Some(&next.as_str()) => {
                mine[before + 1] = ether;
            }
            _ => mine.insert(before + 1, ether),
        },
        None => match mine.last_mut() {
            Some(last) if misheard(last) => *last = ether,
            _ => mine.push(ether),
        },
    }
    mine.join(" ")
}

/// The numbers in `text` after local normalization, as written («0.01», «10»).
fn numbers_in(text: &str) -> Vec<String> {
    local_command(text)
        .as_str()
        .split_whitespace()
        .filter(|word| {
            word.bytes().any(|b| b.is_ascii_digit())
                && word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        })
        .map(ToOwned::to_owned)
        .collect()
}

/// How many words of `text`, normalized as it goes to Gemini («100 $» → «100 dollars»), are
/// command words of `language` (verbs, tokens, units) or numbers.
fn command_words(language: Language, text: &str) -> usize {
    let vocabulary = uropay_voice::vocabulary::Vocabulary::for_language(language, &[]);
    local_command(text)
        .as_str()
        .split_whitespace()
        .filter(|word| {
            word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && word.bytes().any(|b| b.is_ascii_digit())
                || vocabulary.carries_command(word)
        })
        .count()
}

/// The readings of a recording.
///
/// # Errors
///
/// [`command_text`] errors.
fn reading_of(recording: &Recording, names: &[String]) -> Result<LocalText> {
    let vosk = command_text(recording)?;
    let wav = uropay_voice::wav_16k_mono(&recording.samples, recording.sample_rate);
    let early = recording
        .early_apple
        .lock()
        .ok()
        .and_then(|mut early| early.take());
    Ok(hybrid_reading(
        vosk,
        recording.amount_sure,
        recording.language,
        &wav,
        names,
        early,
    ))
}

/// Understands one command the way every voice path does: the local text and the recording
/// go to Gemini (ADR 0032), and the intent must agree with that same local text ([`cross_check`]) — the amount in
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
    ask_gemini(client, heard, &local, names).await.0
}

/// Asks Gemini about one command and checks the answer against the local readings.
///
/// With a recording, one question: the text heard on the Mac, Apple's and Vosk's readings and
/// the recording itself (ADR 0036, 0039). One request is faster and spends half the quota of
/// a separate transcription (ADR 0038, withdrawn). If it fails, the text alone. Returns the
/// checked intent and the model's JSON of the answer used.
pub(crate) async fn ask_gemini(
    client: &uropay_intent::Client,
    heard: &LocalText,
    local: &uropay_intent::Transcript,
    names: &[String],
) -> (Result<uropay_intent::Intent>, Option<String>) {
    // `said`: the best text of the command, which the answer is read against.
    let checked = |answer: Result<uropay_intent::Understood>, said: &uropay_intent::Transcript| {
        let understood = match answer {
            Ok(understood) => understood,
            Err(error) => return (Err(error), None),
        };
        // «свапни эфир на 5 долларов» answered as selling 5 ETH: the dollars said are what
        // is paid (ADR 0034).
        let intent = match understood.intent {
            Ok(intent) => {
                Ok(uropay_intent::swap_paid_in_dollars(&intent, said.as_str()).unwrap_or(intent))
            }
            // «swap 1 dollar» called incomplete: with only two tokens the unit after the one
            // number names the direction (ADR 0035). Checked like any answer.
            Err(Error::CommandIncomplete { missing }) => {
                uropay_intent::plain_swap(said.as_str()).ok_or(Error::CommandIncomplete { missing })
            }
            Err(error) => Err(error),
        };
        // With the recording the answer is Gemini's to make (ADR 0037): only a purchase
        // without the paid amount and a number tied to the other token are refused here.
        let intent = if heard.audio.is_some() {
            intent
                .and_then(|intent| require_paid_side(intent, said))
                .and_then(|intent| require_amount_unit(intent, said.as_str(), None))
        } else {
            cross_check(intent, Some(said))
        };
        (heard.check(intent), Some(understood.json))
    };
    let started = std::time::Instant::now();
    let Some(audio) = heard.audio.as_deref() else {
        let answer = checked(client.understand_text(local, names).await, local);
        tracing::info!(ms = started.elapsed().as_millis(), "Gemini answered (text)");
        return answer;
    };
    let second = heard.second.as_deref().map(local_command);
    let answer = client
        .understand_speech(local, second.as_ref(), Some(audio), names)
        .await;
    tracing::info!(
        ms = started.elapsed().as_millis(),
        "Gemini answered (recording)"
    );
    match answer {
        Ok(understood) => checked(Ok(understood), local),
        // The recording's question failed outright: the text alone, checked as always.
        Err(error) => {
            tracing::warn!(%error, "Gemini with the recording failed; asking with the text");
            let started = std::time::Instant::now();
            let answer = checked(
                client
                    .understand_speech(local, second.as_ref(), None, names)
                    .await,
                local,
            );
            tracing::info!(ms = started.elapsed().as_millis(), "Gemini answered (text)");
            answer
        }
    }
}

/// A command recognized on this Mac.
pub struct LocalText {
    /// The text sent to Gemini: Apple's reading, or Vosk's without it.
    pub text: String,
    /// Whether its numbers were heard confidently (ADR 0028); typed text is sure.
    pub amount_sure: bool,
    /// The independent second reading (Vosk) when the text is Apple's: the amount must be in
    /// it too (ADR 0030).
    pub second: Option<String>,
    /// The command's recording (16-bit PCM WAV), sent to Gemini with the text (ADR 0032);
    /// typed text has none. Kept in memory only.
    pub audio: Option<Vec<u8>>,
}

impl LocalText {
    /// Typed text: one reading, nothing to doubt.
    #[must_use]
    pub fn typed(text: String) -> Self {
        Self {
            text,
            amount_sure: true,
            second: None,
            audio: None,
        }
    }

    /// Refuses an amount this reading does not support ([`Error::AmountUnverified`]), or one
    /// tied to the other token in either reading ([`Error::AmountMismatch`], ADR 0034).
    fn check(&self, intent: Result<uropay_intent::Intent>) -> Result<uropay_intent::Intent> {
        // Gemini heard the recording itself: it decides the amount, the recipient and the
        // token (ADR 0037). A local reading that heard the number differently does not
        // refuse; only a dollar number taken as ether (or the other way round) does, and the
        // card with the amount, the limits and Touch ID still come before any signature.
        if self.audio.is_some() {
            return require_amount_unit(intent?, &self.text, self.second.as_deref());
        }
        let intent = require_second_reading(
            require_sure_amount(intent, self.amount_sure),
            self.second.as_deref(),
        )?;
        require_amount_unit(intent, &self.text, self.second.as_deref())
    }
}

/// Refuses an amount the readings tie to the other token: «свапни эфир на 1 доллар» taken
/// as 1 ETH, «convert 0.01 ether» taken as 0.01 USDC (ADR 0034).
fn require_amount_unit(
    intent: uropay_intent::Intent,
    text: &str,
    second: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let contradicts = std::iter::once(text).chain(second).any(|reading| {
        uropay_intent::amount_unit_contradicts(&intent, local_command(reading).as_str())
    });
    match intent.amount() {
        Some(amount) if contradicts => Err(Error::AmountMismatch {
            understood: amount.to_string(),
        }),
        _ => Ok(intent),
    }
}

/// With two independent readings, the amount must not contradict the second one: Apple
/// writes «zero point zero one ether» as «0.018», Vosk as «0.01», and such a command is
/// refused instead of trusted. When the second reading heard no number at all (the small
/// model often garbles live speech), Apple's amount stands: the card before Touch ID shows
/// it. A command without an amount passes.
fn require_second_reading(
    intent: Result<uropay_intent::Intent>,
    second: Option<&str>,
) -> Result<uropay_intent::Intent> {
    let intent = intent?;
    if let Some(second) = second {
        let second = local_command(second);
        // A zero («0.0» for «zero point zero two») is a number cut short, not an amount.
        let heard_numbers = second.as_str().split_whitespace().any(|word| {
            word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && word.bytes().any(|b| (b'1'..=b'9').contains(&b))
        });
        if intent.amount().is_some()
            && heard_numbers
            && !uropay_intent::amount_agrees_with_transcript(&intent, second.as_str())
        {
            return Err(Error::AmountUnverified);
        }
    }
    Ok(intent)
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
    let recording = record_command(args, false, &mut |_| {})?;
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
    let recording = record_command(args, true, on_event);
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
    let intent = match transcript {
        Some(transcript) => require_paid_side(intent, transcript)?,
        None => intent,
    };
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

/// «купи 0.01 эфира» names only what is received: a swap understood from it would sell an
/// amount nobody said to pay, so the command is incomplete.
fn require_paid_side(
    intent: uropay_intent::Intent,
    transcript: &uropay_intent::Transcript,
) -> Result<uropay_intent::Intent> {
    if matches!(intent, uropay_intent::Intent::Swap(_))
        && uropay_intent::buy_without_payment(transcript.as_str())
    {
        return Err(Error::CommandIncomplete { missing: "amount" });
    }
    Ok(intent)
}

/// The Gemini model to use: an explicit `--model` wins; the CLI default gives way to
/// `gemini_model` from the settings.
#[must_use]
pub fn model_for(config: &Config, requested: &str) -> String {
    let model = if requested == uropay_intent::DEFAULT_MODEL {
        config
            .gemini_model
            .clone()
            .unwrap_or_else(|| requested.to_owned())
    } else {
        requested.to_owned()
    };
    // The speech-to-text model writes text, never the JSON intent (ADR 0038, 0039): when it
    // is chosen, the command is understood by the default model.
    if model == uropay_intent::TRANSCRIBE_MODEL {
        uropay_intent::DEFAULT_MODEL.to_owned()
    } else {
        model
    }
}

/// Recognition for the settings window and the voice panel: one command, recognized on this
/// Mac, then one Gemini request with its text and recording. Never plans, signs or sends.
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
    let recording = record_command(&args, true, on_event);
    drop(duck);
    let recording = recording?;
    let names = intent::contact_names(None);
    let heard = reading_of(&recording, &names)?;
    let local = local_command(&heard.text);

    on_event(UNDERSTANDING);
    let key = crate::gemini_key::load()?;
    let client = uropay_intent::Client::new(key, &model_for(config, &args.model))?;
    let (intent, json) = ask_gemini(&client, &heard, &local, &names).await;
    Ok(Recognition {
        transcript: Ok(local),
        intent,
        json,
    })
}

/// Recognizes a 16-bit PCM WAV file on this Mac through the listener (`--transcribe`), for
/// `uropay intent --audio` and the recognition check. With Gemini, the file goes along with
/// the text (ADR 0032); `--local-only` sends nothing.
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
    // Apple's recognizer starts on the file now and runs while Vosk does (ADR 0033).
    let wav = std::fs::read(path).map_err(|_| Error::VoiceUnavailable {
        reason: "cannot read the WAV file (16-bit PCM expected)",
    })?;
    let names = intent::contact_names(contacts);
    let early = EarlyApple::start(wav.clone(), names.clone());
    let mut command = listener_command();
    for model in models {
        command.arg("--speech-model").arg(model);
    }
    for name in &names {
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
    Ok(hybrid_reading(
        &text,
        answer
            .get("amount_sure")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        language_of(&answer),
        &wav,
        &names,
        Some(early),
    ))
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
        local_only: false,
    };
    intent::run_intent(config, &intent_args, intent).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{levels_of, Levels};

    #[test]
    fn command_words_count_the_normalized_text() {
        use super::command_words;
        use uropay_voice::vocabulary::Language;
        assert!(command_words(Language::Russian, "Обменяй 100 $ на эфир") >= 3);
        assert!(command_words(Language::English, "2 dollar nephew") <= 2);
        assert!(command_words(Language::English, "Swap $1 for ether") >= 3);
    }

    #[test]
    fn ether_lost_by_apple_comes_from_vosk() {
        use super::ether_from_vosk;
        let names = vec!["Виталик".to_owned(), "Vitalik".to_owned()];
        let repair = |apple: &str, vosk: &str| ether_from_vosk(apple.to_owned(), vosk, &names);
        // In place of the misheard word, after the same word as in Vosk's reading.
        assert_eq!(
            repair("поменяй резер на 5 долларов", "поменяй эфир на 5 долларов"),
            "поменяй эфир на 5 долларов"
        );
        assert_eq!(repair("cell 0.01", "so 0.01 ether"), "cell 0.01 ether");
        // Without that word: in place of a misheard last word, else at the end.
        assert_eq!(
            repair("свап ни 1 доллар нае", "своб не 1 доллар на эфир"),
            "свап ни 1 доллар эфир"
        );
        assert_eq!(
            repair(
                "отправь виталику 0.0 1",
                "отправь виталику 0 точка 0.1 эфир"
            ),
            "отправь виталику 0.0 1 эфир"
        );
        // A name, «на» or a unit is never replaced; the token goes next to it.
        assert_eq!(
            repair("отправь 0.01 виталику", "отправь 0.01 эфира виталику"),
            "отправь 0.01 эфира виталику"
        );
        assert_eq!(
            repair("свапни 1 доллар на", "свапни 1 доллар на эфир"),
            "свапни 1 доллар на эфир"
        );
        // Apple named ether itself, or Vosk did not hear it: Apple's text as it was.
        assert_eq!(
            repair("продай 0.01 Изера", "продай 0.01 эфира"),
            "продай 0.01 Изера"
        );
        assert_eq!(
            repair("Send $10 to Vitalik", "send 10 dollars to vitalik"),
            "Send $10 to Vitalik"
        );
    }

    #[test]
    fn apple_reading_confirmed_by_vosk_wins() {
        use super::confirmed_reading;
        let readings = vec![
            "send 0.018 to vitalik".to_owned(),
            "send 0.01 ether to vitalik".to_owned(),
        ];
        assert_eq!(
            confirmed_reading(readings.clone(), "send 0.01 either to video leg"),
            "send 0.01 ether to vitalik"
        );
        // Vosk heard no number: Apple's first reading stays.
        assert_eq!(
            confirmed_reading(readings.clone(), "san siro point to either"),
            "send 0.018 to vitalik"
        );
        // «eth» heard as «eight»: Vosk's «0.1» confirms «0.1 ether».
        assert_eq!(
            confirmed_reading(
                vec!["exchange 0.18 for usdc".to_owned()],
                "exchange 0.1 either for s d c"
            ),
            "exchange 0.1 ether for usdc"
        );
        assert_eq!(
            confirmed_reading(
                vec!["convert 0.018 to dollars".to_owned()],
                "convert 0.01 either"
            ),
            "convert 0.01 ether to dollars"
        );
        // Vosk heard «0.18» too, or a unit follows: the number stays.
        assert_eq!(
            confirmed_reading(vec!["send 0.18 ether".to_owned()], "send 0.1 either"),
            "send 0.18 ether"
        );
        assert_eq!(
            confirmed_reading(vec!["send 0.18".to_owned()], "send 0.18"),
            "send 0.18"
        );
        // No reading is confirmed: the first stays, and the amount check refuses it later.
        assert_eq!(
            confirmed_reading(readings, "send 5 dollars"),
            "send 0.018 to vitalik"
        );
    }

    #[test]
    fn the_transcription_model_never_understands_the_command() {
        use super::model_for;
        let mut config = uropay_core::Config {
            gemini_model: Some(uropay_intent::TRANSCRIBE_MODEL.to_owned()),
            ..uropay_core::Config::default()
        };
        assert_eq!(
            model_for(&config, uropay_intent::DEFAULT_MODEL),
            uropay_intent::DEFAULT_MODEL
        );
        assert_eq!(
            model_for(&config, uropay_intent::TRANSCRIBE_MODEL),
            uropay_intent::DEFAULT_MODEL
        );
        config.gemini_model = Some("gemini-3.5-flash".to_owned());
        assert_eq!(
            model_for(&config, uropay_intent::DEFAULT_MODEL),
            "gemini-3.5-flash"
        );
    }

    #[test]
    fn with_the_recording_gemini_decides_the_amount() {
        use super::LocalText;
        use uropay_core::Error;
        use uropay_intent::Intent;

        let send = |amount: &str| {
            Intent::from_model_json(&format!(
                r#"{{"action":"transfer","recipient":"Vitalik","token":"USDC","amount":"{amount}"}}"#
            ))
        };
        let heard = |audio: bool| LocalText {
            text: "send vitalik 1 dollar".to_owned(),
            amount_sure: false,
            second: Some("sent video like 7 dollar".to_owned()),
            audio: audio.then(|| vec![0u8; 4]),
        };
        // The readings disagree on the number and Vosk was unsure: with the recording,
        // Gemini's answer stands; without it, refused as before.
        assert!(heard(true).check(send("1")).is_ok());
        assert!(matches!(
            heard(false).check(send("1")),
            Err(Error::AmountUnverified)
        ));
        // A dollar number taken as ether is still refused.
        let ether = Intent::from_model_json(
            r#"{"action":"transfer","recipient":"Vitalik","token":"ETH","amount":"1"}"#,
        );
        assert!(matches!(
            heard(true).check(ether),
            Err(Error::AmountMismatch { .. })
        ));
    }

    #[test]
    fn with_two_readings_the_amount_must_be_in_both() {
        use super::{local_command, require_second_reading};
        use uropay_core::Error;
        use uropay_intent::Intent;

        let transfer = |amount: &str, token: &str| {
            Intent::from_model_json(&format!(
                r#"{{"action":"transfer","recipient":"Vitalik","token":"{token}","amount":"{amount}"}}"#
            ))
            .expect("valid")
        };
        // Apple: «Send 0.018 to Vitalik»; Vosk: «… point zero one …» → refused.
        assert_eq!(
            local_command("Send 0.018 to Vitalik").as_str(),
            "send 0.018 to vitalik"
        );
        assert!(matches!(
            require_second_reading(
                Ok(transfer("0.018", "ETH")),
                Some("san siro point zero one either to video leg")
            ),
            Err(Error::AmountUnverified)
        ));
        // Apple: «Send $10 to Vitalik»; Vosk: «than ten dollars to video leg» → agreed.
        assert!(require_second_reading(
            Ok(transfer("10", "USDC")),
            Some("than ten dollars to video leg")
        )
        .is_ok());
        // Cents and «X dollars Y» on the Vosk side.
        assert!(require_second_reading(
            Ok(transfer("0.5", "USDC")),
            Some("sent video like fifty cents")
        )
        .is_ok());
        assert!(require_second_reading(
            Ok(transfer("2.5", "USDC")),
            Some("then two dollars fifty to vitale")
        )
        .is_ok());
        // Vosk heard no number at all → nothing contradicts Apple's amount.
        assert!(require_second_reading(Ok(transfer("10", "USDC")), Some("the movie")).is_ok());
        // Vosk heard another number → refused.
        assert!(matches!(
            require_second_reading(Ok(transfer("10", "USDC")), Some("than two dollars")),
            Err(Error::AmountUnverified)
        ));
        // Balance needs no amount; one reading checks nothing more.
        assert!(require_second_reading(Ok(Intent::Balance), Some("the movie")).is_ok());
        assert!(require_second_reading(Ok(transfer("10", "USDC")), None).is_ok());
    }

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
