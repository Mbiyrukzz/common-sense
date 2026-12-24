//! Dates, times and durations.
//!
//! A Date is a number of days, a Time a number of microseconds, and both count
//! from the start of 1970 in UTC. A Duration is a number of microseconds. The
//! years go from 1 to 9999, which is what there is room for in the text form.
//!
//! Every function takes any number at all: one that stands for no Date or Time
//! counts as 0, as only bytecode that no compiler made can contain it.

use std::fmt::Write;

use crate::TrapKind;

type Result<T> = std::result::Result<T, TrapKind>;

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// 0001-01-01 and 9999-12-31.
const FIRST: i64 = -719_162;
const LAST: i64 = 2_932_896;

/// A day as people write it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day {
    pub year: i64,
    pub month: i64,
    pub day: i64,
}

impl Day {
    /// Works on years that start in March, so that a leap day comes last.
    pub fn of(date: i64) -> Day {
        // Days since 0000-03-01. The calendar repeats every 400 years.
        let days = known_date(date) + 719_468;
        let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        // From March on, months of 31 and 30 days alternate in groups of five.
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        Day {
            year: era * 400 + year + i64::from(month <= 2),
            month,
            day,
        }
    }

    /// Its Date, if there is such a day.
    pub fn date(self) -> Option<i64> {
        let Day { year, month, day } = self;
        let exists = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in(year, month)).contains(&day);
        if !exists {
            return None;
        }
        let year = year - i64::from(month <= 2);
        let (era, year) = (year.div_euclid(400), year.rem_euclid(400));
        let month = (month + 9) % 12;
        let day = (153 * month + 2) / 5 + day - 1 + 365 * year + year / 4 - year / 100;
        Some(era * 146_097 + day - 719_468)
    }
}

fn days_in(year: i64, month: i64) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn known_date(date: i64) -> i64 {
    in_date_range(date).unwrap_or(0)
}

fn known_time(time: i64) -> i64 {
    in_time_range(time).unwrap_or(0)
}

fn in_date_range(date: i64) -> Option<i64> {
    (FIRST..=LAST).contains(&date).then_some(date)
}

fn in_time_range(time: i64) -> Option<i64> {
    (FIRST * DAY..(LAST + 1) * DAY)
        .contains(&time)
        .then_some(time)
}

pub fn new_date(year: i64, month: i64, day: i64) -> Result<i64> {
    let date = Day { year, month, day }.date();
    date.ok_or(TrapKind::NoSuchDate { year, month, day })
}

/// From 1 for Monday up to 7 for Sunday.
pub fn weekday(date: i64) -> i64 {
    // 1970 started on a Thursday.
    (known_date(date) + 3).rem_euclid(7) + 1
}

pub fn add_days(date: i64, days: i64) -> Result<i64> {
    let date = known_date(date).checked_add(days);
    date.and_then(in_date_range).ok_or(TrapKind::OutOfCalendar)
}

/// The same day of another month, or its last one if it is shorter.
pub fn add_months(date: i64, months: i64) -> Result<i64> {
    let Day { year, month, day } = Day::of(date);
    let months = (year * 12 + month - 1).checked_add(months);
    let months = months.ok_or(TrapKind::OutOfCalendar)?;
    let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    let day = day.min(days_in(year, month));
    let date = Day { year, month, day }.date();
    date.ok_or(TrapKind::OutOfCalendar)
}

pub fn add_years(date: i64, years: i64) -> Result<i64> {
    let months = years.checked_mul(12).ok_or(TrapKind::OutOfCalendar)?;
    add_months(date, months)
}

pub fn days_until(date: i64, other: i64) -> i64 {
    known_date(other) - known_date(date)
}

/// The Time at which a day starts.
pub fn start(date: i64) -> i64 {
    known_date(date) * DAY
}

pub fn date_of(time: i64) -> i64 {
    known_time(time).div_euclid(DAY)
}

/// Hours, minutes, seconds and microseconds.
pub fn clock(time: i64) -> [i64; 4] {
    let time = known_time(time).rem_euclid(DAY);
    [
        time / HOUR,
        time % HOUR / MINUTE,
        time % MINUTE / SECOND,
        time % SECOND,
    ]
}

pub fn add(time: i64, duration: i64) -> Result<i64> {
    let time = known_time(time).checked_add(duration);
    time.and_then(in_time_range).ok_or(TrapKind::OutOfCalendar)
}

pub fn subtract(time: i64, duration: i64) -> Result<i64> {
    let time = known_time(time).checked_sub(duration);
    time.and_then(in_time_range).ok_or(TrapKind::OutOfCalendar)
}

/// The Duration from `start` until `end`.
pub fn between(end: i64, start: i64) -> i64 {
    known_time(end) - known_time(start)
}

/// The Time that is this many seconds after the start of 1970.
pub fn from_unix(seconds: i64) -> Result<i64> {
    let time = seconds.checked_mul(SECOND);
    time.and_then(in_time_range).ok_or(TrapKind::OutOfCalendar)
}

pub fn to_unix(time: i64) -> i64 {
    known_time(time).div_euclid(SECOND)
}

/// What a clock shows, or the nearest Time that there is.
pub fn from_clock(time: i64) -> i64 {
    time.clamp(FIRST * DAY, (LAST + 1) * DAY - 1)
}

/// Such as `2026-12-24`.
pub fn date_text(date: i64) -> String {
    let Day { year, month, day } = Day::of(date);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Such as `2026-12-24T09:30:00Z`, with a fraction of 3 or 6 digits if there is
/// one.
pub fn time_text(time: i64) -> String {
    let [hour, minute, second, micros] = clock(time);
    let date = date_text(date_of(time));
    let fraction = match (micros, micros % 1_000) {
        (0, _) => String::new(),
        (_, 0) => format!(".{:03}", micros / 1_000),
        _ => format!(".{micros:06}"),
    };
    format!("{date}T{hour:02}:{minute:02}:{second:02}{fraction}Z")
}

/// As in the headers of HTTP: `Thu, 24 Dec 2026 09:30:00 GMT`.
pub fn http_time(time: i64) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let date = date_of(time);
    let Day { year, month, day } = Day::of(date);
    let [hour, minute, second, _] = clock(time);
    let weekday = DAYS[weekday(date) as usize - 1];
    let month = MONTHS[month as usize - 1];
    format!("{weekday}, {day:02} {month} {year:04} {hour:02}:{minute:02}:{second:02} GMT")
}

/// Such as `2d 1h 30m 0.25s`, without the parts that are 0.
pub fn duration_text(duration: i64) -> String {
    let mut left = duration.unsigned_abs();
    let mut text = String::new();
    for (unit, name) in [(DAY, 'd'), (HOUR, 'h'), (MINUTE, 'm')] {
        let unit = unit.unsigned_abs();
        if left >= unit {
            // Writing to a String cannot fail.
            let _ = write!(text, "{}{name} ", left / unit);
            left %= unit;
        }
    }
    if left > 0 || text.is_empty() {
        let unit = SECOND.unsigned_abs();
        let seconds = format!("{}.{:06}", left / unit, left % unit);
        text += seconds.trim_end_matches('0').trim_end_matches('.');
        text.push('s');
    }
    let sign = if duration < 0 { "-" } else { "" };
    format!("{sign}{}", text.trim_end())
}

/// Reads text such as `2026-12-24`.
pub fn parse_date(text: &str) -> Option<i64> {
    let mut rest = text.as_bytes();
    let date = take_date(&mut rest)?;
    rest.is_empty().then_some(date)
}

/// Reads text such as `2026-12-24T09:30:00.5+03:00`, as RFC 3339 describes it.
/// `Z` stands for UTC. Digits after the microseconds are left out.
pub fn parse_time(text: &str) -> Option<i64> {
    let rest = &mut text.as_bytes();
    let date = take_date(rest)?;
    take(rest, b"Tt")?;
    let hour = number(rest, 2, 23)?;
    take(rest, b":")?;
    let minute = number(rest, 2, 59)?;
    take(rest, b":")?;
    let second = number(rest, 2, 59)?;
    let mut time = date * DAY + hour * HOUR + minute * MINUTE + second * SECOND;
    if take(rest, b".").is_some() {
        let mut unit = SECOND;
        // At least one digit has to follow.
        time += take_digit(rest)? * unit / 10;
        while let Some(digit) = take_digit(rest) {
            unit /= 10;
            time += digit * unit / 10;
        }
    }
    let ahead = match take(rest, b"Zz+-")? {
        sign @ (b'+' | b'-') => {
            let hours = number(rest, 2, 23)?;
            take(rest, b":")?;
            let offset = hours * HOUR + number(rest, 2, 59)? * MINUTE;
            if sign == b'+' { offset } else { -offset }
        }
        _ => 0,
    };
    // Between the last year and the first, an offset can lead out of it.
    let time = in_time_range(time - ahead)?;
    rest.is_empty().then_some(time)
}

fn take_date(rest: &mut &[u8]) -> Option<i64> {
    let year = number(rest, 4, 9999)?;
    take(rest, b"-")?;
    let month = number(rest, 2, 12)?;
    take(rest, b"-")?;
    let day = number(rest, 2, 31)?;
    Day { year, month, day }.date()
}

/// Takes the next character if it is one of these.
fn take(rest: &mut &[u8], wanted: &[u8]) -> Option<u8> {
    let (&first, others) = rest.split_first()?;
    if !wanted.contains(&first) {
        return None;
    }
    *rest = others;
    Some(first)
}

fn take_digit(rest: &mut &[u8]) -> Option<i64> {
    take(rest, b"0123456789").map(|digit| i64::from(digit - b'0'))
}

/// Takes a number with exactly this many digits.
fn number(rest: &mut &[u8], digits: usize, max: i64) -> Option<i64> {
    let mut value = 0;
    for _ in 0..digits {
        value = value * 10 + take_digit(rest)?;
    }
    (value <= max).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_day_follows_the_one_before() {
        let mut expected = Day {
            year: 1,
            month: 1,
            day: 1,
        };
        for date in FIRST..=LAST {
            let day = Day::of(date);
            assert_eq!(day, expected);
            assert_eq!(day.date(), Some(date));
            expected.day += 1;
            if expected.day > days_in(day.year, day.month) {
                expected.day = 1;
                expected.month += 1;
            }
            if expected.month > 12 {
                expected.month = 1;
                expected.year += 1;
            }
        }
        assert_eq!(expected.year, 10_000);
        assert_eq!(date_text(0), "1970-01-01");
    }

    #[test]
    fn times_for_http() {
        let text = |time| http_time(parse_time(time).unwrap());
        assert_eq!(
            text("1970-01-01T00:00:00Z"),
            "Thu, 01 Jan 1970 00:00:00 GMT"
        );
        assert_eq!(
            text("1994-11-06T08:49:37.9Z"),
            "Sun, 06 Nov 1994 08:49:37 GMT"
        );
        assert_eq!(
            text("2026-12-28T23:59:59Z"),
            "Mon, 28 Dec 2026 23:59:59 GMT"
        );
    }

    #[test]
    fn any_number_can_be_used() {
        let odd = [i64::MIN, i64::MIN + 1, FIRST - 1, LAST + 1, i64::MAX];
        for a in odd {
            for b in odd.into_iter().chain([0, 1, -1]) {
                let _ = (new_date(a, b, a), add_days(a, b), add_days(b, a));
                let _ = (add_months(b, a), add_years(b, a), days_until(a, b));
                let _ = (add(b, a), subtract(b, a), between(a, b));
            }
            assert_eq!(date_text(a), "1970-01-01");
            let _ = (weekday(a), start(a), date_of(a), clock(a), from_unix(a));
            let _ = http_time(a);
            let _ = (to_unix(a), time_text(a), duration_text(a));
            assert_eq!(in_time_range(from_clock(a)), Some(from_clock(a)));
        }
        let longest = duration_text(i64::MIN);
        assert_eq!(longest, "-106751991d 4h 54.775808s");
    }

    #[test]
    fn text_reads_back() {
        for time in [
            0,
            -1,
            1,
            250_000,
            FIRST * DAY,
            (LAST + 1) * DAY - 1,
            1_798_104_600_000_000,
        ] {
            let text = time_text(time);
            assert_eq!(parse_time(&text), Some(time), "{text}");
        }
        assert_eq!(time_text(-1), "1969-12-31T23:59:59.999999Z");
        assert_eq!(time_text(250_000), "1970-01-01T00:00:00.250Z");
    }

    #[test]
    fn only_whole_dates_and_times_are_read() {
        for text in [
            "",
            "2026-12-2",
            "2026-12-240",
            "2026-02-29",
            "2026-13-01",
            "0000-01-01",
            "+026-12-24",
            "2026/12/24",
            "２026-12-24",
        ] {
            assert_eq!(parse_date(text), None, "{text}");
        }
        for text in [
            "2026-12-24",
            "2026-12-24T09:30:00",
            "2026-12-24 09:30:00Z",
            "2026-12-24T09:30Z",
            "2026-12-24T24:00:00Z",
            "2026-12-24T09:30:60Z",
            "2026-12-24T09:30:00.Z",
            "2026-12-24T09:30:00Z ",
            "2026-12-24T09:30:00+3:00",
            "2026-12-24T09:30:00+0300",
            "0001-01-01T00:00:00+00:01",
            "9999-12-31T23:59:59-00:01",
        ] {
            assert_eq!(parse_time(text), None, "{text}");
        }
        let same = parse_time("2026-12-24T06:30:00.123456Z");
        assert!(same.is_some());
        for text in [
            "2026-12-24T09:30:00.123456+03:00",
            "2026-12-24t01:00:00.1234569999999999999999-05:30",
        ] {
            assert_eq!(parse_time(text), same, "{text}");
        }
    }
}
