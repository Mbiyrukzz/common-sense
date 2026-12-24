//! The functions for strings. Positions and lengths count characters.
//!
//! What a function gives is measured before it is made, so that a program
//! cannot use more memory than it may, not even for a moment.

use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Files, Function, Native, Reg};

use crate::TrapKind;
use crate::heap::{List, Meter, Object, Slot, Text, object};
use crate::word::Word;

type Result<T> = std::result::Result<T, TrapKind>;

/// What new strings have to stay within.
pub struct Room<'a> {
    pub meter: &'a Rc<Meter>,
    /// The longest string, in bytes.
    pub max: usize,
}

impl Room<'_> {
    /// A new string of `size` bytes, which `make` returns.
    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Slot> {
        if size > self.max {
            return Err(TrapKind::StringTooLong);
        }
        self.meter.check(size)?;
        let text = make();
        debug_assert_eq!(text.len(), size);
        Ok(Object::Text(Text::new(text, self.meter)?).into())
    }

    fn copy(&self, text: &str) -> Result<Slot> {
        self.text(text.len(), || text.to_string())
    }

    fn list<'t>(&self, texts: impl Iterator<Item = &'t str>) -> Result<Slot> {
        let width = Files {
            words: 0,
            objects: 1,
        };
        let mut list = List::new(width, self.meter)?;
        for text in texts {
            list.push_object(self.copy(text)?)?;
        }
        Ok(Object::List(list).into())
    }
}

/// Calls a native function: takes the arguments from the registers that `args`
/// lists, and puts what it gives in those of `results`. `caller` has the lists.
#[inline(never)]
pub fn call(
    func: Native,
    args: ArgsIdx,
    results: ArgsIdx,
    caller: &Function,
    regs: &mut [Word],
    objs: &mut [Slot],
    room: Room,
) -> Result<()> {
    let args = &caller.args[args.idx()..][..func.params().len()];
    let results = &caller.args[results.idx()..][..func.results().len()];
    let room = &room;
    let text = |i: usize| object(&objs[args[i].o()]).text();
    let int = |i: usize| regs[args[i].w()].int();
    let word: Word = match func {
        Native::Length => (text(0).len() as i64).into(),
        Native::Contains => text(0).str().contains(text(1).str()).into(),
        Native::StartsWith => text(0).str().starts_with(text(1).str()).into(),
        Native::EndsWith => text(0).str().ends_with(text(1).str()).into(),

        Native::Find => {
            let (all, part) = (text(0), text(1).str());
            let at = all.str().find(part).map(|start| all.position(start) as i64);
            return option(at, 0, results, regs);
        }
        Native::ParseInt => return option(parse_int(text(0).str()), 0, results, regs),
        Native::ParseFloat => return option(parse_float(text(0).str()), 0.0, results, regs),

        _ => {
            let same = |i: usize| objs[args[i].o()].clone();
            let new = match func {
                Native::Slice => {
                    let (from, all) = (args[2], text(2));
                    let part = slice(all, int(0), int(1))?;
                    match part.len() == all.str().len() {
                        true => objs[from.o()].clone(),
                        false => room.copy(part)?,
                    }
                }
                Native::Trim => {
                    let part = text(0).str().trim();
                    match part.len() == text(0).str().len() {
                        true => same(0),
                        false => room.copy(part)?,
                    }
                }
                Native::ToUpper => upper(text(0), room)?,
                Native::ToLower => lower(text(0), room)?,
                Native::Replace => {
                    let (all, from, to) = (text(0).str(), text(1).str(), text(2).str());
                    if from.is_empty() {
                        return Err(TrapKind::EmptyPattern);
                    }
                    match all.matches(from).count() {
                        0 => same(0),
                        count => {
                            let kept = all.len() - count * from.len();
                            let size = kept.saturating_add(count.saturating_mul(to.len()));
                            room.text(size, || all.replace(from, to))?
                        }
                    }
                }
                Native::Split => {
                    let separator = text(1).str();
                    if separator.is_empty() {
                        return Err(TrapKind::EmptyPattern);
                    }
                    room.list(text(0).str().split(separator))?
                }
                Native::Chars => {
                    let all = text(0).str();
                    let chars = all.char_indices();
                    room.list(chars.map(|(at, c)| &all[at..at + c.len_utf8()]))?
                }
                Native::Join => join(object(&objs[args[0].o()]), text(1).str(), room)?,
                _ => unreachable!("gives a word"),
            };
            objs[results[0].o()] = new;
            return Ok(());
        }
    };
    regs[results[0].w()] = word;
    Ok(())
}

/// Writes an Option. `zero` fills the place of a value that is missing.
fn option<T: Into<Word>>(
    value: Option<T>,
    zero: T,
    results: &[Reg],
    regs: &mut [Word],
) -> Result<()> {
    regs[results[0].w()] = i64::from(value.is_none()).into();
    regs[results[1].w()] = value.unwrap_or(zero).into();
    Ok(())
}

fn slice(text: &Text, start: i64, end: i64) -> Result<&str> {
    let len = text.len();
    let position = |at: i64| usize::try_from(at).ok().filter(|&at| at <= len);
    match (position(start), position(end)) {
        (Some(from), Some(to)) if from <= to => Ok(text.slice(from, to)),
        _ => Err(TrapKind::NoSuchSlice { start, end, len }),
    }
}

fn upper(text: &Text, room: &Room) -> Result<Slot> {
    let str = text.str();
    if text.is_ascii() {
        return room.text(str.len(), || str.to_ascii_uppercase());
    }
    let size = str.chars().flat_map(char::to_uppercase);
    room.text(size.map(char::len_utf8).sum(), || str.to_uppercase())
}

fn lower(text: &Text, room: &Room) -> Result<Slot> {
    let str = text.str();
    if text.is_ascii() {
        return room.text(str.len(), || str.to_ascii_lowercase());
    }
    // A sigma has another form at the end of a word, but of the same size.
    let size = str.chars().flat_map(char::to_lowercase);
    room.text(size.map(char::len_utf8).sum(), || str.to_lowercase())
}

fn join(list: &Object, separator: &str, room: &Room) -> Result<Slot> {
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
fn parse_int(text: &str) -> Option<i64> {
    // Rust allows a plus.
    text.parse().ok().filter(|_| !text.starts_with('+'))
}

/// Reads a Float in the way it can be written in a program, or an Int. Rust
/// allows more, such as `inf` and `.5`.
fn parse_float(text: &str) -> Option<f64> {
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
