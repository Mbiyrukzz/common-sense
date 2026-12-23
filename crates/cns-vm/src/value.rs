use std::fmt::Write;
use std::rc::Rc;

use crate::heap::Object;

/// The contents of a register.
#[derive(Clone, Debug, Default)]
pub enum Value {
    /// Nothing. Verified code never reads this.
    #[default]
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    /// A string, list or map.
    Object(Rc<Object>),
}

#[cold]
#[inline(never)]
pub fn wrong_type(value: &Value) -> ! {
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

    /// Hands over the value. A list or map is moved out, so that its new owner
    /// can change it without making a copy.
    #[inline(always)]
    pub fn give(&mut self) -> Value {
        match self {
            Value::Object(object) if object.is_collection() => std::mem::take(self),
            other => other.clone(),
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
            Value::Object(_) => out.write_str(self.str()),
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
