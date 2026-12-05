//! Wake mode: a local Vosk model listens for «Уро» (ADR 0017).
//!
//! - Free recognition, not a closed grammar: a grammar `["уро", "[unk]"]` maps any speech onto
//!   «уро» with full confidence (measured), so the first recognized word decides instead
//!   ([`uropay_voice::wake::is_wake_phrase`]).
//! - Vosk's text stays in this function. On a match the caller gets one `wake` event and the
//!   microphone is ignored until `resume`; between calls the recognizer is reset, so the end of
//!   one phrase cannot wake the next one.
//! - Vosk's own logging is lowered to errors: its info lines are not ours to keep.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use tracing::info;
use uropay_core::{Error, Result};
use uropay_voice::ipc::{event, Control};
use uropay_voice::vocabulary::{canonical_number, is_number_word, Language, Vocabulary, UNKNOWN};
use uropay_voice::wake::{is_wake_phrase, Resampler, WAKE_SAMPLE_RATE};
use vosk::{DecodingState, LogLevel, Model, Recognizer};

/// Audio handed to Vosk per call: 100 ms at 16 kHz.
const CHUNK: usize = 1_600;

/// Loads the model folder (`am/`, `conf/`, `graph/`).
pub fn load(dir: &Path) -> Result<Model> {
    vosk::set_log_level(LogLevel::Error);
    let path = dir.to_str().ok_or(Error::VoiceUnavailable {
        reason: "the wake-word model path is not UTF-8",
    })?;
    Model::new(path).ok_or(Error::VoiceUnavailable {
        reason: "cannot load the wake-word model (run scripts/fetch_vosk.sh)",
    })
}

/// Longest text handed to the app, in characters.
const MAX_TEXT_CHARS: usize = 300;

/// A number or a name of the vocabulary reading below this confidence is not trusted
/// (ADR 0028). On synthesized speech correct words scored 1.0, while a name pulled onto a
/// contact scored 0.45–0.72 and a lost «ноль» left its neighbours at 0.65–0.71. A word
/// score, not money.
const SURE: f32 = 0.85;

/// One speech model and the language it was trained on (from its folder name).
pub struct SpeechModel {
    /// The Vosk model.
    pub model: Model,
    /// `None` for an unknown folder: such a model gets no grammar pass.
    pub language: Option<Language>,
}

/// Loads a speech model and reads its language from the folder name.
pub fn load_speech(dir: &Path) -> Result<SpeechModel> {
    let language = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(Language::of_model);
    Ok(SpeechModel {
        model: load(dir)?,
        language,
    })
}

/// One recognized word.
struct Word {
    text: String,
    confidence: f32,
}

/// What the listener hands to the app.
pub struct Heard {
    /// Recognized text, capped.
    pub text: String,
    /// `false` when two confident readings heard different numbers: the app then refuses an
    /// amount instead of trusting either.
    pub amount_sure: bool,
    /// Whether the text came from the grammar pass; logged, never sent.
    pub from_grammar: bool,
    /// The language of the model that heard it, when known.
    pub language: Option<Language>,
}

/// Recognizes `samples` once, freely or bound to `grammar`; [`UNKNOWN`] words are dropped.
fn words_of(
    model: &Model,
    grammar: Option<&[&str]>,
    samples: &[i16],
    sample_rate: u32,
) -> Option<Vec<Word>> {
    #[allow(clippy::cast_precision_loss)] // 16 000 is exact in f32
    let rate = WAKE_SAMPLE_RATE as f32;
    let mut recognizer = match grammar {
        Some(grammar) => Recognizer::new_with_grammar(model, rate, grammar)?,
        None => Recognizer::new(model, rate)?,
    };
    recognizer.set_words(true);
    let mut resampler = Resampler::new(sample_rate);
    let mut pcm: Vec<i16> = Vec::with_capacity(samples.len() / 2);
    resampler.push(samples, &mut pcm);
    for chunk in pcm.chunks(CHUNK) {
        if recognizer.accept_waveform(chunk).is_err() {
            return None;
        }
    }
    let result = recognizer.final_result().single()?;
    let words: Vec<Word> = result
        .result
        .iter()
        .filter(|word| word.word != UNKNOWN)
        .map(|word| Word {
            text: word.word.to_lowercase(),
            confidence: word.conf,
        })
        .collect();
    (!words.is_empty()).then_some(words)
}

fn text_of(words: &[Word]) -> String {
    let text = words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    text.chars().take(MAX_TEXT_CHARS).collect()
}

#[allow(clippy::cast_precision_loss)] // a word count, far below 2^24
fn mean(words: &[Word]) -> f32 {
    words.iter().map(|word| word.confidence).sum::<f32>() / words.len() as f32
}

/// The text of one recorded command, recognized on this Mac (ADR 0026, 0028). The audio
/// itself never leaves the Mac.
///
/// 1. Every model recognizes the command freely; the language is the one whose reading has
///    the most confident command words ([`command_score`]), then the higher mean confidence.
/// 2. The same model recognizes it again bound to the command vocabulary. For Russian (with
///    the user's contact names) that text replaces the free one only when every number and
///    name in it is confident **and** its number words are exactly those of the free text:
///    the vocabulary may fix a name or a verb, never an amount (it turned «свапни» into
///    «два мне» and «Пете» into «пяти»). For English the second reading only checks the
///    numbers.
/// 3. The amount is not trusted when a confident vocabulary reading heard other numbers than
///    the free text. A merely unsure number is not refused: on synthesized speech that
///    refused 7 of 39 correct Russian commands («сотую» scores 0.4–0.6); the card before
///    Touch ID shows the amount.
///
/// `None` when nothing was recognized.
pub fn transcribe_best(
    models: &[SpeechModel],
    names: &[String],
    samples: &[i16],
    sample_rate: u32,
) -> Option<Heard> {
    let (speech, words) = models
        .iter()
        .filter_map(|speech| {
            words_of(&speech.model, None, samples, sample_rate).map(|words| (speech, words))
        })
        .max_by(|a, b| {
            let (a_score, b_score) = (command_score(a.0, &a.1), command_score(b.0, &b.1));
            a_score
                .total_cmp(&b_score)
                .then(mean(&a.1).total_cmp(&mean(&b.1)))
        })?;

    let mut readings_disagree = false;
    if let Some(language) = speech.language {
        let vocabulary = Vocabulary::for_language(language, names);
        if let Some(bound) = words_of(
            &speech.model,
            Some(&vocabulary.grammar()),
            samples,
            sample_rate,
        ) {
            let confident = bound
                .iter()
                .all(|word| !vocabulary.is_critical(&word.text) || word.confidence >= SURE);
            let same_numbers = numbers(language, &bound) == numbers(language, &words);
            if confident && same_numbers && vocabulary.may_replace_text() {
                return Some(Heard {
                    text: text_of(&bound),
                    amount_sure: true,
                    from_grammar: true,
                    language: Some(language),
                });
            }
            // Two confident readings of one audio with different numbers: neither amount
            // can be trusted («zero point zero one» against «point zero one»).
            readings_disagree = confident && !same_numbers;
        }
    }

    Some(Heard {
        text: text_of(&words),
        amount_sure: !readings_disagree,
        from_grammar: false,
        language: speech.language,
    })
}

/// How much of a free reading is a wallet command in the model's own language: the summed
/// confidence of its verbs, tokens, numbers and balance words (names and function words
/// excluded). Picks the language: the
/// Russian model confidently spells English speech in Cyrillic («сэнд виталик файв
/// дональдс», mean 0.95 against 0.82), but those are not Russian command words.
fn command_score(speech: &SpeechModel, words: &[Word]) -> f32 {
    let Some(language) = speech.language else {
        return 0.0;
    };
    let vocabulary = Vocabulary::for_language(language, &[]);
    words
        .iter()
        .filter(|word| vocabulary.carries_command(&word.text))
        .map(|word| word.confidence)
        .sum()
}

/// The number words of a text, in order.
fn numbers(language: Language, words: &[Word]) -> Vec<&str> {
    words
        .iter()
        .map(|word| word.text.as_str())
        .filter(|word| is_number_word(language, word))
        .map(canonical_number)
        .collect()
}

/// Listens until `quit` or the end of stdin. Returns the process exit code.
pub fn listen(
    model: &Model,
    frames: &Receiver<Vec<i16>>,
    control: &Receiver<Control>,
    sample_rate: u32,
    emit: &mut dyn FnMut(&str),
) -> Result<u8> {
    #[allow(clippy::cast_precision_loss)] // 16 000 is exact in f32; Vosk's API wants a float
    let rate = WAKE_SAMPLE_RATE as f32;
    let mut recognizer = Recognizer::new(model, rate).ok_or(Error::VoiceUnavailable {
        reason: "cannot start the wake-word recognizer",
    })?;
    let mut resampler = Resampler::new(sample_rate);
    let mut pcm: Vec<i16> = Vec::with_capacity(CHUNK * 2);
    let mut waiting_for_resume = false;
    info!("listening for the wake word");

    loop {
        loop {
            match control.try_recv() {
                Ok(Control::Quit) | Err(TryRecvError::Disconnected) => return Ok(0),
                Ok(Control::Resume) => {
                    if waiting_for_resume {
                        recognizer.reset();
                        resampler = Resampler::new(sample_rate);
                        pcm.clear();
                        waiting_for_resume = false;
                        info!("listening for the wake word again");
                    }
                }
                Ok(Control::Ping) => emit("pong"),
                Ok(Control::Start | Control::Cancel) => {}
                Ok(Control::Unknown) => emit(event::ERROR),
                Err(TryRecvError::Empty) => break,
            }
        }

        let samples = match frames.recv_timeout(Duration::from_millis(100)) {
            Ok(samples) => samples,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::VoiceUnavailable {
                    reason: "the input stream stopped",
                })
            }
        };
        if waiting_for_resume {
            continue; // the call is being handled elsewhere; this audio is dropped
        }

        resampler.push(&samples, &mut pcm);
        if pcm.len() < CHUNK {
            continue;
        }
        let heard = match recognizer.accept_waveform(&pcm) {
            Ok(DecodingState::Finalized) => recognizer
                .result()
                .single()
                .is_some_and(|result| is_wake_phrase(result.text)),
            Ok(DecodingState::Running) => is_wake_phrase(recognizer.partial_result().partial),
            Ok(DecodingState::Failed) | Err(_) => false,
        };
        pcm.clear();

        if heard {
            info!("wake word heard");
            recognizer.reset();
            waiting_for_resume = true;
            emit(event::WAKE);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    /// Live: `UROPAY_WAVS="<16-bit mono WAV>:…" UROPAY_VOSK_MODELS="<dir>:<dir>"
    /// UROPAY_NAMES="Vitalik" cargo test -p voice-listener --features wake -- --ignored
    /// text_of`. Prints what the app would receive for each file.
    #[test]
    #[ignore = "needs the Vosk models and WAV files"]
    fn text_of_recorded_commands() {
        let models: Vec<super::SpeechModel> = std::env::var("UROPAY_VOSK_MODELS")
            .unwrap()
            .split(':')
            .map(|dir| super::load_speech(std::path::Path::new(dir)).unwrap())
            .collect();
        let names: Vec<String> = std::env::var("UROPAY_NAMES")
            .unwrap_or_default()
            .split(',')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        for path in std::env::var("UROPAY_WAVS").unwrap().split(':') {
            let wav = std::fs::read(path).unwrap();
            let (samples, rate) = uropay_voice::read_wav_i16(&wav).unwrap();
            match super::transcribe_best(&models, &names, &samples, rate) {
                Some(heard) => println!(
                    "{path}: {:?} amount_sure={} grammar={}",
                    heard.text, heard.amount_sure, heard.from_grammar
                ),
                None => println!("{path}: nothing"),
            }
        }
    }
}
