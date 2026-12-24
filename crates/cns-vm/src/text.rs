//! The functions for strings. Positions and lengths count characters.

use crate::TrapKind;
use crate::heap::{Object, Slot, Text, object};
use crate::native::Room;

type Result<T> = std::result::Result<T, TrapKind>;

pub fn slice(text: &Text, start: i64, end: i64) -> Result<&str> {
    let len = text.len();
    let position = |at: i64| usize::try_from(at).ok().filter(|&at| at <= len);
    match (position(start), position(end)) {
        (Some(from), Some(to)) if from <= to => Ok(text.slice(from, to)),
        _ => Err(TrapKind::NoSuchSlice { start, end, len }),
    }
}

/// Puts `to` wherever `from` is in `all`. `None` if it is nowhere.
pub fn replace(all: &str, from: &str, to: &str, room: &Room) -> Result<Option<Slot>> {
    if from.is_empty() {
        return Err(TrapKind::EmptyPattern);
    }
    let count = all.matches(from).count();
    if count == 0 {
        return Ok(None);
    }
    let kept = all.len() - count * from.len();
    let size = kept.saturating_add(count.saturating_mul(to.len()));
    room.text(size, || all.replace(from, to)).map(Some)
}

pub fn split(text: &str, separator: &str, room: &Room) -> Result<Slot> {
    match separator {
        "" => Err(TrapKind::EmptyPattern),
        _ => room.list(text.split(separator)),
    }
}

pub fn chars(text: &str, room: &Room) -> Result<Slot> {
    let chars = text.char_indices();
    room.list(chars.map(|(at, c)| &text[at..at + c.len_utf8()]))
}

pub fn upper(text: &Text, room: &Room) -> Result<Slot> {
    let str = text.str();
    if text.is_ascii() {
        return room.text(str.len(), || str.to_ascii_uppercase());
    }
    let size = str.chars().flat_map(char::to_uppercase);
    room.text(size.map(char::len_utf8).sum(), || str.to_uppercase())
}

pub fn lower(text: &Text, room: &Room) -> Result<Slot> {
    let str = text.str();
    if text.is_ascii() {
        return room.text(str.len(), || str.to_ascii_lowercase());
    }
    // A sigma has another form at the end of a word, but of the same size.
    let size = str.chars().flat_map(char::to_lowercase);
    room.text(size.map(char::len_utf8).sum(), || str.to_lowercase())
}

pub fn join(list: &Object, separator: &str, room: &Room) -> Result<Slot> {
    let texts = || list.objects().iter().map(|slot| object(slot).str());
    let between = separator.len().saturating_mul(list.len().saturating_sub(1));
    let size = texts().fold(between, |sum, text| sum.saturating_add(text.len()));
    room.text(size, || {
        let mut all = String::with_capacity(size);
        for (i, text) in texts().enumerate() {
            if i > 0 {
                all.push_str(separator);
            }
            all.push_str(text);
        }
        all
    })
}

/// Reads an Int as `print` writes it.
pub fn parse_int(text: &str) -> Option<i64> {
    // Rust allows a plus.
    text.parse().ok().filter(|_| !text.starts_with('+'))
}

/// Reads a Float in the way it can be written in a program, or an Int. Rust
/// allows more, such as `inf` and `.5`.
pub fn parse_float(text: &str) -> Option<f64> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let number = text.strip_prefix('-').unwrap_or(text);
    let (number, exponent) = match number.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, Some(exponent)),
        None => (number, None),
    };
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (number, None),
    };
    let fits = digits(whole)
        && fraction.is_none_or(digits)
        && exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    // A number that is too large becomes infinite.
    let value = fits.then(|| text.parse().ok()).flatten();
    value.filter(|value: &f64| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_they_are_written() {
        for (text, value) in [
            ("0", Some(0)),
            ("-0", Some(0)),
            ("007", Some(7)),
            ("-42", Some(-42)),
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775808", None),
            ("", None),
            ("-", None),
            ("+1", None),
            (" 1", None),
            ("1_000", None),
            ("1.0", None),
            ("٣", None),
        ] {
            assert_eq!(parse_int(text), value, "{text:?}");
        }
        for (text, value) in [
            ("1", Some(1.0)),
            ("-1.5", Some(-1.5)),
            ("2.0e-3", Some(0.002)),
            ("2E+3", Some(2_000.0)),
            ("1e-999", Some(0.0)),
            ("1e999", None),
            ("", None),
            ("-", None),
            (".5", None),
            ("5.", None),
            ("1e", None),
            ("1e+", None),
            ("1.5.2", None),
            ("--1", None),
            ("+1", None),
            ("inf", None),
            ("-inf", None),
            ("NaN", None),
            ("infinity", None),
        ] {
            assert_eq!(parse_float(text), value, "{text:?}");
        }
        for value in [0.1, -1e300, f64::MIN_POSITIVE, f64::MAX, 5e-324] {
            assert_eq!(parse_float(&format!("{value:?}")), Some(value));
        }
    }
}
