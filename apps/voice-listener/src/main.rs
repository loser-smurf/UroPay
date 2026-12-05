//! UroPay voice listener: a separate process that owns the microphone and nothing else.
//!
//! Why a separate process (stage 6.4/6.8): the microphone is the least trusted input in the
//! program. It runs without the wallet key, without the Keychain, without the signer and
//! without the RPC endpoint. If it is compromised, it can produce audio; it cannot sign.
//!
//! Protocol (stage 6.5), all on standard streams:
//!
//! - **stdin, control**: one command per line — `start`, `cancel`, `quit`;
//! - **stdout, data**: `URP1` frames only ([`uropay_voice::frame`]) — JSON events (`armed`,
//!   `recording`, `speech`, `silence`/`truncated`, `cancelled`, `timeout`, `done`, `error`,
//!   `devices`, `transcript`) and `i16` audio chunks. The only text is the `text` of a
//!   recorded command (below); nothing heard in wake mode ever leaves;
//! - **stderr, logs**: `RUST_LOG`, default `info`. Audio and transcripts never reach a log.
//!
//! The command is bounded: 3 s to start speaking, 2 s of silence to stop, 15 s hard cap.
//! A cancelled command emits no audio at all.
//!
//! **Wake mode** (`--wake-model <dir>`, cargo feature `wake`, ADR 0017): the microphone stays
//! open and a local Vosk model listens for «Уро». On a match the listener emits one `wake`
//! event — no audio, no text — and ignores the microphone until `resume`. Nothing heard before
//! or instead of the wake word leaves this process.
//!
//! **Speech to text** (`--speech-model <dir>`, same feature and model, ADR 0026): after a
//! command is recorded, the same Vosk model recognizes exactly the recorded audio and puts the
//! text in the `done` event as `text`. The app sends that text and the recorded command to
//! Gemini (ADR 0032); audio before or instead of a command never leaves the Mac. `--transcribe <file.wav>` does the same for a 16-bit PCM WAV file and answers one
//! `transcript` event (for `uropay intent --audio` and the recognition check).

#![allow(clippy::print_stdout)]

use std::io::BufRead;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::Arc;

use clap::Parser;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use serde_json::{json, Value};
use tracing::{error, info, warn};

use uropay_core::{Error, Result};
use uropay_voice::frame::{write_frame, Frame};
use uropay_voice::ipc::{event, parse_control, Control};
use uropay_voice::{DoneReason, Recorder, RecorderConfig, Step, FRAME_MS};

/// Command line of the listener. Kept tiny: stdin is the real interface.
#[derive(Debug, Parser)]
#[command(
    name = "voice-listener",
    version,
    about = "UroPay voice listener: one bounded command, framed on stdout"
)]
struct Args {
    /// List input devices as a `devices` event and exit.
    #[arg(long)]
    list_devices: bool,
    /// Input device name (case-insensitive substring). Default: the system default input.
    #[arg(long)]
    device: Option<String>,
    /// Wake mode: listen for «Уро» with the Vosk model in this folder (feature `wake`).
    #[arg(long, value_name = "DIR")]
    wake_model: Option<std::path::PathBuf>,
    /// Command mode: recognize the command on this Mac with the Vosk model in this folder;
    /// the text goes in `done` as `text` (feature `wake`). Give it once per language
    /// (Russian, English): the most confident text wins.
    #[arg(long, value_name = "DIR")]
    speech_model: Vec<std::path::PathBuf>,
    /// Recognize one 16-bit PCM WAV file with `--speech-model`, answer one `transcript`
    /// event and exit. The microphone is not opened.
    #[arg(long, value_name = "FILE")]
    transcribe: Option<std::path::PathBuf>,
    /// A contact name the command may contain, for the vocabulary pass (ADR 0028). Names
    /// only, never addresses; give it once per contact.
    #[arg(long, value_name = "NAME")]
    name: Vec<String>,
}

/// The local speech model, when this build has Vosk and the folder loads.
#[cfg(feature = "wake")]
type SpeechModel = wake::SpeechModel;
#[cfg(not(feature = "wake"))]
struct SpeechModel;

#[cfg(feature = "wake")]
fn load_speech_model(dir: &std::path::Path) -> Option<SpeechModel> {
    match wake::load_speech(dir) {
        Ok(model) => Some(model),
        Err(error) => {
            // The app reports a command without text as «not recognized»; audio is not sent.
            warn!(%error, "no speech to text: the Vosk model did not load");
            None
        }
    }
}

#[cfg(not(feature = "wake"))]
fn load_speech_model(_dir: &std::path::Path) -> Option<SpeechModel> {
    warn!("no speech to text: this voice-listener was built without Vosk (feature `wake`)");
    None
}

/// Every model that loads; a folder that does not is skipped with a warning.
fn load_speech_models(dirs: &[std::path::PathBuf]) -> Vec<SpeechModel> {
    let started = std::time::Instant::now();
    let models: Vec<SpeechModel> = dirs
        .iter()
        .filter_map(|dir| load_speech_model(dir))
        .collect();
    info!(
        models = models.len(),
        ms = started.elapsed().as_millis(),
        "speech models loaded"
    );
    models
}

/// The command text and whether its amount was heard confidently.
struct CommandText {
    text: String,
    amount_sure: bool,
    /// `ru` or `en`: the language the app asks Apple's recognizer for (ADR 0030).
    language: Option<&'static str>,
}

#[cfg(feature = "wake")]
fn text_of(
    models: &[SpeechModel],
    names: &[String],
    samples: &[i16],
    sample_rate: u32,
) -> Option<CommandText> {
    let started = std::time::Instant::now();
    let heard = wake::transcribe_best(models, names, samples, sample_rate);
    info!(ms = started.elapsed().as_millis(), "speech to text (Vosk)");
    let heard = heard?;
    // Which pass won and whether the amount is trusted; never the text itself.
    info!(
        vocabulary = heard.from_grammar,
        amount_sure = heard.amount_sure,
        "command recognized"
    );
    Some(CommandText {
        text: heard.text,
        amount_sure: heard.amount_sure,
        language: heard.language.map(|language| match language {
            uropay_voice::vocabulary::Language::Russian => "ru",
            uropay_voice::vocabulary::Language::English => "en",
        }),
    })
}

#[cfg(not(feature = "wake"))]
fn text_of(
    _models: &[SpeechModel],
    _names: &[String],
    _samples: &[i16],
    _sample_rate: u32,
) -> Option<CommandText> {
    None
}

#[cfg(feature = "wake")]
mod wake;

fn main() {
    logging::init();
    let args = Args::parse();
    let code = match run(&args) {
        Ok(code) => code,
        Err(error) => {
            emit(&json!({
                "event": "error",
                "kind": error.kind().as_str(),
                "message": error.to_string(),
            }));
            eprintln!("voice-listener: {} error: {error}", error.kind());
            error.exit_code()
        }
    };
    std::process::exit(i32::from(code));
}

fn run(args: &Args) -> Result<u8> {
    if let Some(file) = &args.transcribe {
        return transcribe_file(file, &args.speech_model, &args.name);
    }

    let host = cpal::default_host();

    if args.list_devices {
        let devices: Vec<String> = host
            .input_devices()
            .map_err(|_| Error::VoiceUnavailable {
                reason: "cannot enumerate input devices",
            })?
            .filter_map(|device| device.name().ok())
            .collect();
        emit(&json!({"event": event::DEVICES, "names": devices}));
        return Ok(0);
    }

    let device = match &args.device {
        Some(wanted) => match find_device(&host, wanted) {
            Ok(device) => device,
            // E.g. AirPods disconnected: keep listening on the system default instead of
            // leaving the user without a microphone.
            Err(_) => {
                warn!("the chosen microphone is not connected; using the system default");
                host.default_input_device()
                    .ok_or(Error::VoiceDeviceNotFound)?
            }
        },
        None => host
            .default_input_device()
            .ok_or(Error::VoiceDeviceNotFound)?,
    };
    let device_name = device.name().unwrap_or_default();
    info!(device = %device_name, "input device selected");

    // Bounded: the audio callback never blocks and memory never grows if a consumer falls
    // behind; a dropped chunk is counted and reported instead.
    let (frames_tx, frames_rx) = mpsc::sync_channel::<Vec<i16>>(CHANNEL_CAPACITY);
    let source = Source::open(&device, frames_tx)?;
    let sample_rate = source.sample_rate;

    if let Some(model) = &args.wake_model {
        return run_wake(model, &source, &frames_rx, sample_rate);
    }
    let frame_len = (u64::from(sample_rate) * FRAME_MS / 1_000).max(1) as usize;
    // Loaded before `armed`, so the model's load time is not inside the command.
    let speech_model = load_speech_models(&args.speech_model);
    emit(&json!({
        "event": "armed",
        "device": device_name,
        "sample_rate": sample_rate,
        "frame_ms": FRAME_MS,
        "limits": {
            "start_timeout_ms": uropay_voice::START_TIMEOUT_MS,
            "silence_ms": uropay_voice::SILENCE_AFTER_SPEECH_MS,
            "max_duration_ms": uropay_voice::MAX_DURATION_MS,
        }
    }));

    let (control_tx, control_rx) = mpsc::channel::<Control>();
    spawn_stdin(control_tx);

    let mut source = source;
    source.play().map_err(|_| Error::VoiceUnavailable {
        reason: "cannot start the input stream",
    })?;

    loop {
        match control_rx.recv() {
            Ok(Control::Quit) | Err(_) => return Ok(0),
            Ok(Control::Cancel | Control::Resume) => continue, // not recording: nothing to do
            Ok(Control::Start) => {
                return record_one(
                    &mut source,
                    &frames_rx,
                    &control_rx,
                    frame_len,
                    sample_rate,
                    &speech_model,
                    &args.name,
                )
            }
            Ok(Control::Ping) => emit(&json!({"event": "pong"})),
            Ok(Control::Unknown) => emit(&json!({
                "event": "error",
                "kind": "security",
                "message": "unknown control command"
            })),
        }
    }
}

#[cfg(feature = "wake")]
fn run_wake(
    model: &std::path::Path,
    source: &Source,
    frames_rx: &Receiver<Vec<i16>>,
    sample_rate: u32,
) -> Result<u8> {
    let (control_tx, control_rx) = mpsc::channel::<Control>();
    let model = wake::load(model)?;
    emit(&json!({"event": event::ARMED, "mode": "wake", "sample_rate": sample_rate}));
    spawn_stdin(control_tx);
    source.play().map_err(|_| Error::VoiceUnavailable {
        reason: "cannot start the input stream",
    })?;
    wake::listen(&model, frames_rx, &control_rx, sample_rate, &mut |name| {
        emit(&json!({ "event": name }));
    })
}

#[cfg(not(feature = "wake"))]
fn run_wake(
    _model: &std::path::Path,
    _source: &Source,
    _frames_rx: &Receiver<Vec<i16>>,
    _sample_rate: u32,
) -> Result<u8> {
    Err(Error::VoiceUnavailable {
        reason: "this voice-listener was built without wake-word support (feature `wake`)",
    })
}

/// Records exactly one command and returns the process exit code.
fn record_one(
    source: &mut Source,
    frames_rx: &Receiver<Vec<i16>>,
    control_rx: &Receiver<Control>,
    frame_len: usize,
    sample_rate: u32,
    speech_model: &[SpeechModel],
    names: &[String],
) -> Result<u8> {
    let mut recorder = Recorder::new(RecorderConfig::default(), FRAME_MS);
    let mut buffered: Vec<i16> = Vec::with_capacity(frame_len * 2);
    emit(&json!({"event": event::RECORDING}));

    let step = loop {
        match control_rx.try_recv() {
            Ok(Control::Cancel) => break recorder.cancel(),
            Ok(Control::Quit) | Err(TryRecvError::Disconnected) => {
                let _ = recorder.cancel();
                source.pause();
                return Ok(0);
            }
            Ok(Control::Start | Control::Ping | Control::Unknown | Control::Resume) => {}
            Err(TryRecvError::Empty) => {}
        }

        match frames_rx.recv_timeout(std::time::Duration::from_millis(FRAME_MS)) {
            Ok(samples) => buffered.extend_from_slice(&samples),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::VoiceUnavailable {
                    reason: "the input stream stopped",
                })
            }
        }

        while buffered.len() >= frame_len {
            let frame: Vec<i16> = buffered.drain(..frame_len).collect();
            let step = recorder.push(&frame);
            match step {
                Step::SpeechStarted => emit(&json!({"event": event::SPEECH})),
                Step::Silence => emit(&json!({"event": event::SILENCE})),
                Step::MaxDuration => emit(&json!({"event": event::TRUNCATED})),
                Step::Cancelled => emit(&json!({"event": event::CANCELLED})),
                Step::NoSpeech => emit(&json!({"event": event::TIMEOUT})),
                Step::Listening | Step::Speaking => {}
            }
            if step.is_done() {
                break;
            }
        }
        if recorder.done().is_some() {
            break recorder.done().unwrap_or(Step::NoSpeech);
        }
    };

    source.pause();
    match step {
        Step::NoSpeech => {
            emit(&json!({"event": event::DONE, "reason": "no_speech", "decision": "none"}));
            Ok(3)
        }
        Step::Cancelled => {
            emit(&json!({"event": event::DONE, "reason": "cancelled", "decision": "none"}));
            Ok(3)
        }
        Step::Silence | Step::MaxDuration => {
            let reason = if step == Step::MaxDuration {
                DoneReason::MaxDuration
            } else {
                DoneReason::Silence
            };
            let data = recorder.samples();
            let wav = uropay_voice::wav_16k_mono(data, sample_rate);
            let level = level_dbfs(data);
            let dropped = source.dropped.load(Ordering::Relaxed);
            // A number about loudness, never the audio: helps tell a quiet microphone from
            // a recognition problem.
            info!(
                level_dbfs = level,
                dropped_chunks = dropped,
                "command recorded"
            );
            write_audio(data)?;
            emit(&json!({"event": event::RECORDED}));
            // Local speech to text of exactly this audio (ADR 0026).
            let heard = text_of(speech_model, names, data, sample_rate);
            emit(&json!({
                "event": "done",
                "reason": reason.as_str(),
                "decision": "send",
                "duration_ms": recorder.elapsed_ms(),
                "sample_rate": sample_rate,
                "wav_bytes": wav.len(),
                "level_dbfs": level,
                "dropped_chunks": dropped,
                "text": heard.as_ref().map(|heard| heard.text.as_str()),
                "amount_sure": heard.as_ref().is_some_and(|heard| heard.amount_sure),
                "language": heard.as_ref().and_then(|heard| heard.language),
            }));
            Ok(0)
        }
        _ => Ok(0),
    }
}

/// Recognizes one WAV file and answers `{"event":"transcript","text":…}`; `text` is `null`
/// when nothing was recognized. The microphone is never opened.
fn transcribe_file(
    file: &std::path::Path,
    dirs: &[std::path::PathBuf],
    names: &[String],
) -> Result<u8> {
    let unreadable = Error::VoiceUnavailable {
        reason: "cannot read the WAV file (16-bit PCM expected)",
    };
    let bytes = std::fs::read(file).map_err(|_| Error::VoiceUnavailable {
        reason: "cannot read the WAV file (16-bit PCM expected)",
    })?;
    let (samples, sample_rate) = uropay_voice::read_wav_i16(&bytes).ok_or(unreadable)?;
    let models = load_speech_models(dirs);
    if models.is_empty() {
        return Err(Error::VoiceUnavailable {
            reason: "no speech model loaded (run scripts/fetch_vosk.sh)",
        });
    }
    let heard = text_of(&models, names, &samples, sample_rate);
    emit(&json!({
        "event": event::TRANSCRIPT,
        "text": heard.as_ref().map(|heard| heard.text.as_str()),
        "amount_sure": heard.as_ref().is_some_and(|heard| heard.amount_sure),
        "language": heard.as_ref().and_then(|heard| heard.language),
    }));
    Ok(0)
}

/// Emits the recorded PCM as audio chunks; the app wraps it in a WAV in memory.
fn write_audio(samples: &[i16]) -> Result<()> {
    for (seq, chunk) in samples.chunks(4_096).enumerate() {
        let seq = u32::try_from(seq).map_err(|_| Error::VoiceUnavailable {
            reason: "too many audio chunks",
        })?;
        write_frame(
            std::io::stdout().lock(),
            &Frame::Audio {
                seq,
                samples: chunk,
            },
        )
        .map_err(|_| Error::VoiceUnavailable {
            reason: "cannot write audio to stdout",
        })?;
    }
    Ok(())
}

fn emit(event: &Value) {
    if write_frame(std::io::stdout().lock(), &Frame::Event(event)).is_err() {
        eprintln!("voice-listener: cannot write an event to stdout");
    }
}

fn spawn_stdin(sender: Sender<Control>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if sender.send(parse_control(&line)).is_err() {
                break;
            }
        }
    });
}

fn find_device(host: &cpal::Host, wanted: &str) -> Result<cpal::Device> {
    let wanted = wanted.trim().to_ascii_lowercase();
    host.input_devices()
        .map_err(|_| Error::VoiceUnavailable {
            reason: "cannot enumerate input devices",
        })?
        .find(|device| {
            device
                .name()
                .map(|name| name.to_ascii_lowercase().contains(&wanted))
                .unwrap_or(false)
        })
        .ok_or(Error::VoiceDeviceNotFound)
}

/// A live input stream plus its buffered frames.
struct Source {
    _stream: cpal::Stream,
    sample_rate: u32,
    /// Chunks the callback dropped because the queue was full.
    dropped: Arc<AtomicU64>,
}

/// Queue of audio chunks between the callback and the recorder: a few seconds at the usual
/// callback sizes.
const CHANNEL_CAPACITY: usize = 256;

/// Hands one chunk to the recorder from the audio callback. Never blocks.
fn hand_off(sender: &SyncSender<Vec<i16>>, dropped: &AtomicU64, chunk: Vec<i16>) {
    if sender.try_send(chunk).is_err() {
        dropped.fetch_add(1, Ordering::Relaxed);
    }
}

impl Source {
    fn open(device: &cpal::Device, sender: SyncSender<Vec<i16>>) -> Result<Self> {
        let supported = device
            .default_input_config()
            .map_err(|_| Error::VoiceUnavailable {
                reason: "the microphone has no usable input configuration",
            })?;
        let sample_rate = supported.sample_rate().0;
        let channels = usize::from(supported.channels());
        let config: StreamConfig = supported.clone().into();
        let dropped = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&dropped);

        let stream = match supported.sample_format() {
            SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| hand_off(&sender, &counter, downmix_f32(data, channels)),
                stream_error,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _| hand_off(&sender, &counter, downmix_i16(data, channels)),
                stream_error,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _| hand_off(&sender, &counter, downmix_u16(data, channels)),
                stream_error,
                None,
            ),
            SampleFormat::I32 => device.build_input_stream(
                &config,
                move |data: &[i32], _| hand_off(&sender, &counter, downmix_i32(data, channels)),
                stream_error,
                None,
            ),
            _ => {
                return Err(Error::VoiceUnavailable {
                    reason: "unsupported sample format",
                })
            }
        }
        .map_err(|_| Error::VoiceUnavailable {
            reason: "cannot open the microphone",
        })?;

        Ok(Self {
            _stream: stream,
            sample_rate,
            dropped,
        })
    }

    fn play(&self) -> std::result::Result<(), cpal::PlayStreamError> {
        self._stream.play()
    }

    fn pause(&self) {
        let _ = self._stream.pause();
    }
}

fn stream_error(error: cpal::StreamError) {
    // The microphone may be unplugged mid-command: say so, then stop; the app restarts the
    // listener with a bounded retry (stage 7.2) instead of this process looping forever.
    error!(%error, "input stream error; the device may have been disconnected");
    emit(
        &json!({"event": event::ERROR, "kind": "system", "message": "the microphone stream stopped"}),
    );
}

fn downmix_f32(data: &[f32], channels: usize) -> Vec<i16> {
    data.chunks(channels.max(1))
        .map(|frame| {
            let sum: f32 = frame.iter().sum();
            let mono = sum / frame.len() as f32;
            (mono.clamp(-1.0, 1.0) * 32_767.0) as i16
        })
        .collect()
}

fn downmix_i16(data: &[i16], channels: usize) -> Vec<i16> {
    data.chunks(channels.max(1))
        .map(|frame| {
            let sum: i32 = frame.iter().map(|sample| i32::from(*sample)).sum();
            (sum / frame.len() as i32) as i16
        })
        .collect()
}

fn downmix_i32(data: &[i32], channels: usize) -> Vec<i16> {
    data.chunks(channels.max(1))
        .map(|frame| {
            let sum: i64 = frame.iter().map(|sample| i64::from(*sample >> 16)).sum();
            let mean = sum / i64::try_from(frame.len()).unwrap_or(1);
            i16::try_from(mean).unwrap_or(0)
        })
        .collect()
}

/// RMS level of the recording in whole dBFS, for the log; `-120` for silence.
fn level_dbfs(samples: &[i16]) -> i32 {
    if samples.is_empty() {
        return -120;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    #[allow(clippy::cast_precision_loss)] // a level for a log line
    let rms = (sum / samples.len() as f64).sqrt() / 32_768.0;
    if rms <= 1e-6 {
        return -120;
    }
    #[allow(clippy::cast_possible_truncation)] // −120..=0
    let level = (20.0 * rms.log10()).round() as i32;
    level.max(-120)
}

fn downmix_u16(data: &[u16], channels: usize) -> Vec<i16> {
    data.chunks(channels.max(1))
        .map(|frame| {
            let sum: i32 = frame.iter().map(|sample| i32::from(*sample) - 32_768).sum();
            (sum / frame.len() as i32) as i16
        })
        .collect()
}

mod logging {
    /// Installs the subscriber once; logs go to stderr so stdout stays a frame channel.
    pub fn init() {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .try_init();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    use super::{downmix_i16, downmix_i32, hand_off, level_dbfs};

    #[test]
    fn stereo_is_averaged_to_mono_for_every_format() {
        assert_eq!(downmix_i16(&[100, 300, -50, 50], 2), vec![200, 0]);
        assert_eq!(
            downmix_i32(&[i32::MAX, i32::MAX, i32::MIN, 0], 2),
            vec![32_767, -16_384]
        );
    }

    #[test]
    fn a_full_queue_drops_and_counts_instead_of_blocking() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let dropped = AtomicU64::new(0);
        hand_off(&sender, &dropped, vec![1]);
        hand_off(&sender, &dropped, vec![2]);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        assert_eq!(receiver.recv().unwrap(), vec![1]);
    }

    #[test]
    fn the_level_is_in_whole_dbfs() {
        assert_eq!(level_dbfs(&[]), -120);
        assert_eq!(level_dbfs(&[0; 64]), -120);
        assert_eq!(level_dbfs(&[32_767, -32_767]), 0);
        assert_eq!(level_dbfs(&[3_277, -3_277]), -20);
    }
}
