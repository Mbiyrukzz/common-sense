//! Random calculations with all types of numbers. This works each of them out with the numbers of Rust, and then looks
//! whether a constant, the VM and a native program all have the same result, or stop for the same reason.

#[allow(dead_code)]
mod common;

use std::collections::BTreeSet;
use std::fmt::Write;
use std::process::Command;

use common::{Random, cns, folder};

/// A type of whole numbers: its name, how many bits it has, and whether one of them is a sign.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Whole(&'static str, u32, bool);

const INT: Whole = Whole("Int", 64, true);
const ALL: [Whole; 8] = [
    INT,
    Whole("Int8", 8, true),
    Whole("Int16", 16, true),
    Whole("Int32", 32, true),
    Whole("UInt8", 8, false),
    Whole("UInt16", 16, false),
    Whole("UInt32", 32, false),
    Whole("UInt64", 64, false),
];

impl Whole {
    fn limits(self) -> (i128, i128) {
        match self.2 {
            true => (-(1 << (self.1 - 1)), (1 << (self.1 - 1)) - 1),
            false => (0, (1 << self.1) - 1),
        }
    }

    fn fits(self, value: i128, code: &'static str) -> Result<i128, &'static str> {
        let (lowest, highest) = self.limits();
        match (lowest..=highest).contains(&value) {
            true => Ok(value),
            false => Err(code),
        }
    }

    /// The number with the lowest bits of this one.
    fn low(self, value: i128) -> i128 {
        let size = 1 << self.1;
        let rest = value.rem_euclid(size);
        match rest > self.limits().1 {
            true => rest - size,
            false => rest,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Whole(Whole),
    Float,
    Float32,
    Decimal,
    Bool,
}

impl Ty {
    fn name(self) -> &'static str {
        match self {
            Ty::Whole(of) => of.0,
            Ty::Float => "Float",
            Ty::Float32 => "Float32",
            Ty::Decimal => "Decimal",
            Ty::Bool => "Bool",
        }
    }

    /// Whether a number in the source has this type if nothing else says what it is.
    fn is_usual(self) -> bool {
        matches!(self, Ty::Whole(INT) | Ty::Float)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Value {
    Whole(i128),
    Float(f64),
    Float32(f32),
    Bool(bool),
}

impl Value {
    fn whole(self) -> i128 {
        match self {
            Value::Whole(value) => value,
            _ => panic!("{self:?} is no whole number"),
        }
    }

    fn text(self) -> String {
        match self {
            Value::Whole(value) => value.to_string(),
            Value::Float(value) => format!("{value:?}"),
            Value::Float32(value) => format!("{value:?}"),
            Value::Bool(value) => value.to_string(),
        }
    }
}

/// A calculation. The error is the code that the program stops with.
#[derive(Clone)]
struct Calc {
    value: Result<Value, &'static str>,
    /// As a constant, where it can only have operators, and in a function.
    constant: String,
    function: String,
    /// Whether it only consists of numbers in the source, so that its type follows from what is around it.
    is_open: bool,
}

struct Writer {
    random: Random,
    /// Those before that have a result, with their numbers.
    known: Vec<(usize, Ty, Value)>,
}

/// What this gives for both, if the first one gives something, then the second one.
type Pair = (Value, Value);

impl Writer {
    fn whole_type(&mut self) -> Whole {
        self.random.pick(&ALL)
    }

    fn number(&mut self, of: Whole) -> i128 {
        let (lowest, highest) = of.limits();
        let bits = 1 + self.random.below(of.1 as usize);
        let value = match self.random.below(6) {
            0 => lowest + self.random.below(3) as i128,
            1 => highest - self.random.below(3) as i128,
            2 | 3 => self.random.below(12) as i128,
            _ => i128::from(self.random.next()) & ((1 << bits) - 1),
        };
        let value = match of.2 && self.random.percent(30) {
            true => -value,
            false => value,
        };
        of.low(value)
    }

    /// Something that says itself which type it has, if that is needed.
    fn simple(&mut self, ty: Ty, is_closed: bool) -> Calc {
        let known: Vec<_> = self
            .known
            .iter()
            .filter(|(_, of, _)| *of == ty)
            .copied()
            .collect();
        if !known.is_empty() && (is_closed || self.random.percent(40)) {
            let (number, _, value) = self.random.pick(&known);
            return Calc {
                value: Ok(value),
                constant: format!("C{number}"),
                function: format!("f{number}()"),
                is_open: false,
            };
        }
        let (value, text) = match ty {
            Ty::Whole(of) => {
                let value = self.number(of);
                let text = match value >= 0 && self.random.percent(30) {
                    true => format!("{value:#x}"),
                    false => value.to_string(),
                };
                (Value::Whole(value), text)
            }
            Ty::Float => {
                let all = [
                    0.0, 1.0, 0.1, 2.5, 1e16, 1e300, 5e-324, 9.3e18, 127.9, 255.5, 65536.0,
                ];
                let value = self.random.pick(&all);
                (Value::Float(value), format!("{value:?}"))
            }
            Ty::Float32 => {
                let all = [
                    0.0,
                    1.0,
                    0.1,
                    0.2,
                    3.0,
                    2.5,
                    1e16,
                    3e38,
                    1e-45,
                    16777216.0,
                    4294967040.0,
                ];
                let value = self.random.pick(&all);
                (Value::Float32(value), format!("{value:?}"))
            }
            Ty::Bool => {
                let value = self.random.percent(50);
                (Value::Bool(value), value.to_string())
            }
            Ty::Decimal => return self.calculation(ty, 1, false),
        };
        // A conversion says what it is, if there is no other one yet.
        let text = match (is_closed && !ty.is_usual(), ty) {
            (true, Ty::Whole(Whole("UInt64", ..))) => format!("UInt64.low({text})"),
            (true, Ty::Whole(of)) => format!("to_{}({text})", of.0.to_lowercase()),
            (true, Ty::Float32) => format!("to_float32({text})"),
            _ => text,
        };
        Calc {
            value: Ok(value),
            constant: text.clone(),
            function: text,
            is_open: !is_closed && !matches!(ty, Ty::Bool),
        }
    }

    /// `is_closed` asks for one that says itself which type it has.
    fn calculation(&mut self, ty: Ty, depth: usize, is_closed: bool) -> Calc {
        if depth == 0 || ty != Ty::Decimal && self.random.percent(10) {
            return self.simple(ty, is_closed);
        }
        let depth = depth - 1;
        match ty {
            Ty::Whole(of) => match self.random.below(14) {
                0 if of.2 => self.one(ty, depth, is_closed, "-({})", |a| {
                    Ok(Value::Whole(of.fits(-a.whole(), "R0001")?))
                }),
                1 => self.one(ty, depth, is_closed, "~({})", |a| {
                    Ok(Value::Whole(of.low(!a.whole())))
                }),
                2 | 3 => self.moved(of, depth, is_closed),
                4 | 5 => {
                    let ops = [("&", 0), ("|", 1), ("^", 2)];
                    let (sign, op) = self.random.pick(&ops);
                    self.two(
                        ty,
                        depth,
                        is_closed,
                        &format!("({{}}) {sign} ({{}})"),
                        |(a, b)| {
                            let (a, b) = (a.whole(), b.whole());
                            Ok(Value::Whole([a & b, a | b, a ^ b][op]))
                        },
                    )
                }
                6 | 7 => {
                    let ops = [("add", 0), ("sub", 1), ("mul", 2)];
                    let (name, op) = self.random.pick(&ops);
                    let text = format!("({{}}).wrapping_{name}({{}})");
                    // Nothing in front of the point says which type a number has.
                    let first = self.calculation(ty, depth, !ty.is_usual());
                    let second = self.calculation(ty, depth, false);
                    let mut calc = joined(first, second, &text, |(a, b)| {
                        let (a, b) = (a.whole(), b.whole());
                        let value = [a + b, a - b, a.wrapping_mul(b)][op];
                        Ok(Value::Whole(of.low(value)))
                    });
                    calc.is_open = false;
                    calc
                }
                8 => {
                    let from = self.whole_type();
                    let text = format!("{}.low({{}})", of.0);
                    let low = move |a: Value| Ok(Value::Whole(of.low(a.whole())));
                    self.other(Ty::Whole(from), depth, &text, low)
                }
                9 | 10 => {
                    let text = format!("to_{}({{}})", of.0.to_lowercase());
                    let from = match self.random.below(5) {
                        0 => Ty::Float,
                        1 => Ty::Float32,
                        _ => Ty::Whole(self.whole_type()),
                    };
                    if from == ty {
                        return self.simple(ty, is_closed);
                    }
                    self.other(from, depth, &text, move |a| {
                        let float = |a: f64| match a.is_finite() && a.abs() < 1e30 {
                            true => Ok(a.trunc() as i128),
                            false => Err("R0004"),
                        };
                        let value = match a {
                            Value::Float(a) => float(a)?,
                            Value::Float32(a) => float(a.into())?,
                            a => a.whole(),
                        };
                        Ok(Value::Whole(of.fits(value, "R0004")?))
                    })
                }
                _ => self.arithmetic(ty, depth, is_closed),
            },
            Ty::Float | Ty::Float32 => match self.random.below(6) {
                0 => self.one(ty, depth, is_closed, "-({})", |a| Ok(negative(a))),
                1 | 2 => {
                    let from = match self.random.below(3) {
                        0 if ty == Ty::Float => Ty::Float32,
                        0 => Ty::Float,
                        _ => Ty::Whole(self.whole_type()),
                    };
                    let is_short = ty == Ty::Float32;
                    let text = format!("to_{}({{}})", ty.name().to_lowercase());
                    self.other(from, depth, &text, move |a| {
                        Ok(match (a, is_short) {
                            (Value::Float(a), true) => Value::Float32(a as f32),
                            (Value::Float32(a), false) => Value::Float(a.into()),
                            (a, true) => Value::Float32(a.whole() as f32),
                            (a, false) => Value::Float(a.whole() as f64),
                        })
                    })
                }
                _ => self.arithmetic(ty, depth, is_closed),
            },
            Ty::Decimal => {
                let from = Ty::Whole(self.whole_type());
                self.other(from, depth, "to_decimal({})", Ok)
            }
            Ty::Bool => {
                let of = match self.random.below(4) {
                    0 => Ty::Float32,
                    _ => Ty::Whole(self.whole_type()),
                };
                let ops = ["==", "!=", "<", "<=", ">", ">="];
                let op = self.random.below(ops.len());
                // One of the sides says which type both have, and it does not matter which one.
                let closed = self.random.percent(50);
                let first = self.calculation(of, depth, closed && !of.is_usual());
                let second = self.calculation(of, depth, !closed && !of.is_usual());
                let compare = move |(a, b)| Ok(Value::Bool(compared(op, a, b)));
                let is_less = ops[op] == "<" && !first.is_open && self.random.percent(50);
                let text = format!("({{}}) {} ({{}})", ops[op]);
                let mut calc = joined(first.clone(), second.clone(), &text, compare);
                if is_less {
                    calc.function = format!("is_less({}, {})", first.function, second.function);
                }
                calc.is_open = false;
                calc
            }
        }
    }

    /// Of one other calculation with the same type.
    fn one(
        &mut self,
        ty: Ty,
        depth: usize,
        is_closed: bool,
        text: &str,
        calculate: impl Fn(Value) -> Result<Value, &'static str>,
    ) -> Calc {
        let mut calc = self.calculation(ty, depth, is_closed);
        calc.value = calc.value.and_then(calculate);
        let is_closed = !calc.is_open;
        if text.starts_with('-') && is_closed && self.random.percent(30) {
            calc.function = format!("minus({})", calc.function);
        } else {
            calc.function = text.replace("{}", &calc.function);
        }
        calc.constant = text.replace("{}", &calc.constant);
        calc
    }

    /// The same if the other one has a type of its own.
    fn other(
        &mut self,
        from: Ty,
        depth: usize,
        text: &str,
        calculate: impl Fn(Value) -> Result<Value, &'static str>,
    ) -> Calc {
        // That a number in the source does not fit is an error in a function as well.
        let is_closed = !from.is_usual() || text.starts_with("to_") && from != Ty::Float;
        let mut calc = self.calculation(from, depth, is_closed);
        calc.value = calc.value.and_then(calculate);
        calc.function = text.replace("{}", &calc.function);
        calc.constant = text.replace("{}", &calc.constant);
        calc.is_open = false;
        calc
    }

    fn two(
        &mut self,
        ty: Ty,
        depth: usize,
        is_closed: bool,
        text: &str,
        calculate: impl Fn(Pair) -> Result<Value, &'static str>,
    ) -> Calc {
        // It is enough if one of them says which type both have.
        let is_first = self.random.percent(50);
        let first = self.calculation(ty, depth, is_closed && is_first);
        let second = self.calculation(ty, depth, is_closed && !is_first);
        joined(first, second, text, calculate)
    }

    fn moved(&mut self, of: Whole, depth: usize, is_closed: bool) -> Calc {
        let is_left = self.random.percent(50);
        let first = self.calculation(Ty::Whole(of), depth, is_closed);
        let by = match self.random.percent(80) {
            true => {
                let by = self.random.below(of.1 as usize + 1);
                Calc {
                    value: Ok(Value::Whole(by as i128)),
                    constant: by.to_string(),
                    function: by.to_string(),
                    is_open: true,
                }
            }
            false => self.calculation(Ty::Whole(INT), depth.min(1), false),
        };
        let is_open = first.is_open;
        let text = if is_left {
            "({}) << ({})"
        } else {
            "({}) >> ({})"
        };
        let mut calc = joined(first, by, text, |(a, by)| {
            let (a, by) = (a.whole(), by.whole());
            if !(0..=i128::from(of.1)).contains(&by) {
                return Err("R0026");
            }
            Ok(Value::Whole(match is_left {
                true => of.low(a << by),
                false => a >> by,
            }))
        });
        calc.is_open = is_open;
        calc
    }

    fn arithmetic(&mut self, ty: Ty, depth: usize, is_closed: bool) -> Calc {
        let ops = ["+", "-", "*", "/", "%"];
        let op = self.random.below(ops.len());
        let text = format!("({{}}) {} ({{}})", ops[op]);
        let is_generic = op == 0 && self.random.percent(30);
        let mut calc = self.two(ty, depth, is_closed || is_generic, &text, |pair| {
            match (ty, pair) {
                (Ty::Whole(of), (Value::Whole(a), Value::Whole(b))) => {
                    if op > 2 && b == 0 {
                        return Err("R0002");
                    }
                    // Products of the largest numbers still fit into 128 bits without a sign.
                    let value = match op {
                        0 => Some(a + b),
                        1 => Some(a - b),
                        2 => a.checked_mul(b),
                        3 => Some(a / b),
                        _ => Some(a % b),
                    };
                    Ok(Value::Whole(of.fits(value.ok_or("R0001")?, "R0001")?))
                }
                (_, (Value::Float(a), Value::Float(b))) => {
                    Ok(Value::Float([a + b, a - b, a * b, a / b, a % b][op]))
                }
                (_, (Value::Float32(a), Value::Float32(b))) => {
                    Ok(Value::Float32([a + b, a - b, a * b, a / b, a % b][op]))
                }
                _ => panic!("{pair:?} are not of type {ty:?}"),
            }
        });
        if is_generic && calc.function.starts_with('(') {
            calc.function = format!("same({})", calc.function);
        }
        calc
    }
}

fn joined(
    first: Calc,
    second: Calc,
    text: &str,
    calculate: impl Fn(Pair) -> Result<Value, &'static str>,
) -> Calc {
    let with = |a: &str, b: &str| text.replacen("{}", a, 1).replacen("{}", b, 1);
    let both = first.value.and_then(|a| second.value.map(|b| (a, b)));
    Calc {
        value: both.and_then(calculate),
        constant: with(&first.constant, &second.constant),
        function: with(&first.function, &second.function),
        is_open: first.is_open && second.is_open,
    }
}

fn negative(value: Value) -> Value {
    match value {
        Value::Float(value) => Value::Float(-value),
        Value::Float32(value) => Value::Float32(-value),
        _ => panic!("{value:?} is no Float"),
    }
}

fn compared(op: usize, a: Value, b: Value) -> bool {
    let order = match (a, b) {
        (Value::Whole(a), Value::Whole(b)) => Some(a.cmp(&b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(&b),
        (Value::Float32(a), Value::Float32(b)) => a.partial_cmp(&b),
        _ => panic!("{a:?} and {b:?} have other types"),
    };
    let is = |wanted: fn(std::cmp::Ordering) -> bool| order.is_some_and(wanted);
    match op {
        0 => is(|order| order.is_eq()),
        1 => !is(|order| order.is_eq()),
        2 => is(|order| order.is_lt()),
        3 => is(|order| order.is_le()),
        4 => is(|order| order.is_gt()),
        _ => is(|order| order.is_ge()),
    }
}

const DECLARED: &str = "
fn is_less<T: Sortable>(a: T, b: T) -> Bool { return a < b }
fn minus<T: Number>(a: T) -> T { return -a }
fn same<T: Number>(a: T) -> T {
    let list = [a, a]
    return list[1]
}
";

#[test]
fn all_types_calculate_like_those_of_rust() {
    const COUNT: usize = 3_000;
    // How many of those without a result are looked at.
    const STOPS: usize = 60;
    // Any other number tries others.
    let seed = std::env::var("NUMBERS").map_or(0, |seed| seed.parse().unwrap());
    let mut writer = Writer {
        random: Random(0x9E37_79B9_7F4A_7C15 ^ seed),
        known: Vec::new(),
    };
    let types = ALL.map(Ty::Whole).into_iter();
    let types = types.chain([
        Ty::Float,
        Ty::Float32,
        Ty::Float32,
        Ty::Bool,
        Ty::Bool,
        Ty::Decimal,
    ]);
    let types: Vec<Ty> = types.collect();
    let (mut constants, mut wrong) = (String::new(), String::new());
    let mut functions = String::new();
    let (mut shown, mut stops) = (Vec::new(), Vec::new());
    let mut wanted = String::new();
    let mut texts = Vec::new();
    for i in 0..COUNT {
        let ty = types[i % types.len()];
        let calc = writer.calculation(ty, 1 + i % 4, false);
        let name = ty.name();
        writeln!(
            functions,
            "fn f{i}() -> {name} {{ return {} }}",
            calc.function
        )
        .unwrap();
        let constant = format!("const C{i}: {name} = {}", calc.constant);
        texts.push(format!("{constant}\n{}", calc.function));
        match calc.value {
            Ok(value) => {
                writer.known.push((i, ty, value));
                writeln!(constants, "{constant}").unwrap();
                shown.push(format!("    print(\"{i} ${{C{i}}} ${{f{i}()}}\")\n"));
                writeln!(wanted, "{i} {0} {0}", value.text()).unwrap();
            }
            Err(code) => {
                writeln!(wrong, "{constant}").unwrap();
                stops.push((i, code));
            }
        }
    }
    assert!(
        stops.len() > COUNT / 20 && stops.len() < COUNT / 3,
        "{} stop",
        stops.len()
    );

    // Each of those without a result is an error, and nothing else is.
    let dir = folder("numbers", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    write("wrong.cns", format!("{wrong}{constants}fn main() {{}}\n"));
    let (code, _, err) = cns(&dir, &["check", "wrong.cns"]);
    assert_eq!(code, 1, "{err}");
    // There can be several in one line.
    let mut lines = BTreeSet::new();
    for part in err.split("\n[").map(|part| part.trim_start_matches('[')) {
        let Some((_, place)) = part.split_once("wrong.cns:") else {
            continue;
        };
        let is_known = part.starts_with("E0361] ") || part.starts_with("E0103] ");
        assert!(is_known, "{part}");
        let (line, _) = place.split_once(':').unwrap();
        lines.insert(line.parse::<usize>().unwrap());
    }
    for (at, (i, _)) in stops.iter().enumerate() {
        assert!(lines.contains(&(at + 1)), "{}: no error", texts[*i]);
    }
    assert_eq!(lines.len(), stops.len(), "{err}");

    // The C compiler takes minutes for a single function with all of them.
    let mut main =
        String::from("fn main() {\n    let args = Env.args()\n    if args.len() == 0 {\n");
    let mut parts = String::new();
    for (at, part) in shown.chunks(50).enumerate() {
        writeln!(parts, "fn part{at}() {{\n{}}}", part.concat()).unwrap();
        writeln!(main, "        part{at}()").unwrap();
    }
    main += "    } else {\n";
    let step = stops.len().div_ceil(STOPS);
    let stops: Vec<(usize, &str)> = stops.into_iter().step_by(step).collect();
    for (i, _) in &stops {
        writeln!(main, "        if args[0] == \"{i}\" {{ print(f{i}()) }}").unwrap();
    }
    main += "    }\n}\n";
    write(
        "all.cns",
        format!("{constants}{functions}{DECLARED}{parts}{main}"),
    );
    let (code, _, err) = cns(&dir, &["build", "--native", "all.cns", "-o", "all"]);
    assert_eq!(code, 0, "{err}");
    let native = |args: &[&str]| {
        let output = Command::new(dir.join("all")).args(args).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code().unwrap(),
            text(output.stdout),
            text(output.stderr),
        )
    };
    let in_vm = |args: &[&str]| cns(&dir, &[&["run", "all.cns", "--"], args].concat());
    for (how, (code, out, err)) in [("VM", in_vm(&[])), ("native", native(&[]))] {
        assert_eq!((code, err.as_str()), (0, ""), "{how}");
        for (got, wanted) in out.lines().zip(wanted.lines()) {
            let i: usize = wanted.split(' ').next().unwrap().parse().unwrap();
            assert_eq!(got, wanted, "{how}: {}", texts[i]);
        }
        assert_eq!(out.lines().count(), wanted.lines().count(), "{how}");
    }

    for (i, reason) in stops {
        let number = i.to_string();
        for (how, (code, out, err)) in [("VM", in_vm(&[&number])), ("native", native(&[&number]))] {
            let says = format!("[{reason}]");
            let is_right = code == 3 && out.is_empty() && err.starts_with(&says);
            assert!(
                is_right,
                "{how}: {}\nwanted {reason}, got {code}: {out}{err}",
                texts[i]
            );
        }
    }
}
