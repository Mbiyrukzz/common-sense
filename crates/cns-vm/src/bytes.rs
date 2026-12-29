//! The functions for Bytes. Positions and lengths count bytes.
//!
//! As those for strings, native programs use them as well.

use crate::TrapKind;

type Result<T> = std::result::Result<T, TrapKind>;

/// Makes the Bytes of a program.
pub trait MakeBytes {
    type Bytes;

    /// New ones, which are these parts one after the other.
    fn bytes(&self, parts: &[&[u8]]) -> Result<Self::Bytes>;
}

/// The one at this position, if there is one.
pub fn at(all: &[u8], at: i64) -> Result<i64> {
    let found = usize::try_from(at).ok().and_then(|at| all.get(at));
    let len = all.len();
    found
        .map(|&byte| byte.into())
        .ok_or(TrapKind::NoSuchByte { at, len })
}

pub fn slice(all: &[u8], start: i64, end: i64) -> Result<&[u8]> {
    let part = match (usize::try_from(start), usize::try_from(end)) {
        (Ok(start), Ok(end)) => all.get(start..end),
        _ => None,
    };
    let len = all.len();
    part.ok_or(TrapKind::NoSuchBytes { start, end, len })
}

/// Where `part` first appears.
pub fn find(all: &[u8], part: &[u8]) -> Option<i64> {
    let Some((&first, rest)) = part.split_first() else {
        return Some(0);
    };
    let last = all.len().checked_sub(part.len())?;
    let mut from = 0;
    while let Some(next) = all[from..=last].iter().position(|&byte| byte == first) {
        let at = from + next;
        if all[at + 1..].starts_with(rest) {
            return Some(at as i64);
        }
        from = at + 1;
        if from > last {
            break;
        }
    }
    None
}

/// The String that these are, if they are one, and otherwise the bytes themselves. Whatever comes from
/// outside and can be both is kept like this. The other one is empty.
pub fn text_or_bytes(all: &[u8]) -> (&str, &[u8]) {
    match str::from_utf8(all) {
        Ok(text) => (text, &[]),
        Err(_) => ("", all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_first_one() {
        // All short ones that consist of two different bytes, in all others of these.
        let all = |most: usize| {
            (0..=most).flat_map(|len| {
                (0..1_u32 << len).map(move |bits| {
                    let bytes = (0..len).map(|i| (bits >> i & 1) as u8 * 200);
                    bytes.collect::<Vec<u8>>()
                })
            })
        };
        for text in all(7) {
            for part in all(4) {
                let expected = (0..=text.len()).find(|&at| text[at..].starts_with(&part));
                let expected = expected.map(|at| at as i64);
                assert_eq!(find(&text, &part), expected, "{part:?} in {text:?}");
            }
        }
    }

    #[test]
    fn positions_have_to_be_there() {
        let bytes = [7, 0, 255];
        assert_eq!([0, 1, 2].map(|i| at(&bytes, i).unwrap()), [7, 0, 255]);
        for wrong in [-1, 3, i64::MIN, i64::MAX] {
            assert!(at(&bytes, wrong).is_err());
        }
        assert_eq!(slice(&bytes, 0, 3).unwrap(), bytes);
        assert_eq!(slice(&bytes, 3, 3).unwrap(), []);
        assert_eq!(slice(&bytes, 1, 2).unwrap(), [0]);
        for (start, end) in [(-1, 0), (1, 0), (0, 4), (i64::MIN, i64::MAX)] {
            assert!(slice(&bytes, start, end).is_err());
        }
    }
}
