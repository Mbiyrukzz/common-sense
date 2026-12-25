//! The functions for strings. Positions and lengths count characters.
//!
//! Native programs use them as well, and have other objects than the VM. So these get plain
//! text, and `MakeText` and `MakeList` turn what comes out into objects.

use crate::TrapKind;

type Result<T> = std::result::Result<T, TrapKind>;

/// Makes the strings of a program.
pub trait MakeText {
    type Text;

    /// How many bytes a string can have.
    fn longest(&self) -> usize;

    /// How many bytes of memory the program can still use.
    fn left(&self) -> usize;

    /// Fails if there is no memory for this many bytes more.
    fn check(&self, size: usize) -> Result<()> {
        match size > self.left() {
            true => Err(TrapKind::OutOfMemory),
            false => Ok(()),
        }
    }

    /// A new string of `size` bytes, which `make` returns.
    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Self::Text>;

    /// A new string with this text.
    fn copy(&self, text: &str) -> Result<Self::Text>;
}

/// Makes the lists of a program that have strings in them.
pub trait MakeList {
    type List;

    fn list(&self, texts: impl Iterator<Item = impl AsRef<str>>) -> Result<Self::List>;
}

/// A text, and how many characters it has.
#[derive(Clone, Copy)]
pub struct Counted<'a> {
    pub text: &'a str,
    pub len: usize,
}

impl<'a> Counted<'a> {
    /// True if every character takes up one byte, so that positions in the
    /// text are the same as positions in its bytes.
    fn is_ascii(self) -> bool {
        self.len == self.text.len()
    }

    /// The number of characters before a byte.
    fn position(self, byte: usize) -> usize {
        match self.is_ascii() {
            true => byte,
            false => self.text[..byte].chars().count(),
        }
    }

    /// The characters from `start` up to `end`. Both have to exist.
    fn part(self, start: usize, end: usize) -> &'a str {
        if self.is_ascii() {
            return &self.text[start..end];
        }
        let skip = |text: &str, count: usize| match text.char_indices().nth(count) {
            Some((at, _)) => at,
            None => text.len(),
        };
        let rest = &self.text[skip(self.text, start)..];
        &rest[..skip(rest, end - start)]
    }
}

/// Where `part` first appears.
pub fn find(all: Counted, part: &str) -> Option<i64> {
    all.text.find(part).map(|at| all.position(at) as i64)
}

pub fn slice(all: Counted<'_>, start: i64, end: i64) -> Result<&str> {
    let len = all.len;
    let position = |at: i64| usize::try_from(at).ok().filter(|&at| at <= len);
    match (position(start), position(end)) {
        (Some(from), Some(to)) if from <= to => Ok(all.part(from, to)),
        _ => Err(TrapKind::NoSuchSlice { start, end, len }),
    }
}

/// Puts `to` wherever `from` is in `all`. `None` if it is nowhere.
pub fn replace<M: MakeText>(all: &str, from: &str, to: &str, make: &M) -> Result<Option<M::Text>> {
    if from.is_empty() {
        return Err(TrapKind::EmptyPattern);
    }
    let count = all.matches(from).count();
    if count == 0 {
        return Ok(None);
    }
    let kept = all.len() - count * from.len();
    let size = kept.saturating_add(count.saturating_mul(to.len()));
    make.text(size, || all.replace(from, to)).map(Some)
}

pub fn split<M: MakeList>(text: &str, separator: &str, make: &M) -> Result<M::List> {
    match separator {
        "" => Err(TrapKind::EmptyPattern),
        _ => make.list(text.split(separator)),
    }
}

pub fn chars<M: MakeList>(text: &str, make: &M) -> Result<M::List> {
    let chars = text.char_indices();
    make.list(chars.map(|(at, c)| &text[at..at + c.len_utf8()]))
}

pub fn upper<M: MakeText>(all: Counted, make: &M) -> Result<M::Text> {
    let text = all.text;
    if all.is_ascii() {
        return make.text(text.len(), || text.to_ascii_uppercase());
    }
    let size = text.chars().flat_map(char::to_uppercase);
    make.text(size.map(char::len_utf8).sum(), || text.to_uppercase())
}

pub fn lower<M: MakeText>(all: Counted, make: &M) -> Result<M::Text> {
    let text = all.text;
    if all.is_ascii() {
        return make.text(text.len(), || text.to_ascii_lowercase());
    }
    // A sigma has another form at the end of a word, but of the same size.
    let size = text.chars().flat_map(char::to_lowercase);
    make.text(size.map(char::len_utf8).sum(), || text.to_lowercase())
}

pub fn join<'a, M: MakeText>(
    texts: impl ExactSizeIterator<Item = &'a str> + Clone,
    separator: &str,
    make: &M,
) -> Result<M::Text> {
    let between = separator
        .len()
        .saturating_mul(texts.len().saturating_sub(1));
    let sizes = texts.clone().map(str::len);
    let size = sizes.fold(between, |sum, size| sum.saturating_add(size));
    make.text(size, || {
        let mut all = String::with_capacity(size);
        for (i, text) in texts.enumerate() {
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
    fn positions_count_characters() {
        for text in ["", "abc", "añ→😀z"] {
            let chars: Vec<char> = text.chars().collect();
            let len = chars.len();
            let all = Counted { text, len };
            for end in 0..=len {
                for start in 0..=end {
                    let expected: String = chars[start..end].iter().collect();
                    assert_eq!(slice(all, start as i64, end as i64).unwrap(), expected);
                }
                assert_eq!(all.position(all.part(0, end).len()), end);
            }
            for (start, end) in [(-1, 0), (1, 0), (0, len as i64 + 1), (i64::MIN, i64::MAX)] {
                assert!(slice(all, start, end).is_err());
            }
        }
    }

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
