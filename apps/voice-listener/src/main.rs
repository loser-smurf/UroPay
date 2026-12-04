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
//!   `devices`) and `i16` audio chunks. No text on stdout, ever;
//! - **stderr, logs**: `RUST_LOG`, default `info`. Audio and transcripts never reach a log.
//!
//! The command is bounded: 3 s to start speaking, 0.8 s of silence to stop, 15 s hard cap.
//! A cancelled command emits no audio at all.
//!
//! **Wake mode** (`--wake-model <dir>`, cargo feature `wake`, ADR 0017): the microphone stays
//! open and a local Vosk model listens for «Уро». On a match the listener emits one `wake`
//! event — no audio, no text — and ignores the microphone until `resume`. Nothing heard before
//! or instead of the wake word leaves this process.

#![allow(clippy::print_stdout)]

use std::io::BufRead;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use clap::Parser;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use serde_json::{json, Value};
use tracing::{error, info};

use uropay_core::{Error, Result};
use uropay_voice::frame::{write_frame, Frame};
use uropay_voice::ipc::{parse_control, Control};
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
    let host = cpal::default_host();

    if args.list_devices {
        let devices: Vec<String> = host
            .input_devices()
            .map_err(|_| Error::VoiceUnavailable {
                reason: "cannot enumerate input devices",
            })?
            .filter_map(|device| device.name().ok())
            .collect();
        emit(&json!({"event": "devices", "names": devices}));
        return Ok(0);
    }

    let device = match &args.device {
        Some(wanted) => find_device(&host, wanted)?,
        None => host
            .default_input_device()
            .ok_or(Error::VoiceDeviceNotFound)?,
    };
    info!(device = %device.name().unwrap_or_default(), "input device selected");

    let (frames_tx, frames_rx) = mpsc::channel::<Vec<i16>>();
    let source = Source::open(&device, frames_tx)?;
    let sample_rate = source.sample_rate;

    if let Some(model) = &args.wake_model {
        return run_wake(model, &source, &frames_rx, sample_rate);
    }
    let frame_len = (u64::from(sample_rate) * FRAME_MS / 1_000).max(1) as usize;
    emit(&json!({
        "event": "armed",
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
                return record_one(&mut source, &frames_rx, &control_rx, frame_len, sample_rate)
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
    emit(&json!({"event": "armed", "mode": "wake", "sample_rate": sample_rate}));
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
) -> Result<u8> {
    let mut recorder = Recorder::new(RecorderConfig::default(), FRAME_MS);
    let mut buffered: Vec<i16> = Vec::with_capacity(frame_len * 2);
    emit(&json!({"event": "recording"}));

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
                Step::SpeechStarted => emit(&json!({"event": "speech"})),
                Step::Silence => emit(&json!({"event": "silence"})),
                Step::MaxDuration => emit(&json!({"event": "truncated"})),
                Step::Cancelled => emit(&json!({"event": "cancelled"})),
                Step::NoSpeech => emit(&json!({"event": "timeout"})),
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
            emit(&json!({"event": "done", "reason": "no_speech", "decision": "none"}));
            Ok(3)
        }
        Step::Cancelled => {
            emit(&json!({"event": "done", "reason": "cancelled", "decision": "none"}));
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
            write_audio(data)?;
            emit(&json!({
                "event": "done",
                "reason": reason.as_str(),
                "decision": "send",
                "duration_ms": recorder.elapsed_ms(),
                "sample_rate": sample_rate,
                "wav_bytes": wav.len(),
            }));
            Ok(0)
        }
        _ => Ok(0),
    }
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
}

impl Source {
    fn open(device: &cpal::Device, sender: Sender<Vec<i16>>) -> Result<Self> {
        let supported = device
            .default_input_config()
            .map_err(|_| Error::VoiceUnavailable {
                reason: "the microphone has no usable input configuration",
            })?;
        let sample_rate = supported.sample_rate().0;
        let channels = usize::from(supported.channels());
        let config: StreamConfig = supported.clone().into();

        let stream = match supported.sample_format() {
            SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    let _ = sender.send(downmix_f32(data, channels));
                },
                stream_error,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    let _ = sender.send(downmix_i16(data, channels));
                },
                stream_error,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    let _ = sender.send(downmix_u16(data, channels));
                },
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
    emit(&json!({"event": "error", "kind": "system", "message": "the microphone stream stopped"}));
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
