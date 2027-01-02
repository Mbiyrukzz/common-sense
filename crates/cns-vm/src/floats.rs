//! What a Float can do besides `+`, `-`, `*` and `/`.
//!
//! The library of one system gives other last digits than that of another one. So all of this comes from a library in Rust, and a
//! program calculates the same everywhere: in the VM, in a constant, in tests, and as a native program on each system.

use cns_bytecode::Native;

/// The bits of a Float. Processors differ in which NaN they make, so all of them count as the same one.
#[inline]
pub fn bits(value: f64) -> i64 {
    match value.is_nan() {
        true => 0x7ff8_0000_0000_0000,
        false => value.to_bits() as i64,
    }
}

/// What one of these functions gives. Most of them do not need `b`.
#[inline]
pub fn calculate(func: Native, a: f64, b: f64) -> f64 {
    match func {
        Native::FloatAbs => a.abs(),
        // This one is exact up to the last digit on every processor, so it can be the one that is built in.
        Native::FloatSqrt => a.sqrt(),
        Native::FloatFloor => libm::floor(a),
        Native::FloatCeil => libm::ceil(a),
        Native::FloatRound => libm::round(a),
        // NaN if one of both is, and -0.0 is less than 0.0. Those of Rust leave the second open, and processors differ there.
        Native::FloatMin => libm::fminimum(a, b),
        Native::FloatMax => libm::fmaximum(a, b),
        Native::FloatExp => libm::exp(a),
        Native::FloatLn => libm::log(a),
        Native::FloatPow => libm::pow(a, b),
        Native::FloatSin => libm::sin(a),
        Native::FloatCos => libm::cos(a),
        Native::FloatTan => libm::tan(a),
        Native::FloatAsin => libm::asin(a),
        Native::FloatAcos => libm::acos(a),
        Native::FloatAtan => libm::atan(a),
        Native::FloatAtan2 => libm::atan2(a, b),
        _ => unreachable!("{func:?} is not one of these"),
    }
}
