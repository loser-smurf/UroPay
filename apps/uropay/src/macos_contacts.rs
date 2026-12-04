//! Optional macOS Contacts import.
//!
//! Deliberately narrow, because the address book is private data (stage 9.2):
//!
//! - the import asks Contacts for **names, nicknames, URLs and notes only**, never phones,
//!   emails, birthdays or images;
//! - from the notes and URLs only words that are exactly an Ethereum address (`0x` + 40 hex)
//!   or an ENS name ending in `.eth` are kept; everything else is dropped before it reaches
//!   memory or disk;
//! - a contact with two different targets is skipped, not guessed;
//! - besides the full name, the first name and the nickname become names too — but only when
//!   no other imported contact shares them, so «Виталик» never silently means one of two;
//! - existing local entries are never overwritten: a collision is skipped and counted;
//! - if Automation permission is denied, the import fails with a fixed phrase and local
//!   contacts keep working.
//!
//! There is no Objective-C FFI here: the process runs one JXA script and reads its JSON.
//! That keeps `unsafe` out of the project and makes the permission the only moving part.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use uropay_core::{Error, Result};
use uropay_intent::{Book, Target};

/// What the import found and did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Entries added to the book.
    pub added: usize,
    /// Entries not added: the name exists already or is unusable.
    pub skipped: usize,
    /// Contacts with more than one different address or ENS name in their notes.
    pub ambiguous: usize,
}

/// Names and targets found in the Contacts answer, before they meet the book.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// `(name, target)` pairs: full names and unique first names/nicknames.
    pub entries: Vec<(String, Target)>,
    /// Contacts skipped because they point at more than one target.
    pub ambiguous: usize,
}

/// Every address or `.eth` name in `text`, in order, without duplicates.
#[must_use]
pub fn targets_in(text: &str) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    let separators = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | ';'
                    | ':'
                    | '/'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '"'
                    | '\''
                    | '['
                    | ']'
                    | '«'
                    | '»'
                    | '?'
                    | '='
                    | '&'
                    | '#'
            )
    };
    for word in text.split(separators) {
        let word = word.trim_end_matches(['.', '!']);
        let looks_like = (word.len() == 42 && (word.starts_with("0x") || word.starts_with("0X")))
            || word.to_ascii_lowercase().ends_with(".eth");
        if !looks_like {
            continue;
        }
        if let Ok(target) = Target::parse(word) {
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    out
}

/// Applies the narrow filter to the JSON the script prints.
///
/// Each row: `{"name": str, "first": str|null, "nick": str|null, "values": [str|null]}`.
/// A malformed row is skipped; a non-JSON answer yields nothing.
#[must_use]
pub fn parse_imported(json: &str) -> Found {
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return Found::default();
    };
    let text = |row: &serde_json::Value, key: &str| {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    };

    let mut found = Found::default();
    // (full name, aliases, target) for contacts with exactly one target.
    let mut people: Vec<(String, Vec<String>, Target)> = Vec::new();
    for row in &rows {
        let Some(name) = text(row, "name") else {
            continue;
        };
        let mut targets: Vec<Target> = Vec::new();
        for value in row
            .get("values")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            for target in targets_in(value) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        match targets.len() {
            0 => {}
            1 => {
                let aliases = [text(row, "first"), text(row, "nick")]
                    .into_iter()
                    .flatten()
                    .filter(|alias| alias.to_lowercase() != name.to_lowercase())
                    .collect();
                people.extend(targets.pop().map(|target| (name, aliases, target)));
            }
            _ => found.ambiguous += 1,
        }
    }

    // An alias is used only when exactly one contact claims it and no full name equals it.
    let mut claims: HashMap<String, usize> = HashMap::new();
    for (name, aliases, _) in &people {
        let mut own: Vec<String> = aliases.iter().map(|alias| alias.to_lowercase()).collect();
        own.push(name.to_lowercase());
        own.sort();
        own.dedup();
        for key in own {
            *claims.entry(key).or_insert(0) += 1;
        }
    }
    for (name, aliases, target) in people {
        let mut names = vec![name];
        for alias in aliases {
            if claims.get(&alias.to_lowercase()) == Some(&1)
                && !names
                    .iter()
                    .any(|known| known.to_lowercase() == alias.to_lowercase())
            {
                names.push(alias);
            }
        }
        for name in names {
            found.entries.push((name, target.clone()));
        }
    }
    found
}

/// Asks Contacts for names, first names, nicknames, URLs and notes, in bulk.
const SCRIPT: &str = r#"
const Contacts = Application('Contacts');
const people = Contacts.people;
const names = people.name();
const firsts = people.firstName();
const nicks = people.nickname();
const notes = people.note();
let urls = [];
try { urls = people.urls.value(); } catch (e) {}
const out = [];
for (let i = 0; i < names.length; i++) {
    const values = [].concat(urls[i] || []);
    if (notes[i]) { values.push(notes[i]); }
    if (values.length === 0) { continue; }
    out.push({ name: names[i], first: firsts[i], nick: nicks[i], values: values });
}
JSON.stringify(out);
"#;

/// Runs the JXA script and filters its answer.
///
/// # Errors
///
/// [`Error::ContactsImport`] when Contacts cannot be reached (including denied Automation
/// permission) or answers with something that is not JSON.
pub fn import() -> Result<Found> {
    let output = Command::new("osascript")
        .arg("-l")
        .arg("JavaScript")
        .arg("-e")
        .arg(SCRIPT)
        .output()
        .map_err(|_| Error::ContactsImport {
            reason: "osascript is unavailable",
        })?;

    if !output.status.success() {
        return Err(Error::ContactsImport {
            reason: "Contacts did not answer or Automation permission was denied",
        });
    }

    let text = String::from_utf8(output.stdout).map_err(|_| Error::ContactsImport {
        reason: "Contacts answered with non-UTF-8 text",
    })?;
    if !text.trim_start().starts_with('[') {
        return Err(Error::ContactsImport {
            reason: "Contacts answered with something that is not JSON",
        });
    }

    Ok(parse_imported(&text))
}

/// Adds what [`import`] found to the book at `path`, never overwriting an entry.
///
/// # Errors
///
/// The import errors and the read/write errors of [`Book`].
pub fn import_into(path: &Path) -> Result<Report> {
    let found = import()?;
    merge(path, found)
}

fn merge(path: &Path, found: Found) -> Result<Report> {
    let mut book = Book::load(path)?;
    let mut report = Report {
        ambiguous: found.ambiguous,
        ..Report::default()
    };
    for (name, target) in found.entries {
        match book.add_target(&name, &target) {
            Ok(()) => report.added += 1,
            Err(_) => report.skipped += 1,
        }
    }
    if report.added > 0 {
        book.save(path)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{merge, parse_imported, targets_in, Found};
    use uropay_intent::{Book, Target};

    const ADDRESS: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
    const OTHER: &str = "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf";

    #[test]
    fn notes_give_addresses_and_eth_names_only() {
        let note = format!("Кошелёк: {ADDRESS}. ENS — Vitalik.eth; сайт example.com, +1 555 0100");
        assert_eq!(
            targets_in(&note),
            vec![
                Target::parse(ADDRESS).unwrap(),
                Target::Ens("vitalik.eth".to_owned())
            ]
        );
        assert_eq!(
            targets_in(&format!("https://etherscan.io/address/{OTHER}")),
            vec![Target::parse(OTHER).unwrap()]
        );
        for nothing in [
            "",
            "0x1234",
            "bob@example.com",
            "eth",
            ".eth",
            "просто текст",
        ] {
            assert!(targets_in(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn one_target_per_contact_and_unique_aliases_only() {
        let json = format!(
            r#"[
            {{"name":"Vitalik Buterin","first":"Vitalik","nick":"Виталик","values":["vitalik.eth"]}},
            {{"name":"Мария Иванова","first":"Мария","nick":null,"values":["{ADDRESS}"]}},
            {{"name":"Мария Петрова","first":"Мария","nick":null,"values":["{OTHER}"]}},
            {{"name":"Two Wallets","first":"Two","nick":null,"values":["{ADDRESS}","{OTHER}"]}},
            {{"name":"No Wallet","first":"No","nick":null,"values":["https://example.com",null]}},
            {{"first":"Nameless","values":["{ADDRESS}"]}}
        ]"#
        );
        let found = parse_imported(&json);
        let names: Vec<&str> = found
            .entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "Vitalik Buterin",
                "Vitalik",
                "Виталик",
                "Мария Иванова",
                "Мария Петрова"
            ]
        );
        assert_eq!(found.ambiguous, 1);
        assert_eq!(found.entries[2].1, Target::Ens("vitalik.eth".to_owned()));
    }

    #[test]
    fn a_non_json_answer_yields_nothing_instead_of_a_panic() {
        for answer in ["not json", "{}", "null"] {
            assert_eq!(parse_imported(answer), Found::default());
        }
    }

    #[test]
    fn the_import_never_overwrites_a_local_contact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("contacts.json");
        let mut book = Book::default();
        book.add_target("Виталик", &Target::parse(OTHER).unwrap())
            .unwrap();
        book.save(&path).unwrap();

        let found = Found {
            entries: vec![
                ("Виталик".to_owned(), Target::Ens("vitalik.eth".to_owned())),
                ("Vitalik".to_owned(), Target::Ens("vitalik.eth".to_owned())),
            ],
            ambiguous: 2,
        };
        let report = merge(&path, found).unwrap();
        assert_eq!((report.added, report.skipped, report.ambiguous), (1, 1, 2));
        let book = Book::load(&path).unwrap();
        assert_eq!(
            book.lookup("виталик").unwrap(),
            Target::parse(OTHER).unwrap()
        );
        assert_eq!(
            book.lookup("vitalik").unwrap(),
            Target::Ens("vitalik.eth".to_owned())
        );
    }
}
