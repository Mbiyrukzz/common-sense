//! Decimals. In C, each of them is the two Ints that `cns_bytecode::Decimal` consists of.

use cns_bytecode::Decimal;
use cns_vm::decimal::{self, Rounding};
use cns_vm::text::MakeText;
use cns_vm::{TrapKind, append_float32};

use crate::objects::{New, Str, Text, for_c};
use crate::or_stop;

/// Writes a Decimal, or stops the program if it has too many digits.
fn give(value: Option<Decimal>, high: &mut i64, low: &mut i64) {
    [*high, *low] = or_stop(decimal::fitting(value)).words();
}

/// Stops the program if this would divide by 0.
fn divisor(high: i64, low: i64) -> Decimal {
    or_stop(decimal::divisor(Decimal::from_words([high, low])))
}

fn round(value: [i64; 2], places: i64, how: Rounding, high: &mut i64, low: &mut i64) {
    let rounded = decimal::round_to(Decimal::from_words(value), places, how);
    [*high, *low] = or_stop(rounded).words();
}

for_c! {
    fn cns_parse_decimal(text: Str, is_none: &mut i64, high: &mut i64, low: &mut i64) {
        let found = decimal::parse(text.str());
        *is_none = found.is_none().into();
        if let Some(found) = found {
            [*high, *low] = found.words();
        }
    }

    fn cns_decimal_add(a: i64, b: i64, c: i64, d: i64, high: &mut i64, low: &mut i64) {
        let sum = decimal::add(Decimal::from_words([a, b]), Decimal::from_words([c, d]));
        give(sum, high, low);
    }

    fn cns_decimal_sub(a: i64, b: i64, c: i64, d: i64, high: &mut i64, low: &mut i64) {
        let rest = decimal::sub(Decimal::from_words([a, b]), Decimal::from_words([c, d]));
        give(rest, high, low);
    }

    fn cns_decimal_mul(a: i64, b: i64, c: i64, d: i64, high: &mut i64, low: &mut i64) {
        let product = decimal::mul(Decimal::from_words([a, b]), Decimal::from_words([c, d]));
        give(product, high, low);
    }

    fn cns_decimal_div(a: i64, b: i64, c: i64, d: i64, high: &mut i64, low: &mut i64) {
        give(decimal::div(Decimal::from_words([a, b]), divisor(c, d)), high, low);
    }

    fn cns_decimal_rem(a: i64, b: i64, c: i64, d: i64, high: &mut i64, low: &mut i64) {
        give(decimal::rem(Decimal::from_words([a, b]), divisor(c, d)), high, low);
    }

    fn cns_decimal_neg(a: i64, b: i64, high: &mut i64, low: &mut i64) {
        give(Some(decimal::neg(Decimal::from_words([a, b]))), high, low);
    }

    fn cns_decimal_eq(a: i64, b: i64, c: i64, d: i64) -> bool {
        decimal::compare(Decimal::from_words([a, b]), Decimal::from_words([c, d])).is_eq()
    }

    fn cns_decimal_lt(a: i64, b: i64, c: i64, d: i64) -> bool {
        decimal::compare(Decimal::from_words([a, b]), Decimal::from_words([c, d])).is_lt()
    }

    fn cns_decimal_le(a: i64, b: i64, c: i64, d: i64) -> bool {
        decimal::compare(Decimal::from_words([a, b]), Decimal::from_words([c, d])).is_le()
    }

    fn cns_decimal_to_string(a: i64, b: i64) -> *mut Text {
        or_stop(New.copy(&Decimal::from_words([a, b]).to_string()))
    }

    fn cns_decimal_to_int(a: i64, b: i64) -> i64 {
        let whole = decimal::to_int(Decimal::from_words([a, b]));
        or_stop(whole.ok_or(TrapKind::NotAnInt))
    }

    fn cns_decimal_to_float(a: i64, b: i64) -> f64 {
        decimal::to_float(Decimal::from_words([a, b]))
    }

    fn cns_int_to_decimal(value: i64, high: &mut i64, low: &mut i64) {
        give(Some(value.into()), high, low);
    }

    fn cns_u_int_to_decimal(value: i64, high: &mut i64, low: &mut i64) {
        give(Some((value as u64).into()), high, low);
    }

    fn cns_u_int_to_string(value: i64) -> *mut Text {
        or_stop(New.copy(&(value as u64).to_string()))
    }

    fn cns_float32_to_string(value: f64) -> *mut Text {
        let mut text = String::new();
        append_float32(value, &mut text);
        or_stop(New.copy(&text))
    }

    fn cns_float_digits(value: f64, high: &mut i64, low: &mut i64) {
        [*high, *low] = or_stop(decimal::digits(value)).words();
    }

    fn cns_part_of_list(len: i64, start: i64, end: i64) -> i64 {
        or_stop(cns_vm::part_of_list(len, start, end))
    }

    fn cns_decimal_round(a: i64, b: i64, places: i64, high: &mut i64, low: &mut i64) {
        round([a, b], places, Rounding::Nearest, high, low);
    }

    fn cns_decimal_round_even(a: i64, b: i64, places: i64, high: &mut i64, low: &mut i64) {
        round([a, b], places, Rounding::Even, high, low);
    }

    fn cns_decimal_round_down(a: i64, b: i64, places: i64, high: &mut i64, low: &mut i64) {
        round([a, b], places, Rounding::Down, high, low);
    }
}
