//! Apple's on-device speech recognizer through the `uropay-speech` helper (ADR 0030).
//!
//! The helper is a small Swift program inside `UroPay.app`, so Rust needs no `unsafe` for
//! the Speech framework. It gets the command as a WAV on stdin (never a file) and recognizes
//! it on this Mac only: it refuses instead of falling back to Apple's servers.
//!
//! Every failure — no helper (a `cargo run` build), no permission, no on-device model for
//! the language, a timeout — returns `None`, and the caller keeps the Vosk text. The text is
//! never logged; only the failure kind is.

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use uropay_voice::vocabulary::{russian_name_forms, Language};

/// Longest wait for one answer. The first command may show the permission dialog, which the
/// helper waits up to 60 s for; later commands take well under a second.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(75);

/// Largest answer read from the helper.
const MAX_ANSWER_BYTES: u64 = 16 * 1024;

/// Words the recognizer is nudged towards, besides the contact names.
const RU_HINTS: &[&str] = &[
    "свапни",
    "эфир",
    "эфира",
    "изер",
    "исер",
    "USDC",
    "баланс",
    "Уро",
];
const EN_HINTS: &[&str] = &["swap", "ether", "ETH", "Ethereum", "USDC", "balance"];

fn helper() -> Option<Command> {
    let current = std::env::current_exe().ok()?;
    let beside = current.with_file_name("uropay-speech");
    beside.is_file().then(|| Command::new(beside))
}

/// The hints for `language`: command words and the contact names as they are spoken.
fn context(language: Language, names: &[String]) -> Vec<String> {
    let (hints, names) = match language {
        Language::Russian => (RU_HINTS, russian_name_forms(names)),
        Language::English => (EN_HINTS, names.to_vec()),
    };
    hints
        .iter()
        .map(|hint| (*hint).to_owned())
        .chain(names)
        .collect()
}

/// Contact names Apple wrote slightly off, as the contact's spoken name: one letter off
/// («vitali», «vitalic»), two for names of seven letters or more («vitelic», «vital»), or
/// split in two words («vita like»). Names of four letters or fewer stay as heard: one
/// letter off is another word there. A word that already is a form of a name stays.
fn restore_names(text: &str, spoken: &[String]) -> String {
    let spoken: Vec<String> = spoken.iter().map(|name| name.to_lowercase()).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = words[index].to_lowercase();
        if spoken.contains(&word) {
            out.push(words[index].to_owned());
            index += 1;
            continue;
        }
        if let Some(name) = near_name(&word, &spoken, 1, false) {
            out.push(name.clone());
            index += 1;
            continue;
        }
        let alphabetic = |text: &str| text.chars().all(char::is_alphabetic);
        if let Some(next) = words
            .get(index + 1)
            .filter(|next| alphabetic(next) && alphabetic(&word))
        {
            let joined = format!("{word}{}", next.to_lowercase());
            if let Some(name) = near_name(&joined, &spoken, 1, false) {
                out.push(name.clone());
                index += 2;
                continue;
            }
        }
        out.push(
            near_name(&word, &spoken, 2, true)
                .map_or_else(|| words[index].to_owned(), Clone::clone),
        );
        index += 1;
    }
    out.join(" ")
}

/// The name `word` is at most `most` edits from (one edit for names under seven letters), or,
/// with `start`, the start of (four letters or more of a name of seven or more).
fn near_name<'a>(word: &str, spoken: &'a [String], most: usize, start: bool) -> Option<&'a String> {
    spoken.iter().find(|name| {
        let letters = name.chars().count();
        let allowed = if letters >= 7 { most } else { 1 };
        let heard = word.chars().count();
        // «vita» for «Vitalik»: the start of a long name, four letters or more.
        let start_of_long_name = start && letters >= 7 && heard >= 4 && name.starts_with(word);
        letters > 4 && heard > 3 && (edits(word, name) <= allowed || start_of_long_name)
    })
}

/// Levenshtein distance between `a` and `b`, in letters.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(x != *y));
            diagonal = above;
        }
    }
    row[b.len()]
}

/// The command in `wav` (16-bit PCM mono) as Apple's readings on this Mac, best first, or
/// `None`. Contact names one letter off are restored in every reading.
#[must_use]
pub fn transcribe(wav: &[u8], language: Language, names: &[String]) -> Option<Vec<String>> {
    let mut command = helper()?;
    command
        .arg("--locale")
        .arg(match language {
            Language::Russian => "ru-RU",
            Language::English => "en-US",
        })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for word in context(language, names) {
        command.arg("--context").arg(word);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            tracing::warn!("cannot start the Apple speech helper; using Vosk");
            return None;
        }
    };
    let mut stdin = child.stdin.take()?;
    let mut stdout = child.stdout.take()?;
    let audio = wav.to_vec();
    // Written on its own thread: a helper that stops reading must not block the app.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&audio);
    });
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut answer = String::new();
        let _ = stdout
            .by_ref()
            .take(MAX_ANSWER_BYTES)
            .read_to_string(&mut answer);
        let _ = sender.send(answer);
    });
    let answer = receiver.recv_timeout(ANSWER_TIMEOUT);
    let _ = child.kill();
    let _ = child.wait();
    let Ok(answer) = answer else {
        tracing::warn!("the Apple speech helper did not answer in time; using Vosk");
        return None;
    };
    let Ok(value) = serde_json::from_str::<Value>(answer.trim()) else {
        // Nothing on stdout: macOS stops the helper when the process responsible for it has
        // no speech-recognition permission text (a CLI started from a terminal).
        tracing::warn!("the Apple speech helper stopped without an answer; using Vosk");
        return None;
    };
    match value.get("text").and_then(Value::as_str).map(str::trim) {
        Some(text) if !text.is_empty() => {
            let spoken = match language {
                Language::Russian => russian_name_forms(names),
                Language::English => names.to_vec(),
            };
            let alternatives = value
                .get("alternatives")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|reading| !reading.is_empty());
            Some(
                std::iter::once(text)
                    .chain(alternatives)
                    .map(|reading| restore_names(reading, &spoken))
                    .collect(),
            )
        }
        _ => {
            let kind = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            // A failure kind only, never audio or text.
            tracing::warn!(kind, "Apple speech recognition gave no text; using Vosk");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{context, restore_names};
    use uropay_voice::vocabulary::Language;

    #[test]
    fn hints_carry_command_words_and_spoken_names_only() {
        let names = vec!["Vitalik".to_owned()];
        let russian = context(Language::Russian, &names);
        assert!(russian.contains(&"виталику".to_owned()));
        assert!(russian.contains(&"свапни".to_owned()));
        assert!(!russian.contains(&"Vitalik".to_owned()));
        let english = context(Language::English, &names);
        assert!(english.contains(&"Vitalik".to_owned()));
        assert!(english.contains(&"ether".to_owned()));
        assert!(!english.iter().any(|word| word.starts_with("0x")));
    }

    #[test]
    fn a_name_one_letter_off_is_the_contact() {
        let english = vec!["Vitalik".to_owned()];
        assert_eq!(
            restore_names("send vitali 5 dollars", &english),
            "send vitalik 5 dollars"
        );
        assert_eq!(restore_names("send vitalic 5", &english), "send vitalik 5");
        assert_eq!(restore_names("send video 5", &english), "send video 5");
        let russian = vec!["виталику".to_owned(), "маше".to_owned()];
        assert_eq!(
            restore_names("переведи виталик 5", &russian),
            "переведи виталику 5"
        );
        assert_eq!(
            restore_names("send vita like 15 dollars", &english),
            "send vitalik 15 dollars"
        );
        assert_eq!(
            restore_names("transfer 3 dollars to vitelic", &english),
            "transfer 3 dollars to vitalik"
        );
        assert_eq!(
            restore_names("give vital 7 bucks", &english),
            "give vitalik 7 bucks"
        );
        assert_eq!(
            restore_names("send video like 5", &english),
            "send video like 5"
        );
        assert_eq!(
            restore_names("send a dollar to vita", &english),
            "send a dollar to vitalik"
        );
        assert_eq!(restore_names("send it to vit", &english), "send it to vit");
        // Short names stay as heard.
        assert_eq!(restore_names("переведи маща", &russian), "переведи маща");
        // A form of the name as heard stays: «виталик» is not turned into «виталику».
        let forms = vec!["виталику".to_owned(), "виталик".to_owned()];
        assert_eq!(
            restore_names("виталик переведи", &forms),
            "виталик переведи"
        );
    }
}
