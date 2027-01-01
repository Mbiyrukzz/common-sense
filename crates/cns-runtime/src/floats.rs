//! Calculations with Floats, for C. The VM has the same ones.

use cns_bytecode::Native;
use cns_vm::floats::calculate;

use crate::objects::for_c;

for_c! {
    fn cns_float_abs(a: f64) -> f64 {
        calculate(Native::FloatAbs, a, 0.0)
    }

    fn cns_float_sqrt(a: f64) -> f64 {
        calculate(Native::FloatSqrt, a, 0.0)
    }

    fn cns_float_floor(a: f64) -> f64 {
        calculate(Native::FloatFloor, a, 0.0)
    }

    fn cns_float_ceil(a: f64) -> f64 {
        calculate(Native::FloatCeil, a, 0.0)
    }

    fn cns_float_round(a: f64) -> f64 {
        calculate(Native::FloatRound, a, 0.0)
    }

    fn cns_float_exp(a: f64) -> f64 {
        calculate(Native::FloatExp, a, 0.0)
    }

    fn cns_float_ln(a: f64) -> f64 {
        calculate(Native::FloatLn, a, 0.0)
    }

    fn cns_float_sin(a: f64) -> f64 {
        calculate(Native::FloatSin, a, 0.0)
    }

    fn cns_float_cos(a: f64) -> f64 {
        calculate(Native::FloatCos, a, 0.0)
    }

    fn cns_float_tan(a: f64) -> f64 {
        calculate(Native::FloatTan, a, 0.0)
    }

    fn cns_float_asin(a: f64) -> f64 {
        calculate(Native::FloatAsin, a, 0.0)
    }

    fn cns_float_acos(a: f64) -> f64 {
        calculate(Native::FloatAcos, a, 0.0)
    }

    fn cns_float_atan(a: f64) -> f64 {
        calculate(Native::FloatAtan, a, 0.0)
    }

    fn cns_float_min(a: f64, b: f64) -> f64 {
        calculate(Native::FloatMin, a, b)
    }

    fn cns_float_max(a: f64, b: f64) -> f64 {
        calculate(Native::FloatMax, a, b)
    }

    fn cns_float_pow(a: f64, b: f64) -> f64 {
        calculate(Native::FloatPow, a, b)
    }

    fn cns_float_atan2(a: f64, b: f64) -> f64 {
        calculate(Native::FloatAtan2, a, b)
    }
}
