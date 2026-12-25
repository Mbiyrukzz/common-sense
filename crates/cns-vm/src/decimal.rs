//! Arithmetic with decimals.
//!
//! A result is exact if it has no more digits than a Decimal can have.
//! Otherwise it is rounded once, to as many as fit, and to an even last digit if
//! it is right in the middle. `None` means that even the digits before the point
//! are too many.

use std::cmp::Ordering;

use cns_bytecode::Decimal;

use crate::TrapKind;

const DIGITS: u32 = Decimal::DIGITS;
const LIMIT: u128 = Decimal::LIMIT;

/// The powers of 10 that fit.
const POWERS: [u128; 39] = {
    let mut powers = [1; 39];
    let mut i = 1;
    while i < powers.len() {
        powers[i] = powers[i - 1] * 10;
        i += 1;
    }
    powers
};

fn power(n: u32) -> u128 {
    POWERS[n as usize]
}

/// A number with 256 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Wide {
    high: u128,
    low: u128,
}

const HALF: u32 = 64;
const LOW: u128 = u64::MAX as u128;

impl Wide {
    fn product(a: u128, b: u128) -> Wide {
        let (a1, a0) = (a >> HALF, a & LOW);
        let (b1, b0) = (b >> HALF, b & LOW);
        let low = a0 * b0;
        // None of these sums can overflow.
        let first = a1 * b0 + (low >> HALF);
        let second = a0 * b1 + (first & LOW);
        Wide {
            high: a1 * b1 + (first >> HALF) + (second >> HALF),
            low: second << HALF | low & LOW,
        }
    }

    fn plus(self, other: Wide) -> Wide {
        let (low, carry) = self.low.overflowing_add(other.low);
        Wide {
            high: self.high + other.high + u128::from(carry),
            low,
        }
    }

    /// `other` must not be larger.
    fn minus(self, other: Wide) -> Wide {
        let (low, borrow) = self.low.overflowing_sub(other.low);
        Wide {
            high: self.high - other.high - u128::from(borrow),
            low,
        }
    }

    /// Divides by a number that is larger than `high`, so that the result fits.
    /// Also gives the remainder. This is long division with two digits of 64
    /// bits each (Knuth, volume 2, 4.3.1, algorithm D).
    fn divide(self, by: u128) -> (u128, u128) {
        debug_assert!(self.high < by);
        if self.high == 0 {
            return (self.low / by, self.low % by);
        }
        // With its highest bit set, the first half of `by` gives a good guess.
        let shift = by.leading_zeros();
        let by = by << shift;
        let (by1, by0) = (by >> HALF, by & LOW);
        let high = match shift {
            0 => self.high,
            _ => self.high << shift | self.low >> (u128::BITS - shift),
        };
        let low = self.low << shift;
        let digit = |rest: u128, next: u128| {
            let (mut guess, mut left) = (rest / by1, rest % by1);
            while guess > LOW || guess * by0 > (left << HALF | next) {
                guess -= 1;
                left += by1;
                if left > LOW {
                    break;
                }
            }
            // The parts above 128 bits cancel out.
            let rest = (rest << HALF | next).wrapping_sub(guess.wrapping_mul(by));
            (guess, rest)
        };
        let (first, rest) = digit(high, low >> HALF);
        let (second, rest) = digit(rest, low & LOW);
        (first << HALF | second, rest >> shift)
    }
}

/// How to round what is between two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    /// To the nearest one, and away from 0 in the middle.
    Nearest,
    /// To the nearest one, and to the one with an even last digit in the middle.
    Even,
    /// Towards 0.
    Down,
}

impl Rounding {
    /// Whether to go up from `whole`, with `rest` / `unit` to go to the next one.
    fn goes_up(self, whole: u128, rest: u128, unit: u128) -> bool {
        let half = rest.cmp(&(unit - rest));
        match self {
            Rounding::Nearest => half.is_ge(),
            Rounding::Even => half.is_gt() || half.is_eq() && whole % 2 == 1,
            Rounding::Down => false,
        }
    }
}

fn signed(negative: bool, size: u128, scale: u32) -> Option<Decimal> {
    let size = i128::try_from(size).ok()?;
    Decimal::new(if negative { -size } else { size }, scale)
}

/// Makes a Decimal from a coefficient that may have too many digits.
fn fit(negative: bool, size: Wide, scale: u32) -> Option<Decimal> {
    if size.high == 0 && size.low < LIMIT && scale <= DIGITS {
        return signed(negative, size.low, scale);
    }
    let mut drop = scale.saturating_sub(DIGITS);
    while size >= Wide::product(LIMIT, power(drop)) {
        drop += 1;
        if drop > scale {
            return None;
        }
    }
    let (whole, rest) = size.divide(power(drop));
    let up = Rounding::Even.goes_up(whole, rest, power(drop));
    round_up(negative, whole, up, scale - drop)
}

/// Adds 1 if it has to go `up`. That may give one digit too many, a 0.
fn round_up(negative: bool, whole: u128, up: bool, scale: u32) -> Option<Decimal> {
    match whole + u128::from(up) {
        LIMIT => signed(negative, LIMIT / 10, scale.checked_sub(1)?),
        whole => signed(negative, whole, scale),
    }
}

/// The coefficients for a common scale, and that scale. `None` if that takes
/// more than 128 bits.
fn aligned(a: Decimal, b: Decimal) -> Option<(i128, i128, u32)> {
    let scale = a.scale().max(b.scale());
    let raise = |n: Decimal| match scale - n.scale() {
        0 => Some(n.coefficient()),
        up => n.coefficient().checked_mul(power(up) as i128),
    };
    Some((raise(a)?, raise(b)?, scale))
}

/// Like `aligned`, but without signs, and for any two numbers.
fn aligned_sizes(a: Decimal, b: Decimal) -> (Wide, Wide, u32) {
    let scale = a.scale().max(b.scale());
    let raise = |n: Decimal| {
        let up = power(scale - n.scale());
        Wide::product(n.coefficient().unsigned_abs(), up)
    };
    (raise(a), raise(b), scale)
}

pub fn neg(a: Decimal) -> Decimal {
    Decimal::new(-a.coefficient(), a.scale()).expect("as many digits as before")
}

pub fn add(a: Decimal, b: Decimal) -> Option<Decimal> {
    if let Some((x, y, scale)) = aligned(a, b)
        && let Some(sum) = x.checked_add(y)
    {
        let size = Wide {
            high: 0,
            low: sum.unsigned_abs(),
        };
        return fit(sum < 0, size, scale);
    }
    let (x, y, scale) = aligned_sizes(a, b);
    let (a, b) = (a.coefficient() < 0, b.coefficient() < 0);
    if a == b {
        fit(a, x.plus(y), scale)
    } else if x >= y {
        fit(a, x.minus(y), scale)
    } else {
        fit(b, y.minus(x), scale)
    }
}

pub fn sub(a: Decimal, b: Decimal) -> Option<Decimal> {
    add(a, neg(b))
}

pub fn mul(a: Decimal, b: Decimal) -> Option<Decimal> {
    let (x, y) = (a.coefficient(), b.coefficient());
    let size = Wide::product(x.unsigned_abs(), y.unsigned_abs());
    fit((x < 0) != (y < 0), size, a.scale() + b.scale())
}

/// `b` must not be 0.
pub fn div(a: Decimal, b: Decimal) -> Option<Decimal> {
    let (x, y) = (a.coefficient(), b.coefficient());
    let negative = (x < 0) != (y < 0);
    let (x, y) = (x.unsigned_abs(), y.unsigned_abs());
    // As many digits behind the point as `a` has more than `b`, if that is exact.
    let least = a.scale().saturating_sub(b.scale());
    if x == 0 {
        return Decimal::new(0, least);
    }
    // How many zeros to add to `x`, so that the result gets all its digits.
    let length = |n: u128| n.ilog10() + 1;
    let mut zeros = (DIGITS + b.scale() - a.scale()).min(DIGITS + length(y) - length(x));
    let (whole, rest) = loop {
        let size = match zeros.checked_sub(DIGITS) {
            None => Wide::product(x, power(zeros)),
            Some(more) => Wide::product(x * power(more), power(DIGITS)),
        };
        // The guess above can be off by one digit.
        match size.divide(y) {
            (LIMIT.., _) => zeros -= 1,
            result => break result,
        }
    };
    let mut scale = (a.scale() + zeros).checked_sub(b.scale())?;
    if rest > 0 {
        let up = Rounding::Even.goes_up(whole, rest, y);
        return round_up(negative, whole, up, scale);
    }
    let mut whole = whole;
    for count in [16, 16, 8, 4, 2, 1] {
        if scale >= least + count && whole % power(count) == 0 {
            whole /= power(count);
            scale -= count;
        }
    }
    signed(negative, whole, scale)
}

/// What is left of `a` after taking away `b` as often as possible, with the sign
/// of `a`. `b` must not be 0.
pub fn rem(a: Decimal, b: Decimal) -> Option<Decimal> {
    if let Some((x, y, scale)) = aligned(a, b) {
        return Decimal::new(x % y, scale);
    }
    // Only one of the two was given zeros, so the other one is small.
    let (x, y, scale) = aligned_sizes(a, b);
    if y > x {
        return Some(a);
    }
    // Two steps, as the result of one could be too large.
    let (_, rest) = Wide {
        high: 0,
        low: x.high,
    }
    .divide(y.low);
    let (_, rest) = Wide {
        high: rest,
        low: x.low,
    }
    .divide(y.low);
    signed(a.coefficient() < 0, rest, scale)
}

pub fn compare(a: Decimal, b: Decimal) -> Ordering {
    if let Some((x, y, _)) = aligned(a, b) {
        return x.cmp(&y);
    }
    let signs = a.coefficient().signum().cmp(&b.coefficient().signum());
    signs.then_with(|| {
        let (x, y, _) = aligned_sizes(a, b);
        match a.coefficient() < 0 {
            true => y.cmp(&x),
            false => x.cmp(&y),
        }
    })
}

/// The result of a calculation, or an error if it has too many digits.
pub fn fitting(value: Option<Decimal>) -> Result<Decimal, TrapKind> {
    value.ok_or(TrapKind::DecimalOverflow)
}

/// The same number, unless it is 0 and nothing can be divided by it.
pub fn divisor(b: Decimal) -> Result<Decimal, TrapKind> {
    match b.coefficient() {
        0 => Err(TrapKind::DivideByZero),
        _ => Ok(b),
    }
}

/// Gives a number exactly `places` digits behind the point, if a Decimal can have that many.
pub fn round_to(a: Decimal, places: i64, how: Rounding) -> Result<Decimal, TrapKind> {
    let known = u32::try_from(places).ok().filter(|&n| n <= DIGITS);
    let known = known.ok_or(TrapKind::NoSuchPlaces { places })?;
    fitting(round(a, known, how))
}

/// The same for `DIGITS` places at most.
fn round(a: Decimal, places: u32, how: Rounding) -> Option<Decimal> {
    let size = a.coefficient().unsigned_abs();
    let negative = a.coefficient() < 0;
    let Some(drop) = a.scale().checked_sub(places) else {
        let zeros = power(places - a.scale());
        return signed(negative, size.checked_mul(zeros)?, places);
    };
    let (whole, rest) = (size / power(drop), size % power(drop));
    let up = drop > 0 && how.goes_up(whole, rest, power(drop));
    signed(negative, whole + u128::from(up), places)
}

/// Drops the fraction. `None` if the rest does not fit.
pub fn to_int(a: Decimal) -> Option<i64> {
    let whole = a.coefficient() / power(a.scale()) as i128;
    whole.try_into().ok()
}

/// The nearest Float.
pub fn to_float(a: Decimal) -> f64 {
    // Up to here, both are exact as a Float, so only the division rounds.
    if a.coefficient().unsigned_abs() < 1 << 53 && a.scale() <= 22 {
        return a.coefficient() as f64 / power(a.scale()) as f64;
    }
    let text = a.to_string();
    text.parse().expect("a Decimal is written like a Float")
}

/// Reads digits, with a `-` in front and a point between them if needed.
pub fn parse(text: &str) -> Option<Decimal> {
    let number = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match number.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (number, ""),
    };
    if whole.is_empty() || fraction.len() > DIGITS as usize {
        return None;
    }
    let mut size = 0;
    for c in whole.chars().chain(fraction.chars()) {
        size = size * 10 + u128::from(c.to_digit(10)?);
        if size >= LIMIT {
            return None;
        }
    }
    signed(number.len() < text.len(), size, fraction.len() as u32)
}

/// The digits before and behind the point, times a power of 10. Digits that do
/// not fit are rounded, unless they are in front of the point.
pub fn from_parts(negative: bool, whole: &str, fraction: &str, exponent: i64) -> Option<Decimal> {
    // Two more than fit, and then a digit that says whether anything follows.
    const TAKEN: usize = DIGITS as usize + 2;
    let digits = whole.bytes().chain(fraction.bytes());
    let mut digits = digits.skip_while(|&digit| digit == b'0');
    let mut size = 0;
    let mut taken = 0;
    for digit in digits.by_ref().take(TAKEN) {
        size = size * 10 + u128::from(digit - b'0');
        taken += 1;
    }
    let mut scale = (fraction.len() as i64).saturating_sub(exponent);
    if size == 0 {
        return signed(false, 0, scale.clamp(0, DIGITS.into()) as u32);
    }
    if taken == TAKEN {
        let (mut left, mut any) = (0, false);
        for digit in digits {
            left += 1;
            any |= digit != b'0';
        }
        size = size * 10 + u128::from(any);
        scale = scale.saturating_sub(left).saturating_add(1);
    }
    if scale < 0 {
        // Zeros have to be added in front of the point.
        let zeros = u32::try_from(-scale).ok().filter(|&n| n <= DIGITS)?;
        let size = size.checked_mul(power(zeros)).filter(|&n| n < LIMIT)?;
        return signed(negative, size, 0);
    }
    // Far behind the point, nothing is left of so few digits.
    match u32::try_from(scale).ok().filter(|&n| n <= 2 * DIGITS + 3) {
        Some(scale) => fit(negative, Wide { high: 0, low: size }, scale),
        None => signed(false, 0, DIGITS),
    }
}

/// The number with the digits that a Float is shown with. Those that are too far behind the
/// point are rounded.
pub fn from_float(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    let text = format!("{:?}", value.abs());
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let exponent = exponent.parse().expect("Rust shows a whole number there");
    from_parts(value.is_sign_negative(), whole, fraction, exponent)
}

/// The same, or an error if there is none.
pub fn digits(value: f64) -> Result<Decimal, TrapKind> {
    from_float(value).ok_or(TrapKind::NotInJson { value })
}

/// The whole number that this is, if it is one and fits.
pub fn whole(a: Decimal) -> Option<i64> {
    let whole = to_int(a)?;
    compare(whole.into(), a).is_eq().then_some(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        parse(text).unwrap_or_else(|| panic!("not a Decimal: {text}"))
    }

    fn show(result: Option<Decimal>) -> String {
        result.map_or("none".to_string(), |d| d.to_string())
    }

    const MOST: &str = "9999999999999999999999999999999999";
    const LEAST: &str = "0.0000000000000000000000000000000001";

    /// A small deterministic random generator (xorshift).
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// Any number of digits is as likely as any other.
        fn decimal(&mut self) -> Decimal {
            let size = u128::from(self.next()) << 64 | u128::from(self.next());
            let size = size % power((self.next() % 35) as u32).max(1);
            let scale = (self.next() % 35) as u32;
            signed(self.next() & 1 == 0, size, scale).unwrap()
        }
    }

    #[test]
    fn exact_results() {
        for (a, b, sum, difference, product) in [
            ("0.1", "0.2", "0.3", "-0.1", "0.02"),
            ("19.90", "5", "24.90", "14.90", "99.50"),
            ("-1.5", "1.50", "0.00", "-3.00", "-2.250"),
            ("0", "-2", "-2", "2", "0"),
        ] {
            let (a, b) = (d(a), d(b));
            assert_eq!(show(add(a, b)), sum);
            assert_eq!(show(sub(a, b)), difference);
            assert_eq!(show(mul(a, b)), product);
        }
    }

    #[test]
    fn division_and_remainder() {
        for (a, b, quotient, remainder) in [
            ("10", "4", "2.5", "2"),
            ("10.00", "4", "2.50", "2.00"),
            ("1", "0.5", "2", "0.0"),
            ("100", "3", "33.33333333333333333333333333333333", "1"),
            ("2", "3", "0.6666666666666666666666666666666667", "2"),
            ("-7.5", "2", "-3.75", "-1.5"),
            ("7.5", "-2", "-3.75", "1.5"),
            ("0.00", "7", "0.00", "0.00"),
            ("100", "10", "10", "0"),
            (MOST, "1", MOST, "0"),
            (MOST, LEAST, "none", "0.0000000000000000000000000000000000"),
            (LEAST, MOST, "0.0000000000000000000000000000000000", LEAST),
            (MOST, "0.7", "none", "0.2"),
        ] {
            assert_eq!(show(div(d(a), d(b))), quotient, "{a} / {b}");
            assert_eq!(show(rem(d(a), d(b))), remainder, "{a} % {b}");
        }
    }

    #[test]
    fn too_many_digits_are_rounded() {
        let half = "0.5";
        assert_eq!(show(add(d(MOST), d("1"))), "none");
        assert_eq!(show(add(d(MOST), d("0.4"))), MOST);
        assert_eq!(show(add(d(MOST), d(half))), "none");
        let odd = "1000000000000000000000000000000001";
        let even = "1000000000000000000000000000000002";
        assert_eq!(show(add(d(odd), d(half))), even);
        assert_eq!(show(add(d(even), d(half))), even);
        assert_eq!(show(mul(d(LEAST), d(half))), show(sub(d(LEAST), d(LEAST))));
        assert_eq!(show(mul(d(MOST), d(MOST))), "none");
        // Rounding up gives a digit more, which is then a zero to leave out.
        let nines = "9.999999999999999999999999999999999";
        let ten = "10.00000000000000000000000000000000";
        assert_eq!(
            show(add(d(nines), d("0.0000000000000000000000000000000009"))),
            ten
        );
    }

    #[test]
    fn rounding() {
        use Rounding::*;
        for (text, places, nearest, even, down) in [
            ("2.5", 0, "3", "2", "2"),
            ("3.5", 0, "4", "4", "3"),
            ("-2.5", 0, "-3", "-2", "-2"),
            ("0.125", 2, "0.13", "0.12", "0.12"),
            ("0.1251", 2, "0.13", "0.13", "0.12"),
            ("1.994", 2, "1.99", "1.99", "1.99"),
            ("9.999", 2, "10.00", "10.00", "9.99"),
            ("5", 2, "5.00", "5.00", "5.00"),
            ("-0.4", 0, "0", "0", "0"),
        ] {
            for (how, expected) in [(Nearest, nearest), (Even, even), (Down, down)] {
                assert_eq!(
                    show(round(d(text), places, how)),
                    expected,
                    "{text} {how:?}"
                );
            }
        }
        assert_eq!(round(d(MOST), 1, Nearest), None);
    }

    #[test]
    fn conversions() {
        assert_eq!(to_int(d("-3.99")), Some(-3));
        assert_eq!(to_int(d("9223372036854775807.9")), Some(i64::MAX));
        assert_eq!(to_int(d("9223372036854775808")), None);
        for text in ["0.1", "-19.99", "123456789012345678.901", MOST, LEAST] {
            assert_eq!(to_float(d(text)), text.parse::<f64>().unwrap(), "{text}");
        }
        for text in [
            "", "-", ".5", "5.", "+1", "1e3", " 1", "1.2.3", "--1", "1_0",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
        assert_eq!(parse("10000000000000000000000000000000000"), None);
        assert_eq!(show(parse("-0.00")), "0.00");
        assert_eq!(show(parse("007.50")), "7.50");
    }

    /// Results have to agree with each other, whether they take the short way or
    /// need 256 bits.
    #[test]
    fn random_numbers_follow_the_rules_of_arithmetic() {
        let mut random = Random(0xdec1);
        let mut wide = 0;
        for _ in 0..100_000 {
            let (a, b) = (random.decimal(), random.decimal());
            let context = format!("{a} and {b}");
            wide += usize::from(aligned(a, b).is_none());
            assert_eq!(add(a, b), add(b, a), "{context}");
            assert_eq!(mul(a, b), mul(b, a), "{context}");
            assert_eq!(compare(a, b), compare(b, a).reverse(), "{context}");
            assert_eq!(parse(&a.to_string()), Some(a));
            let difference = sub(a, b).map(|d| d.coefficient().signum());
            if difference.is_some_and(|sign| sign != 0) {
                assert_eq!(difference, Some(compare(a, b) as i128), "{context}");
            }
            if b.coefficient() == 0 {
                continue;
            }
            let rest = rem(a, b).unwrap();
            let size = |n: Decimal| if n.coefficient() < 0 { neg(n) } else { n };
            assert!(compare(size(rest), size(b)).is_lt(), "{context}");
            // Taking away the remainder makes it divisible, where that is exact.
            if let (Some((x, y, _)), Some((r, ..))) = (aligned(a, b), aligned(rest, b)) {
                assert!((x - r) % y == 0, "{context}");
            }
            // Going back gives the same number, up to the last digit of 34.
            if let Some(quotient) = div(a, b)
                && quotient.coefficient().unsigned_abs() >= power(DIGITS - 1)
                && let Some(back) = mul(quotient, b)
                && a.coefficient().unsigned_abs() >= power(20)
                && back.coefficient().unsigned_abs() >= power(20)
            {
                let off = (to_float(back) / to_float(a) - 1.0).abs();
                assert!(off < 1e-14, "{context}: {quotient}, {back}");
            }
        }
        assert!(wide > 1_000, "only {wide} needed 256 bits");
    }

    /// Compares long division with taking away one bit at a time.
    #[test]
    fn long_division_is_right() {
        let mut random = Random(0xd1f1de);
        let mut any = || {
            let n = u128::from(random.next()) << 64 | u128::from(random.next());
            // Runs of ones and zeros are where a guess can be wrong.
            match random.next() % 4 {
                0 => n >> (random.next() % 128),
                1 => u128::MAX << (random.next() % 128),
                2 => u128::MAX >> (random.next() % 128),
                _ => n,
            }
        };
        for _ in 0..20_000 {
            let by = any().max(1);
            let number = Wide {
                high: any() % by,
                low: any(),
            };
            let (mut whole, mut rest) = (0_u128, number.high);
            for bit in (0..128).rev() {
                let carry = rest >> 127 == 1;
                rest = rest << 1 | number.low >> bit & 1;
                whole <<= 1;
                if carry || rest >= by {
                    rest = rest.wrapping_sub(by);
                    whole |= 1;
                }
            }
            assert_eq!(number.divide(by), (whole, rest), "{number:?} / {by}");
            let back = Wide::product(whole, by).plus(Wide { high: 0, low: rest });
            assert_eq!(back, number);
        }
    }
}
