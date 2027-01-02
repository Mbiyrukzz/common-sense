//! What the built-in types that are plain values can do: their methods, the
//! functions that are called on the type, and arithmetic with times.

use std::f64::consts::PI;

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, PROGRAM, STD_BARE, Span};

use crate::check::{Checker, error};
use crate::effects::What;
use crate::hir::*;
use crate::names::closest;
use crate::raw;
use crate::types::{ENV, FILE, INPUT, Types};

/// How a function is used as a method, or on a type.
#[derive(Clone, Copy)]
pub struct Usage {
    does: Does,
    /// The types of the arguments, besides the value it is called on.
    params: &'static [Type],
    gives: Gives,
}

impl Usage {
    fn call(&self, name: &str) -> String {
        let args = if self.params.is_empty() { "" } else { "..." };
        format!("{name}({args})")
    }
}

#[derive(Clone, Copy)]
enum Does {
    Call(Native),
    /// Multiplies its only argument.
    Times(i64),
    /// Divides the value it is called on, dropping the fraction.
    Per(i64),
    /// Calculates with the lowest bits only.
    Around(BinOp),
    SwapBytes,
}

#[derive(Clone, Copy)]
enum Gives {
    Value(Type),
    /// An Option with this.
    Maybe(Type),
    /// A List of this.
    Many(Type),
    /// A Result: Json, or a String that says what is wrong.
    Read,
    MaybeJson,
    /// An Option with a List of Json.
    MaybeList,
    /// An Option with a Map from String to Json.
    MaybeMap,
    /// A Result: this, or a FileError.
    Tried(Type),
    /// The same with a List of this.
    TriedMany(Type),
}

type Known = (&'static str, Usage);

const fn method(name: &'static str, calls: Native, params: &'static [Type], gives: Gives) -> Known {
    let does = Does::Call(calls);
    let usage = Usage {
        does,
        params,
        gives,
    };
    (name, usage)
}

/// Makes a Duration of a number of these.
const fn unit(name: &'static str, microseconds: i64) -> Known {
    let usage = Usage {
        does: Does::Times(microseconds),
        params: &[Int],
        gives: Value(Duration),
    };
    (name, usage)
}

/// Says how many of these a Duration has.
const fn count(name: &'static str, microseconds: i64) -> Known {
    let usage = Usage {
        does: Does::Per(microseconds),
        params: &[],
        gives: Value(Int),
    };
    (name, usage)
}

const MILLISECOND: i64 = 1_000;
const SECOND: i64 = 1_000 * MILLISECOND;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

use Gives::{Many, Maybe, MaybeJson, MaybeList, MaybeMap, Read, Tried, TriedMany, Value};
use Type::{Bool, Bytes, Date, Decimal, Duration, Float, Int, String as Text, Time, Unit};

const BYTE: Type = Type::Small(Whole::UInt8);
/// Those of a Float.
const BITS: Type = Type::Small(Whole::UInt64);

/// The methods of a type of whole numbers.
macro_rules! around {
    ($ty:expr) => {
        &[
            (
                "wrapping_add",
                Usage {
                    does: Does::Around(BinOp::Add),
                    params: &[$ty],
                    gives: Value($ty),
                },
            ),
            (
                "wrapping_sub",
                Usage {
                    does: Does::Around(BinOp::Sub),
                    params: &[$ty],
                    gives: Value($ty),
                },
            ),
            (
                "wrapping_mul",
                Usage {
                    does: Does::Around(BinOp::Mul),
                    params: &[$ty],
                    gives: Value($ty),
                },
            ),
            (
                "swap_bytes",
                Usage {
                    does: Does::SwapBytes,
                    params: &[],
                    gives: Value($ty),
                },
            ),
        ]
    };
}

fn around(of: Whole) -> &'static [Known] {
    match of {
        Whole::Int => around!(Int),
        Whole::Int8 => around!(Type::Small(Whole::Int8)),
        Whole::Int16 => around!(Type::Small(Whole::Int16)),
        Whole::Int32 => around!(Type::Small(Whole::Int32)),
        Whole::UInt8 => around!(Type::Small(Whole::UInt8)),
        Whole::UInt16 => around!(Type::Small(Whole::UInt16)),
        Whole::UInt32 => around!(Type::Small(Whole::UInt32)),
        Whole::UInt64 => around!(Type::Small(Whole::UInt64)),
    }
}

const TEXT: &[Known] = &[
    method("len", Native::Length, &[], Value(Int)),
    method("contains", Native::Contains, &[Text], Value(Bool)),
    method("starts_with", Native::StartsWith, &[Text], Value(Bool)),
    method("ends_with", Native::EndsWith, &[Text], Value(Bool)),
    method("find", Native::Find, &[Text], Maybe(Int)),
    method("slice", Native::Slice, &[Int, Int], Value(Text)),
    method("split", Native::Split, &[Text], Many(Text)),
    method("chars", Native::Chars, &[], Many(Text)),
    method("trim", Native::Trim, &[], Value(Text)),
    method("to_upper", Native::ToUpper, &[], Value(Text)),
    method("to_lower", Native::ToLower, &[], Value(Text)),
    method("replace", Native::Replace, &[Text, Text], Value(Text)),
    method("parse_int", Native::ParseInt, &[], Maybe(Int)),
    method("parse_float", Native::ParseFloat, &[], Maybe(Float)),
    method("parse_decimal", Native::ParseDecimal, &[], Maybe(Decimal)),
    method("parse_date", Native::ParseDate, &[], Maybe(Date)),
    method("parse_time", Native::ParseTime, &[], Maybe(Time)),
    method("parse_json", Native::ParseJson, &[], Read),
    method("to_bytes", Native::StringToBytes, &[], Value(Bytes)),
];

const BYTES: &[Known] = &[
    method("len", Native::ByteCount, &[], Value(Int)),
    method("starts_with", Native::BytesStartWith, &[Bytes], Value(Bool)),
    method("ends_with", Native::BytesEndWith, &[Bytes], Value(Bool)),
    method("find", Native::FindBytes, &[Bytes], Maybe(Int)),
    method("slice", Native::SliceBytes, &[Int, Int], Value(Bytes)),
    method("to_text", Native::BytesToString, &[], Maybe(Text)),
    method("to_list", Native::BytesToList, &[], Many(BYTE)),
];

const FLOAT: &[Known] = &[
    method("abs", Native::FloatAbs, &[], Value(Float)),
    method("min", Native::FloatMin, &[Float], Value(Float)),
    method("max", Native::FloatMax, &[Float], Value(Float)),
    method("floor", Native::FloatFloor, &[], Value(Float)),
    method("ceil", Native::FloatCeil, &[], Value(Float)),
    method("round", Native::FloatRound, &[], Value(Float)),
    method("sqrt", Native::FloatSqrt, &[], Value(Float)),
    method("pow", Native::FloatPow, &[Float], Value(Float)),
    method("exp", Native::FloatExp, &[], Value(Float)),
    method("ln", Native::FloatLn, &[], Value(Float)),
    method("sin", Native::FloatSin, &[], Value(Float)),
    method("cos", Native::FloatCos, &[], Value(Float)),
    method("tan", Native::FloatTan, &[], Value(Float)),
    method("asin", Native::FloatAsin, &[], Value(Float)),
    method("acos", Native::FloatAcos, &[], Value(Float)),
    method("atan", Native::FloatAtan, &[], Value(Float)),
    method("atan2", Native::FloatAtan2, &[Float], Value(Float)),
    method("to_bits", Native::FloatBits, &[], Value(BITS)),
];

const ON_FLOAT: &[Known] = &[method(
    "from_bits",
    Native::FloatFromBits,
    &[BITS],
    Value(Float),
)];

const DECIMAL: &[Known] = &[
    method("round", Native::DecimalRound, &[Int], Value(Decimal)),
    method(
        "round_even",
        Native::DecimalRoundEven,
        &[Int],
        Value(Decimal),
    ),
    method(
        "round_down",
        Native::DecimalRoundDown,
        &[Int],
        Value(Decimal),
    ),
];

const DATE: &[Known] = &[
    method("year", Native::DateYear, &[], Value(Int)),
    method("month", Native::DateMonth, &[], Value(Int)),
    method("day", Native::DateDay, &[], Value(Int)),
    method("weekday", Native::DateWeekday, &[], Value(Int)),
    method("add_days", Native::DateAddDays, &[Int], Value(Date)),
    method("add_months", Native::DateAddMonths, &[Int], Value(Date)),
    method("add_years", Native::DateAddYears, &[Int], Value(Date)),
    method("days_until", Native::DaysUntil, &[Date], Value(Int)),
    method("start", Native::DateStart, &[], Value(Time)),
];

const TIME: &[Known] = &[
    method("date", Native::TimeDate, &[], Value(Date)),
    method("hour", Native::TimeHour, &[], Value(Int)),
    method("minute", Native::TimeMinute, &[], Value(Int)),
    method("second", Native::TimeSecond, &[], Value(Int)),
    method("microsecond", Native::TimeMicrosecond, &[], Value(Int)),
    method("to_unix", Native::TimeToUnix, &[], Value(Int)),
];

const DURATION: &[Known] = &[
    count("in_microseconds", 1),
    count("in_milliseconds", MILLISECOND),
    count("in_seconds", SECOND),
    count("in_minutes", MINUTE),
    count("in_hours", HOUR),
    count("in_days", DAY),
];

const JSON: &[Known] = &[
    method("get", Native::JsonGet, &[Text], MaybeJson),
    method("bool", Native::JsonBool, &[], Maybe(Bool)),
    method("int", Native::JsonInt, &[], Maybe(Int)),
    method("float", Native::JsonFloat, &[], Maybe(Float)),
    method("decimal", Native::JsonDecimal, &[], Maybe(Decimal)),
    method("string", Native::JsonString, &[], Maybe(Text)),
    method("array", Native::JsonArray, &[], MaybeList),
    method("object", Native::JsonObject, &[], MaybeMap),
];

/// The functions that are called on Date, as in `Date.new(2026, 12, 24)`.
const ON_DATE: &[Known] = &[method(
    "new",
    Native::NewDate,
    &[Int, Int, Int],
    Value(Date),
)];

const ON_TIME: &[Known] = &[
    method("now", Native::Now, &[], Value(Time)),
    method("from_unix", Native::UnixToTime, &[Int], Value(Time)),
];

const ON_DURATION: &[Known] = &[
    unit("microseconds", 1),
    unit("milliseconds", MILLISECOND),
    unit("seconds", SECOND),
    unit("minutes", MINUTE),
    unit("hours", HOUR),
    unit("days", DAY),
];

const ON_FILE: &[Known] = &[
    method("read", Native::ReadFile, &[Text], Tried(Text)),
    method("write", Native::WriteFile, &[Text, Text], Tried(Int)),
    method("append", Native::AppendFile, &[Text, Text], Tried(Int)),
    method("read_bytes", Native::ReadBytes, &[Text], Tried(Bytes)),
    method(
        "write_bytes",
        Native::WriteBytes,
        &[Text, Bytes],
        Tried(Int),
    ),
    method(
        "append_bytes",
        Native::AppendBytes,
        &[Text, Bytes],
        Tried(Int),
    ),
    method("list", Native::ListFolder, &[Text], TriedMany(Text)),
    method("remove", Native::RemoveFile, &[Text], Tried(Bool)),
    method("make_folder", Native::MakeFolder, &[Text], Tried(Bool)),
];

const ON_ENV: &[Known] = &[
    method("get", Native::GetVariable, &[Text], Maybe(Text)),
    method("args", Native::Arguments, &[], Many(Text)),
];

const ON_INPUT: &[Known] = &[method("line", Native::ReadLine, &[], Maybe(Text))];

/// Only for the function that calls `main`.
const ON_PROGRAM: &[Known] = &[
    method("exit", Native::Exit, &[Int], Value(Unit)),
    method("fail", Native::ExitWithError, &[Text], Value(Unit)),
];

/// Names that have functions for something outside of the program, but no values.
type Outside = (&'static str, &'static [Known]);

const OUTSIDE: [Outside; 4] = [
    (FILE, ON_FILE),
    (ENV, ON_ENV),
    (INPUT, ON_INPUT),
    (PROGRAM, ON_PROGRAM),
];

/// What a program writes to call a function that uses something outside of it,
/// such as `File.read`.
pub fn full_name(func: Native) -> Option<String> {
    let is_wanted = |usage: &Usage| matches!(usage.does, Does::Call(calls) if calls == func);
    let outside = OUTSIDE.iter().find_map(|(base, functions)| {
        let (name, _) = functions.iter().find(|(_, usage)| is_wanted(usage))?;
        Some(format!("{base}.{name}"))
    });
    let in_bare = || {
        let mut all = IN_STD.iter().filter(|(home, ..)| *home == STD_BARE);
        let (_, name, _) = all.find(|(.., known)| *known == func)?;
        Some(format!("bare.{name}"))
    };
    outside.or_else(|| raw::full_name(func)).or_else(in_bare)
}

/// The functions that the modules of the standard library declare without a body.
const IN_STD: &[(&str, &str, Native)] = &[
    ("std/bare", "wait_for_line", Native::WaitForLine),
    ("std/bare", "read_port", Native::ReadPort),
    ("std/bare", "read_port16", Native::ReadPort16),
    ("std/bare", "read_port32", Native::ReadPort32),
    ("std/bare", "write_port", Native::WritePort),
    ("std/bare", "write_port16", Native::WritePort16),
    ("std/bare", "write_port32", Native::WritePort32),
    ("std/bare", "halt", Native::Halt),
    ("std/bare", "next_access", Native::NextAccess),
    ("std/bare", "raise", Native::RaiseLine),
    ("std/bare", "set_printer", Native::SetPrinter),
    ("std/bare", "printer", Native::GetPrinter),
    ("std/http", "listen", Native::Listen),
    ("std/http", "next_request", Native::NextRequest),
    ("std/http", "take_request", Native::TakeRequest),
    ("std/http", "give_response", Native::GiveResponse),
    ("std/http", "exchange", Native::Exchange),
    ("std/http", "encode", Native::UrlEncode),
    ("std/http", "fits", Native::UrlFits),
    ("std/http", "path_parts", Native::UrlParts),
    ("std/http", "query_value", Native::UrlQuery),
    ("std/json", "digits", Native::FloatDigits),
    ("std/lists", "count", Native::PartOfList),
    ("std/sql", "open_file", Native::OpenDatabase),
    ("std/sql", "open_server", Native::ConnectDatabase),
    ("std/sql", "open_memory", Native::OpenMemory),
    ("std/sql", "ask", Native::AskDatabase),
    ("std/sql", "ask_in", Native::AskDatabase),
    ("std/sql", "start", Native::BeginTransaction),
    ("std/sql", "finish", Native::CommitTransaction),
    ("std/sql", "fail", Native::FailTransaction),
];

pub fn in_std(module: &str, name: &str) -> Option<Native> {
    let mut all = IN_STD.iter();
    let (.., func) = all.find(|(home, known, _)| *home == module && *known == name)?;
    Some(*func)
}

/// The methods of a type, if it has any that are not about elements.
fn methods(ty: Type, types: &Types) -> Option<&'static [Known]> {
    match ty {
        _ if types.is_json(ty) => Some(JSON),
        Type::String => Some(TEXT),
        Type::Bytes => Some(BYTES),
        Type::Float => Some(FLOAT),
        Type::Decimal => Some(DECIMAL),
        Type::Date => Some(DATE),
        Type::Time => Some(TIME),
        Type::Duration => Some(DURATION),
        Type::Int => Some(around(Whole::Int)),
        Type::Small(of) => Some(around(of)),
        _ => None,
    }
}

/// How to call the method with this name, if there is one.
pub fn method_call(ty: Type, name: &str, types: &Types) -> Option<String> {
    let mut methods = methods(ty, types).unwrap_or(&[]).iter();
    let (_, usage) = methods.find(|(known, _)| *known == name)?;
    Some(usage.call(name))
}

/// What to do if this number has no such method, but a Float does.
pub fn float_help(ty: Type, name: &str, types: &Types) -> Option<String> {
    let is_other = ty.whole().is_some() || ty == Type::Float32;
    let call = method_call(Float, name, types).filter(|_| is_other)?;
    Some(format!("a Float has this method: `to_float(value).{call}`"))
}

fn functions(ty: Type) -> &'static [Known] {
    match ty {
        Type::Date => ON_DATE,
        Type::Time => ON_TIME,
        Type::Duration => ON_DURATION,
        Type::Float => ON_FLOAT,
        _ => &[],
    }
}

/// Arithmetic with times and durations: how to do it, unless the numbers they
/// consist of can be used, and what it gives.
pub fn time_arithmetic(op: BinOp, left: Type, right: Type) -> Option<(Option<Native>, Type)> {
    use BinOp::{Add, Div, Mul, Sub};
    Some(match (op, left, right) {
        (Add, Time, Duration) => (Some(Native::TimeAdd), Time),
        (Sub, Time, Duration) => (Some(Native::TimeSub), Time),
        (Sub, Time, Time) => (Some(Native::TimeDifference), Duration),
        (Add | Sub, Duration, Duration) => (None, Duration),
        (Mul | Div, Duration, Int) | (Mul, Int, Duration) => (None, Duration),
        _ => return None,
    })
}

/// What to do instead of arithmetic that does not work.
pub fn time_help(op: BinOp, left: Type, right: Type) -> Option<&'static str> {
    use BinOp::{Add, Div, Mul, Sub};
    Some(match (op, left, right) {
        (Sub, Date, Date) => "`start.days_until(end)` counts the days between two dates",
        (Add | Sub, Date, Int | Duration) => {
            "use `add_days`, `add_months` or `add_years`; the number can be negative"
        }
        (Add, Duration, Time) => "write the Time first",
        (Add | Sub, Time | Duration, Int) | (Add | Sub, Int, Duration) => {
            "say what the number counts, as in `Duration.seconds(5)`"
        }
        (Mul | Div, Duration, Float | Decimal | Type::Float32 | Type::Small(_)) => {
            "a Duration can only be multiplied with and divided by an Int"
        }
        (Div, Duration, Duration) => "divide numbers, such as those that `in_seconds()` gives",
        _ => return None,
    })
}

impl Checker<'_, '_> {
    /// `base.name(args)`, if the type of `base` has methods that are listed here.
    /// Gives `base` back otherwise.
    pub fn native_method(
        &mut self,
        base: Expr,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Result<Expr, Expr> {
        let Some(methods) = methods(base.ty, self.types) else {
            return Err(base);
        };
        // Most programs do not need these, so only who looks for one gets to know of them.
        let has_own = ["wrap", "swap"]
            .iter()
            .any(|own| name.name.starts_with(own));
        if base.ty == Int && !has_own {
            return Err(base);
        }
        let Some(usage) = self.known_method(base.ty, methods, name, args) else {
            return Ok(error(span));
        };
        let args = self.method_args(name, args, usage.params);
        if !self.check_arg_count(name, args.len(), usage.params.len(), None) {
            return Ok(error(span));
        }
        let values = std::iter::once(base).chain(args).collect();
        Ok(self.use_function(usage, values, span))
    }

    /// What this stands for, if it is as `File` in `File.read(path)`.
    pub fn names_outside(&self, expr: &ast::Expr) -> Option<Outside> {
        let ast::ExprKind::Name(name) = &expr.kind else {
            return None;
        };
        let found = OUTSIDE.into_iter().find(|(known, _)| known == name)?;
        self.lookup(name).is_none().then_some(found)
    }

    /// `File.name(args)`, or `File.name` if there are no `args`. The same goes for `Env`.
    pub fn on_outside(
        &mut self,
        (base, functions): Outside,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Expr {
        self.known_function(base, functions, None, name, args, span)
    }

    /// `Type.name(args)` on a built-in type, or `Type.name` if there are no
    /// `args`.
    pub fn on_builtin(
        &mut self,
        ty: Type,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Expr {
        if let Some(of) = ty.whole()
            && let Some(low) = self.low(of, name, args, span)
        {
            return low;
        }
        if ty == Float && name.name == "PI" && args.is_none() {
            let kind = ExprKind::Float(PI);
            return Expr { kind, ty, span };
        }
        let base = self.types.name(ty);
        let method = method_call(ty, &name.name, self.types);
        self.known_function(&base, functions(ty), method, name, args, span)
    }

    /// `base.name(args)`, where `base` has these functions. `method` is how to call a
    /// method with this name on a value, if there is one.
    fn known_function(
        &mut self,
        base: &str,
        functions: &[Known],
        method: Option<String>,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Expr {
        let found = functions.iter().find(|(known, _)| *known == name.name);
        if let (Some((_, usage)), Some(args)) = (found, args) {
            let values = self.method_args(name, args, usage.params);
            if !self.check_arg_count(name, values.len(), usage.params.len(), None) {
                return error(span);
            }
            return self.use_function(*usage, values, span);
        }
        for arg in args.unwrap_or(&[]) {
            self.value(&arg.expr, None);
        }
        if let Some((_, usage)) = found {
            self.not_a_value(base, name, &usage.call(&name.name));
            return error(span);
        }
        let names = || functions.iter().map(|&(known, _)| known);
        let help = if let Some(call) = method {
            Some(format!("write `value.{call}`"))
        } else if let Some(similar) = closest(&name.name, names()) {
            Some(format!("did you mean `{similar}`?"))
        } else {
            let names = names().collect::<Vec<_>>().join(", ");
            match names.is_empty() {
                true if base == "Float" => Some("there is only the number `Float.PI`".to_string()),
                true => None,
                false => Some(format!("its functions: {names}")),
            }
        };
        let message = format!("`{base}` has no function `{}`", name.name);
        let mut diag = Diagnostic::new("E0316", name.span, message, "unknown function");
        diag.help = help;
        self.diags.push(diag);
        error(span)
    }

    fn json_type(&mut self, gives: Gives, span: Span) -> Type {
        let json = self.types.json(span, self.diags);
        let inner = match gives {
            Read => {
                return self.types.result(json, Type::String, span, self.diags);
            }
            MaybeList => self.types.list(json, span, self.diags),
            MaybeMap => self.types.map(Type::String, json, span, self.diags),
            _ => json,
        };
        self.types.option(inner, span, self.diags)
    }

    fn tried(&mut self, value: Type, span: Span) -> Type {
        let error = self.types.file_error(span, self.diags);
        self.types.result(value, error, span, self.diags)
    }

    fn use_function(&mut self, usage: Usage, mut args: Vec<Expr>, span: Span) -> Expr {
        let ty = match usage.gives {
            Value(ty) => ty,
            Maybe(ty) => self.types.option(ty, span, self.diags),
            Many(ty) => self.types.list(ty, span, self.diags),
            Tried(ty) => self.tried(ty, span),
            TriedMany(ty) => {
                let list = self.types.list(ty, span, self.diags);
                self.tried(list, span)
            }
            Read | MaybeJson | MaybeList | MaybeMap => self.json_type(usage.gives, span),
        };
        let mut with = |op, count| {
            let count = Expr {
                kind: ExprKind::Int(count),
                ty: Int,
                span,
            };
            ExprKind::Binary(op, Box::new(args.remove(0)), Box::new(count))
        };
        let kind = match usage.does {
            Does::Times(count) => with(BinOp::Mul, count),
            Does::Per(count) => with(BinOp::Div, count),
            Does::Around(op) => {
                let other = Box::new(args.remove(1));
                ExprKind::Wrapping(op, Box::new(args.remove(0)), other)
            }
            Does::SwapBytes => ExprKind::SwapBytes(Box::new(args.remove(0))),
            Does::Call(func) => {
                self.note_effect(func, span);
                ExprKind::Native(func, args)
            }
        };
        Expr { kind, ty, span }
    }

    pub fn note_effect(&mut self, func: Native, span: Span) {
        if !func.effects().is_empty() || func.needs().is_some() {
            self.note_use(What::Native(func), span);
        }
    }

    /// Calls a function of the standard library that is part of the VM.
    pub fn native_call(
        &mut self,
        func: Native,
        name: &str,
        args: Vec<Arg>,
        span: Span,
    ) -> ExprKind {
        self.note_effect(func, span);
        if func.is_port() {
            self.need_unsafe(name, "the computer", span);
        }
        let values = args.into_iter().map(|arg| match arg {
            Arg::Value(value) => value,
            Arg::Mut(_) => unreachable!("the standard library declares no such parameter"),
        });
        ExprKind::Native(func, values.collect())
    }
}
