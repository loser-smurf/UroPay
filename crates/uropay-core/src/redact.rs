//! Scrubbing of text that came from outside UroPay.
//!
//! Error messages from an RPC node, a browser, an OS API or a model are the one
//! place where a secret can leak without anybody typing it: endpoints carry API keys
//! in the path, logs often contain addresses, and providers echo the request back.
//!
//! The rule this module enforces: *external text is never displayed or logged as-is*.
//! It is first passed through [`scrub`], which removes the shapes a secret takes:
//!
//! - URLs (`https://…`), because a keyed endpoint *is* the key;
//! - hex runs of 32+ characters, which covers addresses and private keys;
//! - `key=`/`apikey=`/`token=`/`secret=` query parameters;
//! - control characters, and anything past the length cap.
//!
//! Scrubbing is a safety net, not a licence: secrets still must not be put into
//! strings that can reach an error in the first place.

use std::fmt;

/// Replacement for a URL.
const ENDPOINT_MARKER: &str = "<endpoint>";
/// Replacement for a redacted value.
const REDACTED: &str = "<redacted>";
/// Longest hex run that is still printed. A 20-byte address is 40 digits.
const MIN_HEX_RUN: usize = 32;
/// Longest text kept, in characters.
const MAX_CHARS: usize = 200;

/// Parameter names whose values are redacted, lowercase.
const SECRET_KEYS: [&str; 5] = ["apikey=", "api_key=", "token=", "secret=", "key="];

/// Scrubs text that came from outside the process.
#[must_use]
pub fn scrub(raw: &str) -> String {
    let text = redact_key_values(&redact_hex_runs(&redact_urls(raw)));
    let cleaned: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    truncate(&cleaned, MAX_CHARS)
}

/// Text that may be shown to the user or written to a log.
///
/// The only way to build one is [`ExternalText::new`], which scrubs. Wrapping rather
/// than storing a `String` is what stops a raw provider message from reaching
/// `Display` by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalText(String);

impl ExternalText {
    /// Scrubs `raw` and stores the result.
    #[must_use]
    pub fn new(raw: &str) -> Self {
        Self(scrub(raw))
    }

    /// The scrubbed text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExternalText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ExternalText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExternalText({})", self.0)
    }
}

/// Replaces every `http://` and `https://` URL with [`ENDPOINT_MARKER`].
fn redact_urls(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some((start, _)) = find_leftmost(&lower, cursor, &["https://", "http://"]) {
        out.push_str(&input[cursor..start]);
        let end = value_end(input, start);
        out.push_str(ENDPOINT_MARKER);
        cursor = end;
    }

    out.push_str(&input[cursor..]);
    out
}

/// Replaces hex runs of [`MIN_HEX_RUN`] or more characters with [`REDACTED`].
fn redact_hex_runs(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut copied_until = 0;
    let mut index = 0;

    while index < bytes.len() {
        if !bytes[index].is_ascii_hexdigit() {
            index += 1;
            continue;
        }

        let run_start = index;
        while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
            index += 1;
        }

        if index - run_start >= MIN_HEX_RUN {
            out.push_str(&input[copied_until..run_start]);
            out.push_str(REDACTED);
            copied_until = index;
        }
    }

    out.push_str(&input[copied_until..]);
    out
}

/// Replaces values of `key=…` style parameters with [`REDACTED`].
fn redact_key_values(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some((start, key_len)) = find_leftmost(&lower, cursor, &SECRET_KEYS) {
        let value_start = start + key_len;
        out.push_str(&input[cursor..value_start]);
        out.push_str(REDACTED);
        cursor = value_end(input, value_start);
    }

    out.push_str(&input[cursor..]);
    out
}

/// Finds the leftmost occurrence of any needle at or after `from`.
fn find_leftmost(haystack: &str, from: usize, needles: &[&str]) -> Option<(usize, usize)> {
    needles
        .iter()
        .filter_map(|needle| {
            haystack[from..]
                .find(needle)
                .map(|offset| (from + offset, needle.len()))
        })
        .min_by_key(|(position, _)| *position)
}

/// End of a value: the next delimiter, or the end of the string.
fn value_end(input: &str, from: usize) -> usize {
    input[from..]
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace() || "\"'`,;)<>&".contains(*ch))
        .map_or(input.len(), |(offset, _)| from + offset)
}

/// Keeps at most `limit` characters, marking a cut with an ellipsis.
fn truncate(input: &str, limit: usize) -> String {
    if input.chars().count() <= limit {
        return input.to_owned();
    }
    let mut out: String = input.chars().take(limit).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{scrub, ExternalText};

    #[test]
    fn removes_a_keyed_endpoint_entirely() {
        let raw = "error sending request to https://eth-sepolia.g.alchemy.com/v2/SUPERSECRETKEY";
        let scrubbed = scrub(raw);

        assert!(!scrubbed.contains("SUPERSECRETKEY"));
        assert!(!scrubbed.contains("https://"));
        assert!(scrubbed.contains("<endpoint>"));
    }

    #[test]
    fn removes_a_bare_url_inside_sentences() {
        let scrubbed = scrub("POST http://127.0.0.1:8545 failed: connection refused");
        assert!(!scrubbed.contains("127.0.0.1"));
        assert!(scrubbed.contains("connection refused"));
    }

    #[test]
    fn removes_addresses_and_private_keys() {
        let address = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
        // Not a key: an obvious filler, so it never trips a secret scanner.
        let key = "0xdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
        let scrubbed = scrub(&format!("transfer to {address} signed with {key}"));

        assert!(!scrubbed.contains(address));
        assert!(!scrubbed.to_lowercase().contains(&key.to_lowercase()[2..]));
        assert_eq!(scrubbed.matches("<redacted>").count(), 2);
    }

    #[test]
    fn removes_query_parameters_that_carry_keys() {
        let scrubbed = scrub("GET /rpc?apikey=SECRET123&chain=sepolia refused");

        assert!(!scrubbed.contains("SECRET123"));
        assert!(scrubbed.contains("<redacted>"));
        assert!(
            scrubbed.contains("chain=sepolia"),
            "keeps harmless context: {scrubbed}"
        );
    }

    #[test]
    fn strips_control_characters() {
        let scrubbed = scrub("line one\nline two\ttabbed\u{7}");
        assert!(!scrubbed.contains('\n'));
        assert!(!scrubbed.contains('\u{7}'));
        assert!(scrubbed.contains("line one line two"));
    }

    #[test]
    fn caps_the_length() {
        // 'z' is not a hex digit, so this run is not collapsed by the hex rule.
        let scrubbed = scrub(&"z".repeat(1_000));
        assert_eq!(
            scrubbed.chars().count(),
            201,
            "200 characters plus ellipsis"
        );
        assert!(scrubbed.ends_with('…'));
    }

    #[test]
    fn a_long_hex_run_collapses_to_one_marker() {
        let scrubbed = scrub(&"a".repeat(1_000));
        assert_eq!(scrubbed, "<redacted>");
    }

    #[test]
    fn keeps_plain_text_untouched() {
        let raw = "execution reverted: UniswapV3: amountOutMinimum";
        assert_eq!(scrub(raw), raw);
    }

    #[test]
    fn external_text_only_exists_scrubbed() {
        let text = ExternalText::new(
            "key 0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318",
        );
        assert!(!text.to_string().contains("4c0883a6"));
        assert_eq!(text.as_str(), text.to_string());
        assert!(format!("{text:?}").contains("<redacted>"));
    }
}
