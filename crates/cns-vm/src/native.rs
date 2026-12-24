//! Calls to the functions that are part of the VM.
//!
//! What a function gives is measured before it is made, so that a program
//! cannot use more memory than it may, not even for a moment.

use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Decimal, Files, Function, Native, Reg};

use crate::calendar::{self, Day};
use crate::decimal::{self, Rounding};
use crate::heap::{List, Meter, Object, Slot, Text, object};
use crate::json::{self, Json};
use crate::word::Word;
use crate::{Clock, TrapKind, text};

type Result<T> = std::result::Result<T, TrapKind>;

/// What native functions can use: the memory for new strings, and the clock.
pub struct Room<'a> {
    pub meter: &'a Rc<Meter>,
    /// The longest string, in bytes.
    pub max: usize,
    pub clock: &'a dyn Clock,
}

impl Room<'_> {
    /// A new string of `size` bytes, which `make` returns.
    pub fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Slot> {
        if size > self.max {
            return Err(TrapKind::StringTooLong);
        }
        self.meter.check(size)?;
        let text = make();
        debug_assert_eq!(text.len(), size);
        Ok(Object::Text(Text::new(text, self.meter)?).into())
    }

    pub fn copy(&self, text: &str) -> Result<Slot> {
        self.text(text.len(), || text.to_string())
    }

    pub fn list<'t>(&self, texts: impl Iterator<Item = &'t str>) -> Result<Slot> {
        let width = Files {
            words: 0,
            objects: 1,
        };
        let mut list = List::new(width, self.meter)?;
        for text in texts {
            list.push_object(self.copy(text)?)?;
        }
        Ok(Object::List(list).into())
    }
}

/// The arguments, by their position in the signature, and where the results go.
struct Registers<'a> {
    args: &'a [Reg],
    results: &'a [Reg],
    words: &'a mut [Word],
    objects: &'a mut [Slot],
}

impl Registers<'_> {
    fn int(&self, i: usize) -> i64 {
        self.words[self.args[i].w()].int()
    }

    fn decimal(&self, i: usize) -> Decimal {
        Decimal::from_words([self.int(i), self.int(i + 1)])
    }

    fn slot(&self, i: usize) -> &Slot {
        &self.objects[self.args[i].o()]
    }

    fn text(&self, i: usize) -> &Text {
        object(self.slot(i)).text()
    }

    fn str(&self, i: usize) -> &str {
        self.text(i).str()
    }

    /// `part` of the string in an argument. If that is all of it, they share it.
    fn part(&self, i: usize, part: &str, room: &Room) -> Result<Slot> {
        match part.len() == self.str(i).len() {
            true => Ok(self.slot(i).clone()),
            false => room.copy(part),
        }
    }

    /// A Json, which comes before all other arguments of its kind.
    fn json(&self) -> Json {
        Json {
            words: std::array::from_fn(|i| self.words[self.args[i].w()]),
            objects: std::array::from_fn(|i| self.slot(4 + i).clone()),
        }
    }

    /// Writes an Option or Result, with this in the place for a Json.
    fn give_json(&mut self, variant: i64, json: Json) -> Result<()> {
        self.words[self.results[0].w()] = variant.into();
        for (reg, word) in self.results[1..].iter().zip(json.words) {
            self.words[reg.w()] = word;
        }
        for (reg, object) in self.results[5..].iter().zip(json.objects) {
            self.objects[reg.o()] = object;
        }
        Ok(())
    }

    /// Writes an Option of what is in an argument, if there is a Json of this
    /// `variant`. Otherwise the argument is empty, as an Option should be.
    fn give_part(&mut self, variant: i64) -> Result<()> {
        let part = self.slot(4 + (variant - json::STRING) as usize).clone();
        self.words[self.results[0].w()] = i64::from(self.int(0) != variant).into();
        self.objects[self.results[1].o()] = part;
        Ok(())
    }

    fn give(&mut self, word: impl Into<Word>) -> Result<()> {
        self.words[self.results[0].w()] = word.into();
        Ok(())
    }

    fn give_object(&mut self, object: Slot) -> Result<()> {
        self.objects[self.results[0].o()] = object;
        Ok(())
    }

    /// `None` if there are too many digits.
    fn give_decimal(&mut self, value: Option<Decimal>) -> Result<()> {
        let words = value.ok_or(TrapKind::DecimalOverflow)?.words();
        for (reg, word) in self.results.iter().zip(words) {
            self.words[reg.w()] = word.into();
        }
        Ok(())
    }

    /// Writes an Option. `zero` fills the place of a value that is missing.
    fn give_option<const N: usize>(
        &mut self,
        value: Option<[impl Into<Word>; N]>,
        zero: impl Into<Word> + Copy,
    ) -> Result<()> {
        self.words[self.results[0].w()] = i64::from(value.is_none()).into();
        let words = match value {
            Some(words) => words.map(Into::into),
            None => [zero.into(); N],
        };
        for (reg, word) in self.results[1..].iter().zip(words) {
            self.words[reg.w()] = word;
        }
        Ok(())
    }
}

/// Calls a native function: takes the arguments from the registers that `args`
/// lists, and puts what it gives in those of `results`. `caller` has the lists.
#[inline(never)]
pub fn call(
    func: Native,
    args: ArgsIdx,
    results: ArgsIdx,
    caller: &Function,
    words: &mut [Word],
    objects: &mut [Slot],
    room: Room,
) -> Result<()> {
    let mut regs = Registers {
        args: &caller.args[args.idx()..][..func.params().len()],
        results: &caller.args[results.idx()..][..func.results().len()],
        words,
        objects,
    };
    let room = &room;
    let decimals = |regs: &Registers| (regs.decimal(0), regs.decimal(2));
    let order = |regs: &Registers| decimal::compare(regs.decimal(0), regs.decimal(2));
    match func {
        Native::Length => regs.give(regs.text(0).len() as i64),
        Native::Contains => regs.give(regs.str(0).contains(regs.str(1))),
        Native::StartsWith => regs.give(regs.str(0).starts_with(regs.str(1))),
        Native::EndsWith => regs.give(regs.str(0).ends_with(regs.str(1))),
        Native::Find => {
            let all = regs.text(0);
            let at = all.str().find(regs.str(1));
            regs.give_option(at.map(|at| [all.position(at) as i64]), 0)
        }
        Native::Slice => {
            let part = text::slice(regs.text(2), regs.int(0), regs.int(1))?;
            regs.give_object(regs.part(2, part, room)?)
        }
        Native::Trim => regs.give_object(regs.part(0, regs.str(0).trim(), room)?),
        Native::ToUpper => regs.give_object(text::upper(regs.text(0), room)?),
        Native::ToLower => regs.give_object(text::lower(regs.text(0), room)?),
        Native::Replace => {
            let new = text::replace(regs.str(0), regs.str(1), regs.str(2), room)?;
            regs.give_object(new.unwrap_or_else(|| regs.slot(0).clone()))
        }
        Native::Split => regs.give_object(text::split(regs.str(0), regs.str(1), room)?),
        Native::Chars => regs.give_object(text::chars(regs.str(0), room)?),
        Native::Join => regs.give_object(text::join(object(regs.slot(0)), regs.str(1), room)?),
        Native::ParseInt => regs.give_option(text::parse_int(regs.str(0)).map(|n| [n]), 0),
        Native::ParseFloat => regs.give_option(text::parse_float(regs.str(0)).map(|x| [x]), 0.0),
        Native::ParseDecimal => {
            regs.give_option(decimal::parse(regs.str(0)).map(Decimal::words), 0)
        }

        Native::DecimalAdd => {
            let (a, b) = decimals(&regs);
            regs.give_decimal(decimal::add(a, b))
        }
        Native::DecimalSub => {
            let (a, b) = decimals(&regs);
            regs.give_decimal(decimal::sub(a, b))
        }
        Native::DecimalMul => {
            let (a, b) = decimals(&regs);
            regs.give_decimal(decimal::mul(a, b))
        }
        Native::DecimalDiv | Native::DecimalRem => {
            let (a, b) = decimals(&regs);
            if b.coefficient() == 0 {
                return Err(TrapKind::DivideByZero);
            }
            regs.give_decimal(match func {
                Native::DecimalDiv => decimal::div(a, b),
                _ => decimal::rem(a, b),
            })
        }
        Native::DecimalNeg => regs.give_decimal(Some(decimal::neg(regs.decimal(0)))),
        Native::DecimalEq => regs.give(order(&regs).is_eq()),
        Native::DecimalLt => regs.give(order(&regs).is_lt()),
        Native::DecimalLe => regs.give(order(&regs).is_le()),
        Native::DecimalToString => regs.give_object(room.copy(&regs.decimal(0).to_string())?),
        Native::DecimalToInt => {
            let whole = decimal::to_int(regs.decimal(0));
            regs.give(whole.ok_or(TrapKind::NotAnInt)?)
        }
        Native::DecimalToFloat => regs.give(decimal::to_float(regs.decimal(0))),
        Native::IntToDecimal => regs.give_decimal(Some(regs.int(0).into())),
        Native::DecimalRound | Native::DecimalRoundEven | Native::DecimalRoundDown => {
            let places = regs.int(2);
            let known = u32::try_from(places).ok().filter(|&n| n <= Decimal::DIGITS);
            let known = known.ok_or(TrapKind::NoSuchPlaces { places })?;
            let how = match func {
                Native::DecimalRound => Rounding::Nearest,
                Native::DecimalRoundEven => Rounding::Even,
                _ => Rounding::Down,
            };
            regs.give_decimal(decimal::round(regs.decimal(0), known, how))
        }

        Native::ParseDate => regs.give_option(calendar::parse_date(regs.str(0)).map(|n| [n]), 0),
        Native::ParseTime => regs.give_option(calendar::parse_time(regs.str(0)).map(|n| [n]), 0),
        Native::NewDate => {
            let (year, month, day) = (regs.int(0), regs.int(1), regs.int(2));
            regs.give(calendar::new_date(year, month, day)?)
        }
        Native::DateYear => regs.give(Day::of(regs.int(0)).year),
        Native::DateMonth => regs.give(Day::of(regs.int(0)).month),
        Native::DateDay => regs.give(Day::of(regs.int(0)).day),
        Native::DateWeekday => regs.give(calendar::weekday(regs.int(0))),
        Native::DateAddDays => regs.give(calendar::add_days(regs.int(0), regs.int(1))?),
        Native::DateAddMonths => regs.give(calendar::add_months(regs.int(0), regs.int(1))?),
        Native::DateAddYears => regs.give(calendar::add_years(regs.int(0), regs.int(1))?),
        Native::DaysUntil => regs.give(calendar::days_until(regs.int(0), regs.int(1))),
        Native::DateStart => regs.give(calendar::start(regs.int(0))),
        Native::DateToString => regs.give_object(room.copy(&calendar::date_text(regs.int(0)))?),

        Native::Now => regs.give(calendar::from_clock(room.clock.now())),
        Native::TimeDate => regs.give(calendar::date_of(regs.int(0))),
        Native::TimeHour => regs.give(calendar::clock(regs.int(0))[0]),
        Native::TimeMinute => regs.give(calendar::clock(regs.int(0))[1]),
        Native::TimeSecond => regs.give(calendar::clock(regs.int(0))[2]),
        Native::TimeMicrosecond => regs.give(calendar::clock(regs.int(0))[3]),
        Native::TimeAdd => regs.give(calendar::add(regs.int(0), regs.int(1))?),
        Native::TimeSub => regs.give(calendar::subtract(regs.int(0), regs.int(1))?),
        Native::TimeDifference => regs.give(calendar::between(regs.int(0), regs.int(1))),
        Native::UnixToTime => regs.give(calendar::from_unix(regs.int(0))?),
        Native::TimeToUnix => regs.give(calendar::to_unix(regs.int(0))),
        Native::TimeToString => regs.give_object(room.copy(&calendar::time_text(regs.int(0)))?),
        Native::DurationToString => {
            regs.give_object(room.copy(&calendar::duration_text(regs.int(0)))?)
        }

        Native::ParseJson => match json::parse(regs.str(0), room)? {
            Ok(json) => regs.give_json(0, json),
            Err(message) => {
                let mut json = Json::null(room)?;
                json.objects[0] = room.copy(&message)?;
                regs.give_json(1, json)
            }
        },
        Native::JsonToString => regs.give_object(json::text(&regs.json(), room)?),
        Native::JsonGet => match json::get(regs.slot(6), regs.slot(7)) {
            Some(json) => regs.give_json(0, json),
            None => regs.give_json(1, Json::null(room)?),
        },
        Native::JsonBool => {
            let value = regs.words[regs.args[1].w()].bool();
            let found = regs.int(0) == json::BOOL;
            regs.give_option(found.then_some([value]), false)
        }
        Native::JsonInt | Native::JsonFloat | Native::JsonDecimal => {
            let found = regs.int(0) == json::NUMBER;
            let number = found.then(|| regs.decimal(2));
            match func {
                Native::JsonInt => {
                    let whole = number.and_then(decimal::whole);
                    regs.give_option(whole.map(|n| [n]), 0)
                }
                Native::JsonFloat => regs.give_option(number.map(|n| [decimal::to_float(n)]), 0.0),
                _ => regs.give_option(number.map(Decimal::words), 0),
            }
        }
        Native::JsonString => regs.give_part(json::STRING),
        Native::JsonArray => regs.give_part(json::ARRAY),
        Native::JsonObject => regs.give_part(json::OBJECT),
    }
}
