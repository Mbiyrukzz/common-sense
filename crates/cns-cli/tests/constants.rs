//! Random calculations, once as a constant and once in a function. The compiler does the first and the running program the
//! second, so both have to give the same, and what stops the program has to be an error for a constant.

#[allow(dead_code)]
mod common;

use std::fmt::Write;
use std::process::Command;

use common::{Random, cns, folder};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Int,
    Float,
    Decimal,
    Bool,
    Text,
    Duration,
    Date,
    Place,
    Level,
    Vector,
}

const TYPES: [Ty; 10] = [
    Ty::Int,
    Ty::Float,
    Ty::Decimal,
    Ty::Bool,
    Ty::Text,
    Ty::Duration,
    Ty::Date,
    Ty::Place,
    Ty::Level,
    Ty::Vector,
];

impl Ty {
    fn name(self) -> &'static str {
        match self {
            Ty::Int => "Int",
            Ty::Float => "Float",
            Ty::Decimal => "Decimal",
            Ty::Bool => "Bool",
            Ty::Text => "String",
            Ty::Duration => "Duration",
            Ty::Date => "Date",
            Ty::Place => "Place",
            Ty::Level => "Level",
            Ty::Vector => "Vector3",
        }
    }
}

const DECLARED: &str = "struct Place: Plain {
    x: Int
    is_far: Bool

    fn to_string(self) -> String { return \"${self.x}/${self.is_far}\" }
}

enum Level {
    Easy
    Hard

    fn to_string(self) -> String { return match self { Easy => \"easy\", Hard => \"hard\" } }
}
";

struct Writer {
    random: Random,
    /// The types of those before, which can be used.
    known: Vec<Ty>,
}

impl Writer {
    /// A calculation. Where it uses another one, there is `#7#`.
    fn value(&mut self, ty: Ty, depth: usize) -> String {
        let known = self.known.iter().enumerate();
        let known: Vec<usize> = known.filter(|(_, of)| **of == ty).map(|(i, _)| i).collect();
        if !known.is_empty() && self.random.percent(15) {
            return format!("#{}#", self.random.pick(&known));
        }
        if depth == 0 || self.random.percent(10) {
            return self.simple(ty);
        }
        let depth = depth - 1;
        match ty {
            Ty::Int => match self.random.below(9) {
                0 => format!("-{}", self.inner(ty, depth)),
                1 => format!("to_int({})", self.value(Ty::Float, depth)),
                2 => format!("to_int({})", self.value(Ty::Decimal, depth)),
                3 => format!("({}).x", self.value(Ty::Place, depth)),
                _ => self.pair(ty, &["+", "-", "*", "/", "%"], depth),
            },
            Ty::Float => match self.random.below(12) {
                0 => format!("-{}", self.inner(ty, depth)),
                1 => format!("to_float({})", self.value(Ty::Int, depth)),
                2 => format!("to_float({})", self.value(Ty::Decimal, depth)),
                3 | 4 => {
                    let all = [
                        "abs", "sqrt", "floor", "ceil", "round", "exp", "ln", "sin", "cos", "tan",
                        "asin", "acos", "atan",
                    ];
                    format!("{}.{}()", self.inner(ty, depth), self.random.pick(&all))
                }
                5 => {
                    let (a, b) = (self.inner(ty, depth), self.inner(ty, depth));
                    let name = self.random.pick(&["min", "max", "pow", "atan2"]);
                    format!("{a}.{name}{b}")
                }
                6 => format!("{}.z", self.inner(Ty::Vector, depth)),
                _ => self.pair(ty, &["+", "-", "*", "/", "%"], depth),
            },
            Ty::Decimal => match self.random.below(8) {
                0 => format!("-{}", self.inner(ty, depth)),
                1 => format!("to_decimal({})", self.value(Ty::Int, depth)),
                _ => self.pair(ty, &["+", "-", "*", "/", "%"], depth),
            },
            Ty::Bool => match self.random.below(6) {
                0 => format!("!{}", self.inner(ty, depth)),
                1 | 2 => self.pair(ty, &["&&", "||"], depth),
                3 => {
                    let of = self.random.pick(&TYPES);
                    self.pair(of, &["==", "!="], depth)
                }
                _ => {
                    let ordered = [
                        Ty::Int,
                        Ty::Float,
                        Ty::Decimal,
                        Ty::Text,
                        Ty::Duration,
                        Ty::Date,
                    ];
                    let of = self.random.pick(&ordered);
                    self.pair(of, &["<", "<=", ">", ">="], depth)
                }
            },
            Ty::Text => match self.random.below(3) {
                0 => self.pair(ty, &["+"], depth),
                _ => {
                    // The text form of the last three is a function, which a constant cannot call.
                    let of = self.random.pick(&TYPES[..7]);
                    let value = self.value(of, depth);
                    match self.random.percent(50) {
                        true => format!("\"a${{{value}}}b\""),
                        false => format!("to_string({value})"),
                    }
                }
            },
            Ty::Duration => match self.random.below(4) {
                0 => format!("-{}", self.inner(ty, depth)),
                1 => format!("{} * {}", self.inner(ty, depth), self.inner(Ty::Int, depth)),
                2 => format!("{} / {}", self.inner(ty, depth), self.inner(Ty::Int, depth)),
                _ => self.pair(ty, &["+", "-"], depth),
            },
            Ty::Date => {
                let month = self.value(Ty::Int, depth);
                let day = 27 + self.random.below(5);
                format!("Date.new(2028, {month}, {day})")
            }
            Ty::Place => {
                let (x, is_far) = (self.value(Ty::Int, depth), self.value(Ty::Bool, depth));
                match self.random.percent(50) {
                    true => format!("Place {{ x: {x}, is_far: {is_far} }}"),
                    false => format!("Place {{ is_far: {is_far}, x: {x} }}"),
                }
            }
            Ty::Level => self.simple(ty),
            Ty::Vector => match self.random.below(6) {
                0 => {
                    let values = [(); 3].map(|()| self.value(Ty::Float, depth));
                    format!("Vector3.new({})", values.join(", "))
                }
                1 => format!("-{}", self.inner(ty, depth)),
                2 => format!(
                    "{} * {}",
                    self.inner(ty, depth),
                    self.inner(Ty::Float, depth)
                ),
                3 => format!(
                    "{} * {}",
                    self.inner(Ty::Float, depth),
                    self.inner(ty, depth)
                ),
                4 => format!(
                    "{} / {}",
                    self.inner(ty, depth),
                    self.inner(Ty::Float, depth)
                ),
                _ => self.pair(ty, &["+", "-", "*", "/"], depth),
            },
        }
    }

    fn inner(&mut self, ty: Ty, depth: usize) -> String {
        format!("({})", self.value(ty, depth))
    }

    fn pair(&mut self, ty: Ty, signs: &[&str], depth: usize) -> String {
        let (a, b) = (self.inner(ty, depth), self.inner(ty, depth));
        format!("{a} {} {b}", self.random.pick(signs))
    }

    fn simple(&mut self, ty: Ty) -> String {
        let all: &[&str] = match ty {
            Ty::Int => &[
                "0",
                "1",
                "2",
                "7",
                "10",
                "0xff",
                "1_000_003",
                "3037000500",
                "9223372036854775807",
            ],
            Ty::Float => &[
                "0.0", "1.0", "0.1", "2.5", "1.0e16", "1.0e300", "5.0e-324", "9.3e18",
            ],
            Ty::Decimal => &[
                "0d",
                "0.10d",
                "3d",
                "19.99d",
                "0.0000000000000000000000000000000007d",
                "9999999999999999999999999999999999d",
            ],
            Ty::Bool => &["true", "false"],
            Ty::Text => &[
                "\"\"",
                "\"a\"",
                "\"größer\"",
                "\"\\\"\\n\\$\\\\\"",
                "\"日本\"",
            ],
            Ty::Duration => &[
                "Duration.seconds(0)",
                "Duration.hours(30)",
                "Duration.milliseconds(1)",
                "Duration.days(100_000)",
            ],
            Ty::Date => &[
                "Date.new(2028, 2, 29)",
                "Date.new(1, 1, 1)",
                "Date.new(9999, 12, 31)",
            ],
            Ty::Place => &[
                "Place { x: 1, is_far: true }",
                "Place { is_far: false, x: 2 }",
            ],
            Ty::Level => &["Level.Easy", "Level.Hard"],
            Ty::Vector => &[
                "Vector3 { x: 1.0, y: -0.5, z: 0.1 }",
                "Vector3 { z: 0.0, x: 3.0, y: 1.0e300 }",
                "Vector3.new(0.0, 2.0, 5.0e-324)",
            ],
        };
        self.random.pick(all).to_string()
    }
}

/// The calculation, with others as constants or as functions.
fn with(value: &str, constants: bool) -> String {
    let parts = value.split('#').enumerate();
    let parts = parts.map(|(i, part)| match (i % 2 == 1, constants) {
        (false, _) => part.to_string(),
        (true, true) => format!("C{part}"),
        (true, false) => format!("f{part}()"),
    });
    parts.collect()
}

#[test]
fn a_constant_is_what_the_program_would_calculate() {
    const COUNT: usize = 400;
    // Any other number tries others.
    let seed = std::env::var("CONSTANTS").map_or(0, |seed| seed.parse().unwrap());
    let mut writer = Writer {
        random: Random(0x9E37_79B9_7F4A_7C15 ^ seed),
        known: Vec::new(),
    };
    let mut all = Vec::new();
    for i in 0..COUNT {
        let ty = TYPES[i % TYPES.len()];
        let value = writer.value(ty, 1 + i % 4);
        writer.known.push(ty);
        all.push((ty, value));
    }

    // One in each line, so that the line says which one has an error. Those that use a wrong one are wrong too, without a
    // message. So the last ones to say something are found again and again, until all are right.
    let mut functions = String::new();
    for (i, (ty, value)) in all.iter().enumerate() {
        let (ty, value) = (ty.name(), with(value, false));
        writeln!(functions, "fn f{i}() -> {ty} {{ return {value} }}").unwrap();
    }
    let mut wrong = vec![false; COUNT];
    let mut said = vec![false; COUNT];
    let dir = folder("random", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    let mut constants = String::new();
    for (i, (ty, value)) in all.iter().enumerate() {
        let needs_wrong = value.split('#').skip(1).step_by(2);
        let mut needs_wrong = needs_wrong.map(|of| wrong[of.parse::<usize>().unwrap()]);
        if needs_wrong.any(|is| is) {
            // Nothing is known about this one, as the other one can be on the right side of an `||`.
            wrong[i] = true;
            continue;
        }
        let line = format!("const C{i}: {} = {}\n", ty.name(), with(value, true));
        write(
            "one.cns",
            format!("{constants}{line}{DECLARED}fn main() {{}}"),
        );
        let (code, _, err) = cns(&dir, &["check", "one.cns"]);
        if code != 0 {
            let lines = err.matches("Error: ").count();
            assert!(lines == 1 && err.contains("[E0361]"), "{line}{err}");
            (wrong[i], said[i]) = (true, true);
        } else {
            constants += &line;
        }
    }

    let mut main =
        String::from("fn main() {\n    let args = Env.args()\n    if args.len() == 0 {\n");
    let right = (0..COUNT).filter(|&i| !wrong[i]);
    for i in right.clone() {
        writeln!(
            main,
            "        print(\"{i} ${{C{i}}}\")\n        print(\"{i} ${{f{i}()}}\")"
        )
        .unwrap();
    }
    main += "    } else {\n";
    let stops = (0..COUNT).filter(|&i| said[i]);
    for i in stops.clone() {
        writeln!(main, "        if args[0] == \"{i}\" {{ print(f{i}()) }}").unwrap();
    }
    main += "    }\n}\n";
    write("all.cns", format!("{constants}{functions}{DECLARED}{main}"));
    let (code, out, err) = cns(&dir, &["run", "all.cns"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let lines: Vec<&str> = out.split_inclusive('\n').collect();
    let mut found = out.as_str();
    for i in right.clone() {
        // Texts can have line breaks in them.
        let next = format!("\n{i} ");
        let start = format!("{i} ");
        let rest = found
            .strip_prefix(&start)
            .unwrap_or_else(|| panic!("{i}: {found}"));
        let at = rest.find(&next).unwrap();
        let (constant, rest) = (&rest[..at], &rest[at + next.len()..]);
        let rest = rest.strip_prefix(constant);
        let rest = rest.and_then(|rest| rest.strip_prefix('\n'));
        found = rest.unwrap_or_else(|| panic!("{i} is `{constant}` as a constant: {}", all[i].1));
    }
    assert_eq!(found, "");
    let count = right.count();
    assert!(
        count > COUNT / 2 && stops.clone().count() > COUNT / 20,
        "{count} of {}",
        lines.len()
    );

    for i in stops {
        let i = i.to_string();
        let (code, out, _) = cns(&dir, &["run", "all.cns", "--", &i]);
        assert_eq!(
            (code, out.as_str()),
            (3, ""),
            "{i} has no result as a constant"
        );
    }

    // They get into the C as well.
    let (code, _, err) = cns(&dir, &["build", "--native", "all.cns", "-o", "all"]);
    assert_eq!(code, 0, "{err}");
    let native = Command::new(dir.join("all")).output().unwrap();
    assert_eq!(String::from_utf8(native.stdout).unwrap(), out);
}
