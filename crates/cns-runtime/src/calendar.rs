//! Dates, times and durations. In C, each of them is an Int, as in `cns_vm::calendar`.

use cns_vm::calendar::{self, Day};
use cns_vm::text::MakeText;

use crate::clock::with_clock;
use crate::objects::{New, Str, Text, for_c};
use crate::or_stop;
use crate::text::give_option;

fn text(text: &str) -> *mut Text {
    or_stop(New.copy(text))
}

for_c! {
    fn cns_parse_date(text: Str, is_none: &mut i64, date: &mut i64) {
        give_option(calendar::parse_date(text.str()), is_none, date);
    }

    fn cns_parse_time(text: Str, is_none: &mut i64, time: &mut i64) {
        give_option(calendar::parse_time(text.str()), is_none, time);
    }

    fn cns_new_date(year: i64, month: i64, day: i64) -> i64 {
        or_stop(calendar::new_date(year, month, day))
    }

    fn cns_date_year(date: i64) -> i64 {
        Day::of(date).year
    }

    fn cns_date_month(date: i64) -> i64 {
        Day::of(date).month
    }

    fn cns_date_day(date: i64) -> i64 {
        Day::of(date).day
    }

    fn cns_date_weekday(date: i64) -> i64 {
        calendar::weekday(date)
    }

    fn cns_date_add_days(date: i64, days: i64) -> i64 {
        or_stop(calendar::add_days(date, days))
    }

    fn cns_date_add_months(date: i64, months: i64) -> i64 {
        or_stop(calendar::add_months(date, months))
    }

    fn cns_date_add_years(date: i64, years: i64) -> i64 {
        or_stop(calendar::add_years(date, years))
    }

    fn cns_days_until(date: i64, other: i64) -> i64 {
        calendar::days_until(date, other)
    }

    fn cns_date_start(date: i64) -> i64 {
        calendar::start(date)
    }

    fn cns_date_to_string(date: i64) -> *mut Text {
        text(&calendar::date_text(date))
    }

    fn cns_now() -> i64 {
        calendar::from_clock(with_clock(|clock| clock.now()))
    }

    fn cns_time_date(time: i64) -> i64 {
        calendar::date_of(time)
    }

    fn cns_time_hour(time: i64) -> i64 {
        calendar::clock(time)[0]
    }

    fn cns_time_minute(time: i64) -> i64 {
        calendar::clock(time)[1]
    }

    fn cns_time_second(time: i64) -> i64 {
        calendar::clock(time)[2]
    }

    fn cns_time_microsecond(time: i64) -> i64 {
        calendar::clock(time)[3]
    }

    fn cns_time_add(time: i64, duration: i64) -> i64 {
        or_stop(calendar::add(time, duration))
    }

    fn cns_time_sub(time: i64, duration: i64) -> i64 {
        or_stop(calendar::subtract(time, duration))
    }

    fn cns_time_difference(end: i64, start: i64) -> i64 {
        calendar::between(end, start)
    }

    fn cns_unix_to_time(seconds: i64) -> i64 {
        or_stop(calendar::from_unix(seconds))
    }

    fn cns_time_to_unix(time: i64) -> i64 {
        calendar::to_unix(time)
    }

    fn cns_time_to_string(time: i64) -> *mut Text {
        text(&calendar::time_text(time))
    }

    fn cns_duration_to_string(duration: i64) -> *mut Text {
        text(&calendar::duration_text(duration))
    }
}
