use std::fmt::Write;
use std::rc::Rc;

/// The contents of a register.
#[derive(Clone, Debug)]
pub enum Value {
    /// Nothing yet. Verified code never reads this.
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    /// Strings never change, so copies share their text.
    Str(Rc<String>),
}

#[cold]
#[inline(never)]
fn wrong_type(value: &Value) -> ! {
    unreachable!("verified bytecode used {value:?} as another type")
}

impl Value {
    #[inline(always)]
    pub fn int(&self) -> i64 {
        match self {
            Value::Int(n) => *n,
            other => wrong_type(other),
        }
    }

    #[inline(always)]
    pub fn float(&self) -> f64 {
        match self {
            Value::Float(f) => *f,
            other => wrong_type(other),
        }
    }

    #[inline(always)]
    pub fn bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            other => wrong_type(other),
        }
    }

    #[inline(always)]
    pub fn str(&self) -> &str {
        match self {
            Value::Str(s) => s,
            other => wrong_type(other),
        }
    }

    /// Appends the text form used by `print` and string interpolation.
    pub fn append_to(&self, out: &mut String) {
        // Writing to a String cannot fail.
        let _ = match self {
            Value::Int(n) => write!(out, "{n}"),
            // Debug keeps the point in `1.0`, so Floats never look like Ints.
            Value::Float(f) => write!(out, "{f:?}"),
            Value::Bool(b) => write!(out, "{b}"),
            Value::Str(s) => out.write_str(s),
            Value::Empty => wrong_type(self),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_sixteen_bytes() {
        assert_eq!(size_of::<Value>(), 16);
    }
}
