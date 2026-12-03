//! Optional macOS Contacts import.
//!
//! Deliberately narrow, because the address book is private data (stage 9.2):
//!
//! - the import asks Contacts for **names and URL/note values only**, never phones, emails,
//!   birthdays or images;
//! - only strings that are exactly an Ethereum address (`0x` + 40 hex) are kept, everything
//!   else is dropped before it reaches memory or disk;
//! - nothing is cached until the user runs `contacts --import-macos`, and existing local
//!   entries are never overwritten: a collision is reported, not resolved by guessing;
//! - if Automation permission is denied, the import fails with a fixed phrase and local
//!   contacts keep working.
//!
//! There is no Objective-C FFI here: the process runs one JXA script and reads its JSON.
//! That keeps `unsafe` out of the project and makes the permission the only moving part.

use std::process::Command;

use uropay_core::{Error, Recipient, Result};

/// Applies the narrow filter: keeps `name` plus a value that is exactly an Ethereum address.
///
/// # Errors
///
/// Returns only the rows that are one valid, non-zero address; a malformed row is skipped.
#[must_use]
pub fn parse_imported(json: &str) -> Vec<(String, Recipient)> {
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return Vec::new();
    };

    let mut out: Vec<(String, Recipient)> = Vec::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(|value| value.as_str()) else {
            continue;
        };
        let Some(values) = row.get("values").and_then(|value| value.as_array()) else {
            continue;
        };
        for value in values {
            let Some(text) = value.as_str() else { continue };
            let trimmed = text.trim();
            if !is_address_like(trimmed) {
                continue;
            }
            let Ok(address) = uropay_core::address::parse(trimmed) else {
                continue;
            };
            let Ok(recipient) = Recipient::new(address) else {
                continue;
            };
            if !out
                .iter()
                .any(|(existing_name, existing)| existing_name == name && *existing == recipient)
            {
                out.push((name.to_owned(), recipient));
            }
        }
    }
    out
}

fn is_address_like(text: &str) -> bool {
    text.len() == 42
        && (text.starts_with("0x") || text.starts_with("0X"))
        && text[2..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Runs the JXA script that asks Contacts for names and URL/note values.
///
/// # Errors
///
/// [`Error::ContactsImport`] when Contacts cannot be reached (including denied Automation
/// permission) or answers with something that is not JSON.
pub fn import() -> Result<Vec<(String, Recipient)>> {
    const SCRIPT: &str = r#"
const Contacts = Application('Contacts');
const out = [];
for (const person of Contacts.people()) {
    const name = person.name();
    if (!name) { continue; }
    const values = [];
    try { for (const url of person.urls()) { values.push(url.value()); } } catch (e) {}
    try { values.push(person.note()); } catch (e) {}
    out.push({ name: name, values: values });
}
JSON.stringify(out);
"#;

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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{is_address_like, parse_imported};

    #[test]
    fn only_ethereum_addresses_survive_the_filter() {
        let json = r#"[
            {"name":"Мария","values":["https://example.com","0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045","+1 555 0100"]},
            {"name":"Bob","values":["0x1234","not an address","bob@example.com"]},
            {"name":"","values":["0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"]},
            {"values":["0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"]}
        ]"#;

        let rows = parse_imported(json);
        // The empty name is kept as-is: names are validated when adding to the book.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "Мария");
        assert_eq!(rows[1].0, "");
        assert!(rows
            .iter()
            .all(|(_, recipient)| !recipient.address().is_zero()));
    }

    #[test]
    fn a_non_json_answer_yields_nothing_instead_of_a_panic() {
        assert!(parse_imported("not json").is_empty());
        assert!(parse_imported("{}").is_empty());
        assert!(parse_imported("null").is_empty());
    }

    #[test]
    fn address_like_is_strict_about_length_and_prefix() {
        assert!(is_address_like(
            "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf"
        ));
        assert!(is_address_like(
            "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf"
        ));
        assert!(!is_address_like(
            "0X7e5f4552091a69125d5dfcb7b8c2659029395bd"
        ));
        assert!(!is_address_like("7e5f4552091a69125d5dfcb7b8c2659029395bdf"));
        assert!(!is_address_like(
            "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdff"
        ));
        assert!(!is_address_like(
            "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdg"
        ));
    }
}
