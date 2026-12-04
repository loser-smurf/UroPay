//! Dollar input for the limit fields, parsed straight into integer cents.
//!
//! No `f64` anywhere (AGENTS.md, rule 4): `"15"`, `"15.5"`, `"15.50"` and `"$15.50"` become
//! `1550`; anything with more than two decimals, a sign, an exponent or a separator is
//! rejected instead of rounded.

/// Parses a dollar amount into cents.
#[must_use]
pub fn parse_cents(input: &str) -> Option<u64> {
    let text = input.trim();
    let text = text.strip_prefix('$').unwrap_or(text).trim_start();
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (text, ""),
    };

    if whole.is_empty() || whole.len() > 12 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if fraction.len() > 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if text.ends_with('.') {
        return None;
    }

    let dollars: u64 = whole.parse().ok()?;
    let cents: u64 = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.parse().ok()?,
    };
    dollars.checked_mul(100)?.checked_add(cents)
}

/// Formats cents for an input field: `1550` → `"15.50"`.
#[must_use]
pub fn format_cents(cents: u64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{format_cents, parse_cents};

    #[test]
    fn dollars_become_exact_cents() {
        assert_eq!(parse_cents("15"), Some(1_500));
        assert_eq!(parse_cents("15.5"), Some(1_550));
        assert_eq!(parse_cents("15.50"), Some(1_550));
        assert_eq!(parse_cents(" $0.01 "), Some(1));
        assert_eq!(parse_cents("$ 50"), Some(5_000));
        assert_eq!(parse_cents("0"), Some(0));
    }

    #[test]
    fn anything_ambiguous_is_rejected_not_rounded() {
        for bad in [
            "",
            "$",
            ".5",
            "15.",
            "15.555",
            "-1",
            "+1",
            "1e3",
            "1,000",
            "15.5.0",
            "abc",
            "1 000",
            "9999999999999",
        ] {
            assert_eq!(parse_cents(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn formatting_round_trips() {
        for cents in [0, 1, 99, 1_500, 5_000, 123_456] {
            assert_eq!(parse_cents(&format_cents(cents)), Some(cents));
        }
        assert_eq!(format_cents(1_550), "15.50");
    }
}
