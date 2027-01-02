//! Calls to the functions that are part of the VM.
//!
//! What a function gives is measured before it is made, so that a program
//! cannot use more memory than it may, not even for a moment. The names of the files
//! in a folder are the exception.

use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Decimal, Files, Function, Native, Reg, Ty};

use crate::bytes::{self, MakeBytes};
use crate::calendar::{self, Day};
use crate::decimal::{self, Rounding};
use crate::disk::{read_bytes, read_text};
use crate::heap::{Blob, List, Meter, Object, SLOT, Slot, Text, object, part_of_list};
use crate::json;
use crate::memory::{Memory, form, moved, not_zero};
use crate::pack::Form;
use crate::text::{Counted, MakeList, MakeText};
use crate::values::{self, Json};
use crate::word::Word;
use crate::{Clock, Disk, FileError, Host, Limits, TrapKind, append_float32, floats, http, text};

type Result<T> = std::result::Result<T, TrapKind>;

/// An element that is one word.
const ONE_WORD: Files<usize> = Files {
    words: 1,
    objects: 0,
};

/// What native functions can use: the memory for new strings, and what is outside of
/// the VM.
pub struct Room<'a> {
    pub meter: &'a Rc<Meter>,
    pub memory: &'a Memory,
    /// The longest string, in bytes.
    pub max: usize,
    pub clock: &'a dyn Clock,
    pub disk: &'a dyn Disk,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub args: &'a [String],
}

impl<'a> Room<'a> {
    pub fn new<'o: 'a>(
        meter: &'a Rc<Meter>,
        memory: &'a Memory,
        limits: &Limits,
        host: &Host<'o>,
    ) -> Self {
        Room {
            meter,
            memory,
            max: limits.max_string,
            clock: host.clock,
            disk: host.disk,
            env: host.env,
            args: host.args,
        }
    }
}

impl MakeText for Room<'_> {
    type Text = Slot;

    fn longest(&self) -> usize {
        self.max
    }

    fn left(&self) -> usize {
        self.meter.left()
    }

    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Slot> {
        if size > self.max {
            return Err(TrapKind::StringTooLong);
        }
        self.meter.check(size)?;
        let text = make();
        debug_assert_eq!(text.len(), size);
        Ok(Object::Text(Text::new(text, self.meter)?).into())
    }

    fn copy(&self, text: &str) -> Result<Slot> {
        self.text(text.len(), || text.to_string())
    }
}

impl MakeList for Room<'_> {
    type List = Slot;

    fn list(&self, texts: impl Iterator<Item = impl AsRef<str>>) -> Result<Slot> {
        let width = Files {
            words: 0,
            objects: 1,
        };
        let mut list = List::new(width, self.meter)?;
        for text in texts {
            list.push_objects([self.copy(text.as_ref())?])?;
        }
        Ok(Object::List(list).into())
    }
}

impl MakeBytes for Room<'_> {
    type Bytes = Slot;

    fn bytes(&self, parts: &[&[u8]]) -> Result<Slot> {
        let sizes = parts.iter().map(|part| part.len());
        let size = sizes.fold(0, usize::saturating_add);
        if size > self.max {
            return Err(TrapKind::BytesTooLong);
        }
        self.meter.check(size)?;
        Ok(Object::Bytes(Blob::new(parts.concat(), self.meter)?).into())
    }
}

/// The arguments, by their position in the signature, and where the results go.
pub struct Registers<'a> {
    args: &'a [Reg],
    results: &'a [Reg],
    words: &'a mut [Word],
    objects: &'a mut [Slot],
}

impl<'a> Registers<'a> {
    /// `caller` has the lists of the registers for `args` and `results`.
    pub fn new(
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        caller: &'a Function,
        words: &'a mut [Word],
        objects: &'a mut [Slot],
    ) -> Self {
        Registers {
            args: &caller.args[args.idx()..][..func.params().len()],
            results: &caller.args[results.idx()..][..func.results().len()],
            words,
            objects,
        }
    }

    pub fn int(&self, i: usize) -> i64 {
        self.words[self.args[i].w()].int()
    }

    fn float(&self, i: usize) -> f64 {
        self.words[self.args[i].w()].float()
    }

    fn decimal(&self, i: usize) -> Decimal {
        Decimal::from_words([self.int(i), self.int(i + 1)])
    }

    pub fn slot(&self, i: usize) -> &Slot {
        &self.objects[self.args[i].o()]
    }

    fn counted(&self, i: usize) -> Counted<'_> {
        object(self.slot(i)).text().counted()
    }

    pub fn str(&self, i: usize) -> &str {
        object(self.slot(i)).str()
    }

    pub fn bytes(&self, i: usize) -> &[u8] {
        object(self.slot(i)).bytes()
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

    /// Writes an Option with a String.
    pub fn give_text(&mut self, value: Option<String>, room: &Room) -> Result<()> {
        let text = room.copy(value.as_deref().unwrap_or_default())?;
        self.give_all([i64::from(value.is_none())], [text]);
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

    /// Writes everything that the function gives.
    pub fn give_all<const W: usize, const O: usize>(
        &mut self,
        words: [impl Into<Word>; W],
        objects: [Slot; O],
    ) {
        debug_assert_eq!(self.results.len(), W + O);
        for (reg, word) in self.results.iter().zip(words) {
            self.words[reg.w()] = word.into();
        }
        for (reg, object) in self.results[W..].iter().zip(objects) {
            self.objects[reg.o()] = object;
        }
    }

    /// `None` if there are too many digits.
    fn give_decimal(&mut self, value: Option<Decimal>) -> Result<()> {
        let words = decimal::fitting(value)?.words();
        for (reg, word) in self.results.iter().zip(words) {
            self.words[reg.w()] = word.into();
        }
        Ok(())
    }

    /// Writes an Option. `zero` fills the place of a value that is missing.
    pub fn give_option<const N: usize>(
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

    /// Writes a Result with an object, or with what went wrong. `empty` fills the
    /// place of an object that is missing.
    fn give_from_disk(
        &mut self,
        found: std::result::Result<Slot, FileError>,
        empty: impl FnOnce() -> Result<Slot>,
        room: &Room,
    ) -> Result<()> {
        let (value, error) = match found {
            Ok(value) => (value, None),
            Err(error) => (empty()?, Some(error)),
        };
        self.objects[self.results[2].o()] = value;
        self.give_error(error, 1, 3, room)
    }

    /// Writes a Result with the size of a file.
    fn give_size(&mut self, size: std::result::Result<u64, FileError>, room: &Room) -> Result<()> {
        // Which variant of the error it is has the same place as the size.
        let size = size.map(|size| i64::try_from(size).unwrap_or(i64::MAX));
        self.give_error(size.as_ref().err().cloned(), 1, 2, room)?;
        if let Ok(size) = size {
            self.words[self.results[1].w()] = size.into();
        }
        Ok(())
    }

    /// Writes a Result with a Bool.
    fn give_whether(
        &mut self,
        found: std::result::Result<bool, FileError>,
        room: &Room,
    ) -> Result<()> {
        self.words[self.results[1].w()] = (*found.as_ref().unwrap_or(&false)).into();
        self.give_error(found.err(), 2, 3, room)
    }

    /// Writes whether a Result is an `Err`, and the parts of that at these places.
    fn give_error(
        &mut self,
        error: Option<FileError>,
        variant: usize,
        why: usize,
        room: &Room,
    ) -> Result<()> {
        let (kind, text) = error.as_ref().map_or((0, ""), FileError::parts);
        self.words[self.results[0].w()] = i64::from(error.is_some()).into();
        self.words[self.results[variant].w()] = kind.into();
        self.objects[self.results[why].o()] = room.copy(text)?;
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
    let mut regs = Registers::new(func, args, results, caller, words, objects);
    let room = &room;
    let decimals = |regs: &Registers| (regs.decimal(0), regs.decimal(2));
    let order = |regs: &Registers| decimal::compare(regs.decimal(0), regs.decimal(2));
    match func {
        Native::Length => regs.give(regs.counted(0).len as i64),
        Native::Contains => regs.give(regs.str(0).contains(regs.str(1))),
        Native::StartsWith => regs.give(regs.str(0).starts_with(regs.str(1))),
        Native::EndsWith => regs.give(regs.str(0).ends_with(regs.str(1))),
        Native::Find => {
            let at = text::find(regs.counted(0), regs.str(1));
            regs.give_option(at.map(|at| [at]), 0)
        }
        Native::Slice => {
            let part = text::slice(regs.counted(2), regs.int(0), regs.int(1))?;
            regs.give_object(regs.part(2, part, room)?)
        }
        Native::Trim => regs.give_object(regs.part(0, regs.str(0).trim(), room)?),
        Native::ToUpper => regs.give_object(text::upper(regs.counted(0), room)?),
        Native::ToLower => regs.give_object(text::lower(regs.counted(0), room)?),
        Native::Replace => {
            let new = text::replace(regs.str(0), regs.str(1), regs.str(2), room)?;
            regs.give_object(new.unwrap_or_else(|| regs.slot(0).clone()))
        }
        Native::Split => regs.give_object(text::split(regs.str(0), regs.str(1), room)?),
        Native::Chars => regs.give_object(text::chars(regs.str(0), room)?),
        Native::Join => {
            let texts = object(regs.slot(0)).objects().iter();
            let texts = texts.map(|slot| object(slot).str());
            regs.give_object(text::join(texts, regs.str(1), room)?)
        }
        Native::ParseInt => regs.give_option(text::parse_int(regs.str(0)).map(|n| [n]), 0),
        Native::ParseFloat => regs.give_option(text::parse_float(regs.str(0)).map(|x| [x]), 0.0),
        Native::ParseDecimal => {
            regs.give_option(decimal::parse(regs.str(0)).map(Decimal::words), 0)
        }

        Native::ByteCount => regs.give(regs.bytes(0).len() as i64),
        Native::ByteAt => regs.give(bytes::at(regs.bytes(1), regs.int(0))?),
        Native::BytesStartWith => regs.give(regs.bytes(0).starts_with(regs.bytes(1))),
        Native::BytesEndWith => regs.give(regs.bytes(0).ends_with(regs.bytes(1))),
        Native::FindBytes => {
            let at = bytes::find(regs.bytes(0), regs.bytes(1));
            regs.give_option(at.map(|at| [at]), 0)
        }
        Native::SliceBytes => {
            let all = regs.bytes(2);
            let part = bytes::slice(all, regs.int(0), regs.int(1))?;
            // If that is all of it, they share it.
            let part = match part.len() == all.len() {
                true => regs.slot(2).clone(),
                false => room.bytes(&[part])?,
            };
            regs.give_object(part)
        }
        Native::AddBytes => {
            let [first, second] = [0, 1].map(|i| regs.bytes(i));
            let all = match (first.is_empty(), second.is_empty()) {
                (_, true) => regs.slot(0).clone(),
                (true, _) => regs.slot(1).clone(),
                _ => room.bytes(&[first, second])?,
            };
            regs.give_object(all)
        }
        Native::StringToBytes => regs.give_object(room.bytes(&[regs.str(0).as_bytes()])?),
        Native::BytesToString => {
            let text = str::from_utf8(regs.bytes(0));
            let given = room.copy(text.unwrap_or_default())?;
            let missing = i64::from(text.is_err());
            regs.give_all([missing], [given]);
            Ok(())
        }
        Native::BytesToList => {
            let bytes = regs.bytes(0);
            room.meter.check(bytes.len().saturating_mul(SLOT))?;
            let mut list = List::new(ONE_WORD, room.meter)?;
            for &byte in bytes {
                list.push_parts([i64::from(byte).into()], [])?;
            }
            regs.give_object(Object::List(list).into())
        }
        Native::ListToBytes => {
            let numbers = object(regs.slot(0)).words();
            room.meter.check(numbers.len())?;
            let bytes: Vec<u8> = numbers.iter().map(|n| n.int() as u8).collect();
            regs.give_object(room.bytes(&[&bytes])?)
        }
        Native::PackNumbers => {
            let numbers = object(regs.slot(1)).words();
            let form = Form::read(regs.str(0));
            room.meter.check(form.size())?;
            let bytes = form.pack(numbers.iter().map(|n| n.int()));
            regs.give_object(room.bytes(&[&bytes])?)
        }
        Native::FloatToBits => regs.give(regs.float(0).to_bits() as i64),
        Native::FloatBits => regs.give(floats::bits(regs.float(0))),
        Native::FloatFromBits => regs.give(f64::from_bits(regs.int(0) as u64)),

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
            let b = decimal::divisor(b)?;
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
        Native::UIntToString => {
            let value = regs.int(0) as u64;
            regs.give_object(room.copy(&value.to_string())?)
        }
        Native::Float32ToString => {
            let mut text = String::new();
            append_float32(regs.float(0), &mut text);
            regs.give_object(room.copy(&text)?)
        }
        Native::UIntToDecimal => regs.give_decimal(Some((regs.int(0) as u64).into())),
        Native::IntToDecimal => regs.give_decimal(Some(regs.int(0).into())),
        Native::DecimalRound | Native::DecimalRoundEven | Native::DecimalRoundDown => {
            let how = match func {
                Native::DecimalRound => Rounding::Nearest,
                Native::DecimalRoundEven => Rounding::Even,
                _ => Rounding::Down,
            };
            let rounded = decimal::round_to(regs.decimal(0), regs.int(2), how)?;
            regs.give_decimal(Some(rounded))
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

        Native::ParseJson => match values::parse(regs.str(0), room)? {
            Ok(json) => regs.give_json(0, json),
            Err(message) => {
                let mut json = Json::null(room)?;
                json.objects[0] = room.copy(&message)?;
                regs.give_json(1, json)
            }
        },
        Native::JsonToString => regs.give_object(values::text(&regs.json(), room)?),
        Native::JsonGet => match values::get(regs.slot(6), regs.slot(7)) {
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

        Native::FloatDigits => {
            let digits = decimal::digits(regs.float(0))?;
            regs.give_decimal(Some(digits))
        }
        Native::FloatMin | Native::FloatMax | Native::FloatPow | Native::FloatAtan2 => {
            regs.give(floats::calculate(func, regs.float(0), regs.float(1)))
        }
        Native::FloatAbs
        | Native::FloatSqrt
        | Native::FloatFloor
        | Native::FloatCeil
        | Native::FloatRound
        | Native::FloatExp
        | Native::FloatLn
        | Native::FloatSin
        | Native::FloatCos
        | Native::FloatTan
        | Native::FloatAsin
        | Native::FloatAcos
        | Native::FloatAtan => regs.give(floats::calculate(func, regs.float(0), 0.0)),
        Native::PartOfList => regs.give(part_of_list(regs.int(0), regs.int(1), regs.int(2))?),

        Native::ReadFile => {
            let found = read_text(room.disk, regs.str(0), room)?;
            regs.give_from_disk(found, || room.copy(""), room)
        }
        Native::WriteFile => {
            let size = room.disk.write(regs.str(0), regs.str(1).as_bytes());
            regs.give_size(size, room)
        }
        Native::AppendFile => {
            let size = room.disk.append(regs.str(0), regs.str(1).as_bytes());
            regs.give_size(size, room)
        }
        Native::ReadBytes => {
            let found = read_bytes(room.disk, regs.str(0), room)?;
            regs.give_from_disk(found, || room.bytes(&[]), room)
        }
        Native::WriteBytes => {
            let size = room.disk.write(regs.str(0), regs.bytes(1));
            regs.give_size(size, room)
        }
        Native::AppendBytes => {
            let size = room.disk.append(regs.str(0), regs.bytes(1));
            regs.give_size(size, room)
        }
        Native::ListFolder => {
            let list = |names: Vec<String>| room.list(names.iter());
            let found = match room.disk.list(regs.str(0)) {
                Ok(names) => Ok(list(names)?),
                Err(error) => Err(error),
            };
            regs.give_from_disk(found, || list(Vec::new()), room)
        }
        Native::RemoveFile => {
            let was_there = room.disk.remove(regs.str(0));
            regs.give_whether(was_there, room)
        }
        Native::MakeFolder => {
            let is_new = room.disk.make_folder(regs.str(0));
            regs.give_whether(is_new, room)
        }
        Native::FileErrorToString => {
            let error = FileError::from_parts(regs.int(0), regs.str(1));
            regs.give_object(room.copy(&error.to_string())?)
        }

        Native::UrlEncode => {
            let text = regs.str(0);
            let encoded = room.text(http::encoded_size(text), || http::encode(text))?;
            regs.give_object(encoded)
        }
        Native::UrlFits => {
            let fits = http::fits(regs.str(0), regs.str(1), regs.str(2), regs.str(3))?;
            regs.give(fits)
        }
        Native::UrlParts => {
            room.meter.check(regs.str(0).len())?;
            regs.give_object(room.list(http::parts(regs.str(0)))?)
        }
        Native::UrlQuery => {
            room.meter.check(regs.str(0).len())?;
            regs.give_text(http::query(regs.str(0), regs.str(1)), room)
        }
        Native::InC => Err(TrapKind::InC(regs.str(0).to_string())),
        Native::InGodot => Err(TrapKind::InGodot(regs.str(0).to_string())),

        Native::CheckAddress => not_zero(regs.int(0)),
        Native::MoveAddress => regs.give(moved(regs.int(0), regs.int(1), regs.int(2))?),
        Native::LoadWhole => regs.give(room.memory.load(regs.int(0), form(regs.int(1), Ty::Int))?),
        Native::LoadFloat => {
            let bits = room
                .memory
                .load(regs.int(0), form(regs.int(1), Ty::Float))?;
            regs.give(f64::from_bits(bits as u64))
        }
        Native::StoreWhole => {
            let form = form(regs.int(1), Ty::Int);
            room.memory.store(regs.int(0), form, regs.int(2))
        }
        Native::StoreFloat => {
            let form = form(regs.int(1), Ty::Float);
            let bits = regs.float(2).to_bits() as i64;
            room.memory.store(regs.int(0), form, bits)
        }
        Native::CopyRaw => {
            let (from, to) = (regs.int(0), regs.int(1));
            room.memory.copy(from, to, regs.int(2), regs.int(3))
        }
        Native::RepeatRaw => room.memory.repeat(regs.int(0), regs.int(1), regs.int(2)),
        Native::AllocateRaw => regs.give(room.memory.allocate(regs.int(0), regs.int(1))?),
        Native::FreeRaw => room.memory.free(regs.int(0)),
        Native::LoadBytes => {
            let count = regs.int(1);
            let size = usize::try_from(count).map_err(|_| TrapKind::NoSuchCount { count })?;
            if size > room.max {
                return Err(TrapKind::BytesTooLong);
            }
            let bytes = room.memory.read(regs.int(0), size)?;
            regs.give_object(room.bytes(&[&bytes])?)
        }
        Native::StoreBytes => room.memory.write(regs.int(0), regs.bytes(1)),

        Native::GetVariable => regs.give_text((room.env)(regs.str(0)), room),
        Native::Arguments => regs.give_object(room.list(room.args.iter())?),
        Native::ReadLine
        | Native::Exit
        | Native::ExitWithError
        | Native::Listen
        | Native::NextRequest
        | Native::TakeRequest
        | Native::GiveResponse
        | Native::Exchange
        | Native::OpenDatabase
        | Native::ConnectDatabase
        | Native::OpenMemory
        | Native::AskDatabase
        | Native::BeginTransaction
        | Native::CommitTransaction
        | Native::FailTransaction
        | Native::WaitForLine
        | Native::ReadPort
        | Native::ReadPort16
        | Native::ReadPort32
        | Native::WritePort
        | Native::WritePort16
        | Native::WritePort32
        | Native::Halt
        | Native::NextAccess
        | Native::RaiseLine
        | Native::SetPrinter
        | Native::GetPrinter => unreachable!("the main loop hands these over"),
    }
}
