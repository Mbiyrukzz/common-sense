use std::fmt;

/// An exact decimal number: `coefficient` / 10^`scale`.
///
/// In bytecode this is two Ints, as `words` gives them. Zeros at the end count
/// for the text form, so 1.5 and 1.50 are different here, but equal in value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decimal {
    coefficient: i128,
    scale: u32,
}

impl Decimal {
    /// The most digits a Decimal can have, which is also how many of them can be
    /// behind the point.
    pub const DIGITS: u32 = 34;
    /// The first coefficient that has more digits.
    pub const LIMIT: u128 = 10_u128.pow(Self::DIGITS);

    const SCALE_BITS: u32 = 6;

    /// `None` if this has too many digits.
    pub const fn new(coefficient: i128, scale: u32) -> Option<Decimal> {
        match coefficient.unsigned_abs() < Self::LIMIT && scale <= Self::DIGITS {
            true => Some(Decimal { coefficient, scale }),
            false => None,
        }
    }

    pub const fn coefficient(self) -> i128 {
        self.coefficient
    }

    /// The number of digits behind the point.
    pub const fn scale(self) -> u32 {
        self.scale
    }

    /// The two Ints that stand for this in bytecode. Both are 0 for the number 0,
    /// and the first one is 0 or -1 for most others.
    pub const fn words(self) -> [i64; 2] {
        let all = self.coefficient << Self::SCALE_BITS | self.scale as i128;
        [(all >> 64) as i64, all as i64]
    }

    /// Nothing prevents bytecode from using any two Ints as a Decimal. Those that
    /// do not stand for one count as 0.
    pub const fn from_words([high, low]: [i64; 2]) -> Decimal {
        let all = (high as i128) << 64 | low as u64 as i128;
        let scale = all as u32 & ((1 << Self::SCALE_BITS) - 1);
        match Decimal::new(all >> Self::SCALE_BITS, scale) {
            Some(decimal) => decimal,
            None => Decimal {
                coefficient: 0,
                scale: 0,
            },
        }
    }
}

impl From<u64> for Decimal {
    fn from(n: u64) -> Decimal {
        Decimal {
            coefficient: n.into(),
            scale: 0,
        }
    }
}

impl From<i64> for Decimal {
    fn from(n: i64) -> Decimal {
        Decimal {
            coefficient: n.into(),
            scale: 0,
        }
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.coefficient < 0 {
            f.write_str("-")?;
        }
        let scale = self.scale as usize;
        // At least one digit goes before the point.
        let digits = format!("{:0>1$}", self.coefficient.unsigned_abs(), scale + 1);
        let (whole, fraction) = digits.split_at(digits.len() - scale);
        f.write_str(whole)?;
        match fraction {
            "" => Ok(()),
            _ => write!(f, ".{fraction}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_stand_for_the_same_number() {
        let most = Decimal::LIMIT as i128 - 1;
        for coefficient in [0, 1, -1, 1999, -1999, i64::MAX as i128, most, -most] {
            for scale in [0, 1, 2, 34] {
                let decimal = Decimal::new(coefficient, scale).unwrap();
                assert_eq!(Decimal::from_words(decimal.words()), decimal);
            }
        }
        assert_eq!(Decimal::default().words(), [0, 0]);
        assert_eq!(Decimal::new(1999, 2).unwrap().words()[0], 0);
        assert_eq!(Decimal::new(most + 1, 0), None);
        assert_eq!(Decimal::new(0, 35), None);
    }

    #[test]
    fn any_words_are_a_number() {
        for words in [[i64::MAX, 0], [i64::MIN, -1], [0, 63], [1 << 60, 5]] {
            assert_eq!(Decimal::from_words(words), Decimal::default());
        }
    }

    #[test]
    fn text_forms() {
        for (coefficient, scale, text) in [
            (0, 0, "0"),
            (0, 2, "0.00"),
            (5, 2, "0.05"),
            (-5, 1, "-0.5"),
            (1990, 2, "19.90"),
            (-12, 0, "-12"),
            (1, 34, "0.0000000000000000000000000000000001"),
        ] {
            let decimal = Decimal::new(coefficient, scale).unwrap();
            assert_eq!(decimal.to_string(), text);
        }
    }
}
