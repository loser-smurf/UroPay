//! The text of a command heard on this Mac: Apple's on-device reading, checked and repaired
//! with Vosk's (ADR 0030, 0031, 0035), normalized as it goes to Gemini.

use super::*;

/// Apple's recognizer running on a command in a guessed language, started as soon as the
/// audio is complete, so it runs while Vosk does.
pub(crate) struct EarlyApple {
    language: Language,
    readings: std::thread::JoinHandle<Option<Vec<String>>>,
}

impl EarlyApple {
    /// Starts Apple's recognizer on `wav` in the language the command is most likely in.
    pub(super) fn start(wav: Vec<u8>, names: Vec<String>) -> Self {
        let language = guessed_language();
        Self {
            language,
            readings: std::thread::spawn(move || {
                crate::apple_speech::transcribe(&wav, language, &names)
            }),
        }
    }

    /// The readings in `language`, if this run was in it; waits for it to finish.
    pub(super) fn readings(self) -> (Language, Option<Vec<String>>) {
        (self.language, self.readings.join().ok().flatten())
    }
}

/// The command language before Vosk has said: the one from «Command language», or with
/// «Auto» the interface language.
pub(super) fn guessed_language() -> Language {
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

/// The local text as it is sent and checked: amounts as said («$10», «005», number words)
/// → plain digits, scrubbed, capped.
pub(crate) fn local_command(text: &str) -> uropay_intent::Transcript {
    uropay_intent::Transcript::from_untrusted(&uropay_intent::normalize_dictation(text))
}

/// `ru` / `en` from a listener event.
pub(super) fn language_of(value: &Value) -> Option<Language> {
    match value.get("language").and_then(Value::as_str) {
        Some("ru") => Some(Language::Russian),
        Some("en") => Some(Language::English),
        _ => None,
    }
}

/// The two readings of one command (ADR 0030): Apple's on-device recognizer gives the text,
/// Vosk's independent text checks the amount. Without Apple's text (no helper, no
/// permission, no on-device model) the Vosk text is used alone, with its own doubt.
pub(super) fn hybrid_reading(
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
pub(super) fn apple_text(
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
pub(super) fn confirmed_reading(readings: Vec<String>, vosk: &str) -> String {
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
pub(super) fn ether_as_eight(reading: &str, heard: &[String]) -> String {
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
pub(super) fn ether_from_vosk(apple: String, vosk: &str, names: &[String]) -> String {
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
pub(super) fn numbers_in(text: &str) -> Vec<String> {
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
pub(super) fn command_words(language: Language, text: &str) -> usize {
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
