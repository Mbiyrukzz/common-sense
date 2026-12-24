//! Turns values of random types into JSON and back, and breaks the JSON at random places.
//!
//! Each program gets types that the compiler writes the functions for. The JSON of a value, and
//! what the program has to say about it, are worked out here a second time.

#[allow(dead_code)]
mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use common::{Random, cns, folder};

#[derive(Clone, Debug)]
enum Type {
    Int,
    Float,
    Decimal,
    Bool,
    String,
    Date,
    Time,
    Json,
    List(Box<Type>),
    Map(Box<Type>),
    Option(Box<Type>),
    /// By position. If it is generic, with what its parameter stands for.
    Struct(usize, Option<Box<Type>>),
    /// By position, too.
    Enum(usize),
    /// The parameter of the struct that this is in.
    Param,
}

/// What a program declares.
#[derive(Default)]
struct Decl {
    generic: bool,
    /// The fields of a struct, `f0`, `f1` and so on.
    fields: Vec<Type>,
    /// The variants of an enum, `V0`, `V1` and so on.
    variants: usize,
    /// The names of all these in JSON.
    names: Vec<String>,
}

/// JSON as the program writes it.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

const STRINGS: [&str; 9] = [
    "",
    "a",
    "green tea",
    "a: b",
    "[0].x",
    "\"",
    "\\ \n\t",
    "${x} $",
    "ü 😀",
];

/// Other names for fields and variants in JSON.
const NAMES: [&str; 9] = [
    "createdAt",
    "in-transit",
    "",
    "a.b",
    "größe",
    "2nd",
    "\"\\ \n",
    "f0",
    "V1",
];

/// Names for so many things that are called `f0`, `f1` and so on in the program.
fn names(random: &mut Random, letter: char, count: usize) -> Vec<String> {
    let own = |i: usize| format!("{letter}{i}");
    match random.below(4) {
        // Each has the name of the next one.
        0 => (0..count).map(|i| own((i + 1) % count)).collect(),
        1 => {
            let start = random.below(NAMES.len());
            let mut names: Vec<String> = Vec::new();
            for i in 0..count {
                let other = NAMES[(start + i) % NAMES.len()];
                let is_free =
                    (i..count).all(|i| own(i) != other) && !names.iter().any(|n| n == other);
                names.push(match is_free && random.percent(70) {
                    true => other.to_string(),
                    false => own(i),
                });
            }
            names
        }
        _ => (0..count).map(own).collect(),
    }
}

/// Whether a message shows a name like this without quotes.
fn is_plain(name: &str) -> bool {
    let is_letter = |c: char| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii();
    !name.is_empty() && name.chars().all(is_letter)
}

impl Type {
    fn random(random: &mut Random, decls: &[Decl], open: bool, depth: usize) -> Type {
        use Type::*;
        let simple = [Int, Float, Decimal, Bool, String, Date, Time, Json];
        if open && random.percent(30) {
            return Param;
        }
        if depth == 0 || random.percent(35) {
            return random.pick(&simple);
        }
        let inner = |random: &mut Random| Box::new(Type::random(random, decls, open, depth - 1));
        match random.below(if decls.is_empty() { 3 } else { 7 }) {
            0 => List(inner(random)),
            1 => Map(inner(random)),
            2 => Option(inner(random)),
            _ => {
                let id = random.below(decls.len());
                match decls[id].variants {
                    0 => Struct(id, decls[id].generic.then(|| inner(random))),
                    _ => Enum(id),
                }
            }
        }
    }

    /// With what the parameter of the struct around it stands for.
    fn with(&self, given: Option<&Type>) -> Type {
        let inner = |ty: &Type| Box::new(ty.with(given));
        match self {
            Type::Param => given.unwrap().clone(),
            Type::List(ty) => Type::List(inner(ty)),
            Type::Map(ty) => Type::Map(inner(ty)),
            Type::Option(ty) => Type::Option(inner(ty)),
            Type::Struct(id, Some(ty)) => Type::Struct(*id, Some(inner(ty))),
            other => other.clone(),
        }
    }

    fn name(&self) -> String {
        match self {
            Type::Int => "Int".to_string(),
            Type::Float => "Float".to_string(),
            Type::Decimal => "Decimal".to_string(),
            Type::Bool => "Bool".to_string(),
            Type::String => "String".to_string(),
            Type::Date => "Date".to_string(),
            Type::Time => "Time".to_string(),
            Type::Json => "Json".to_string(),
            Type::List(ty) => format!("List<{}>", ty.name()),
            Type::Map(ty) => format!("Map<String, {}>", ty.name()),
            Type::Option(ty) => format!("Option<{}>", ty.name()),
            Type::Struct(id, None) => format!("S{id}"),
            Type::Struct(id, Some(ty)) => format!("S{id}<{}>", ty.name()),
            Type::Enum(id) => format!("E{id}"),
            Type::Param => "T".to_string(),
        }
    }
}

fn text(random: &mut Random) -> String {
    random.pick(&STRINGS).to_string()
}

/// Up to so many digits before and behind the point.
fn number(random: &mut Random, whole: usize, fraction: usize) -> String {
    let digit = |random: &mut Random| char::from(b'0' + random.below(10) as u8);
    let mut text = String::new();
    if random.percent(30) {
        text.push('-');
    }
    text.push(char::from(b'1' + random.below(9) as u8));
    text.extend((1..=random.below(whole)).map(|_| digit(random)));
    if fraction > 0 {
        text.push('.');
        text.extend((0..=random.below(fraction)).map(|_| digit(random)));
    }
    text
}

/// A value, as the program writes it as JSON and as it is written in the program.
fn value(ty: &Type, decls: &[Decl], random: &mut Random, depth: usize) -> (Json, String) {
    let count = if depth == 0 { 0 } else { random.below(3) };
    let inner = |random: &mut Random, ty: &Type| value(ty, decls, random, depth.saturating_sub(1));
    match ty {
        Type::Int => {
            let n = match random.below(4) {
                0 => i64::MAX.to_string(),
                1 => i64::MIN.to_string(),
                2 => "0".to_string(),
                _ => number(random, 18, 0),
            };
            let source = match n.strip_prefix('-') {
                Some("9223372036854775808") => "(-9223372036854775807 - 1)".to_string(),
                Some(n) => format!("(-{n})"),
                None => n.clone(),
            };
            (Json::Number(n), source)
        }
        Type::Float => {
            let x: f64 = number(random, 6, 9).parse().unwrap();
            let x = x * 10f64.powi(random.below(40) as i32 - 13);
            // Up to here, it is written with a point. Without an exponent, that has all digits.
            let mut n = x.to_string();
            if x.abs() < 1e16 && !n.contains('.') {
                n += ".0";
            }
            (Json::Number(n), format!("({x:e})"))
        }
        Type::Decimal => {
            let places = random.below(3) * 7;
            let n = number(random, 20, places);
            (Json::Number(n.clone()), format!("({n}d)"))
        }
        Type::Bool => {
            let b = random.percent(50);
            (Json::Bool(b), b.to_string())
        }
        Type::String => {
            let text = text(random);
            let source = source_text(&text);
            (Json::String(text), source)
        }
        Type::Date => {
            let (month, day) = (1 + random.below(12), 1 + random.below(28));
            let text = format!("2026-{month:02}-{day:02}");
            (
                Json::String(text),
                format!("Date.new(2026, {month}, {day})"),
            )
        }
        Type::Time => {
            let (hour, second) = (random.below(24), random.below(60));
            let text = format!("1970-01-01T{hour:02}:00:{second:02}Z");
            let source = format!("Time.from_unix({})", hour * 3600 + second);
            (Json::String(text), source)
        }
        Type::Json => match random.below(4) {
            0 => (Json::Null, "Json.Null".to_string()),
            1 => {
                let (inner, source) = inner(random, &Type::List(Box::new(Type::Json)));
                (inner, format!("Json.Array({source})"))
            }
            2 => {
                let (inner, source) = inner(random, &Type::Map(Box::new(Type::Json)));
                (inner, format!("Json.Object({source})"))
            }
            _ => {
                let (inner, source) = inner(random, &Type::Decimal);
                (inner, format!("Json.Number({source})"))
            }
        },
        Type::List(ty) => {
            let (items, sources): (Vec<Json>, Vec<String>) =
                (0..count).map(|_| inner(random, ty)).unzip();
            (Json::Array(items), format!("[{}]", sources.join(", ")))
        }
        Type::Map(ty) => {
            let (mut fields, mut sources) = (Vec::new(), Vec::new());
            let start = random.below(STRINGS.len());
            for i in 0..count {
                let key = STRINGS[(start + i) % STRINGS.len()];
                let (value, source) = inner(random, ty);
                fields.push((key.to_string(), value));
                sources.push(format!("{}: {source}", source_text(key)));
            }
            let source = match sources.is_empty() {
                true => "[:]".to_string(),
                false => format!("[{}]", sources.join(", ")),
            };
            (Json::Object(fields), source)
        }
        Type::Option(ty) => match depth == 0 || random.percent(30) {
            true => (Json::Null, "None".to_string()),
            false => {
                let (value, source) = inner(random, ty);
                (value, format!("Some({source})"))
            }
        },
        Type::Struct(id, given) => {
            let (mut fields, mut sources) = (Vec::new(), Vec::new());
            for (i, ty) in decls[*id].fields.iter().enumerate() {
                let (value, source) = inner(random, &ty.with(given.as_deref()));
                fields.push((decls[*id].names[i].clone(), value));
                sources.push(format!("f{i}: {source}"));
            }
            let source = format!("S{id} {{ {} }}", sources.join(", "));
            (Json::Object(fields), source)
        }
        Type::Enum(id) => {
            let i = random.below(decls[*id].variants);
            let name = decls[*id].names[i].clone();
            (Json::String(name), format!("E{id}.V{i}"))
        }
        Type::Param => unreachable!("it stands for another type"),
    }
}

/// A String as it is written in a program.
fn source_text(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    let text = text.replace('\n', "\\n").replace('\t', "\\t");
    format!("\"{}\"", text.replace('$', "\\$"))
}

fn json_text(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('\n', "\\n").replace('\t', "\\t"))
}

impl Json {
    fn text(&self) -> String {
        match self {
            Json::Null => "null".to_string(),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) => n.clone(),
            Json::String(text) => json_text(text),
            Json::Array(items) => {
                let items: Vec<String> = items.iter().map(Json::text).collect();
                format!("[{}]", items.join(","))
            }
            Json::Object(fields) => {
                let fields = fields.iter();
                let fields = fields.map(|(key, v)| format!("{}:{}", json_text(key), v.text()));
                format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
            }
        }
    }

    /// As a value in Python. An object is a list of pairs there, because their order matters.
    fn python(&self) -> String {
        match self {
            Json::Null => "None".to_string(),
            Json::Bool(true) => "True".to_string(),
            Json::Bool(false) => "False".to_string(),
            Json::Number(n) => format!("Decimal('{n}')"),
            Json::String(text) => python_text(text),
            Json::Array(items) => {
                let items: Vec<String> = items.iter().map(Json::python).collect();
                format!("[{}]", items.join(", "))
            }
            Json::Object(fields) => {
                let fields = fields.iter();
                let fields = fields.map(|(k, v)| format!("({}, {})", python_text(k), v.python()));
                format!("Pairs([{}])", fields.collect::<Vec<_>>().join(", "))
            }
        }
    }
}

fn python_text(text: &str) -> String {
    let codes = text.chars().map(|c| format!("\\U{:08x}", c as u32));
    format!("'{}'", codes.collect::<String>())
}

/// Changes what does not matter: fields that are missing or that nobody knows, their order, and
/// how numbers are written.
fn disguise(json: &mut Json, ty: &Type, decls: &[Decl], random: &mut Random) {
    match (ty, json) {
        (Type::Int, Json::Number(n)) => match random.below(4) {
            0 => *n += ".0",
            1 => *n += "e0",
            _ => {}
        },
        (Type::List(ty), Json::Array(items)) => {
            for item in items {
                disguise(item, ty, decls, random);
            }
        }
        (Type::Map(ty), Json::Object(fields)) => {
            for (_, value) in fields {
                disguise(value, ty, decls, random);
            }
        }
        (Type::Option(_), Json::Null) => {}
        (Type::Option(ty), json) => disguise(json, ty, decls, random),
        (Type::Struct(id, given), Json::Object(fields)) => {
            let types: Vec<Type> = decls[*id]
                .fields
                .iter()
                .map(|ty| ty.with(given.as_deref()))
                .collect();
            for ((_, value), ty) in fields.iter_mut().zip(&types) {
                disguise(value, ty, decls, random);
            }
            let mut i = 0;
            fields.retain(|(_, value)| {
                i += 1;
                let is_none = matches!(types[i - 1], Type::Option(_)) && *value == Json::Null;
                !is_none || random.percent(50)
            });
            if random.percent(30) {
                let at = random.below(fields.len() + 1);
                fields.insert(at, ("other".to_string(), Json::Array(vec![Json::Null])));
            }
            if random.percent(50) {
                fields.reverse();
            }
        }
        _ => {}
    }
}

/// A place in a value.
struct Place {
    /// How to get there: by position in a list or in the fields.
    steps: Vec<usize>,
    /// How messages name it.
    name: String,
    /// Without the Option that this can be in.
    ty: Type,
    is_optional: bool,
    is_field: bool,
}

/// Adds `at` and everything in it. `json` is the value there.
fn places(json: &Json, mut at: Place, decls: &[Decl], all: &mut Vec<Place>) {
    while let Type::Option(ty) = at.ty {
        at.ty = *ty;
        at.is_optional = true;
    }
    let mut add = |i: usize, name: String, ty: Type, is_field: bool, json: &Json| {
        let mut steps = at.steps.clone();
        steps.push(i);
        let place = Place {
            steps,
            name: at.name.clone() + &name,
            ty,
            is_optional: false,
            is_field,
        };
        places(json, place, decls, all);
    };
    match (&at.ty, json) {
        (Type::List(ty), Json::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                add(i, format!("[{i}]"), (**ty).clone(), false, item);
            }
        }
        (Type::Map(ty), Json::Object(fields)) => {
            for (i, (key, value)) in fields.iter().enumerate() {
                let name = format!("[{}]", json_text(key));
                add(i, name, (**ty).clone(), false, value);
            }
        }
        (Type::Struct(id, given), Json::Object(fields)) => {
            let dot = if at.name.is_empty() { "" } else { "." };
            for (i, (key, value)) in fields.iter().enumerate() {
                let ty = decls[*id].fields[i].with(given.as_deref());
                let name = match is_plain(key) {
                    true => format!("{dot}{key}"),
                    false => format!("[{}]", json_text(key)),
                };
                add(i, name, ty, true, value);
            }
        }
        _ => {}
    }
    all.push(at);
}

/// Puts something wrong in one place, and gives what the program has to say about it. That is
/// nothing if this turns out to be right.
fn break_at(json: &mut Json, place: &Place, decls: &[Decl], random: &mut Random) -> Option<String> {
    if let (Type::Json, false) = (&place.ty, place.is_field) {
        return None;
    }
    let goes_missing = place.is_field && !place.is_optional && random.percent(25);
    let mut now = json;
    for (i, &step) in place.steps.iter().enumerate() {
        now = match now {
            Json::Object(fields) if goes_missing && i + 1 == place.steps.len() => {
                fields.remove(step);
                return Some(format!("{}: missing", place.name));
            }
            Json::Array(items) => &mut items[step],
            Json::Object(fields) => &mut fields[step].1,
            _ => unreachable!("nothing is in there"),
        };
    }
    let wrong = match random.below(6) {
        0 => Json::Null,
        1 => Json::Bool(true),
        2 => Json::Number(
            random
                .pick(&["0.5", "9223372036854775808", "-1e20"])
                .to_string(),
        ),
        3 => Json::String(random.pick(&["secret", "V0"]).to_string()),
        4 => Json::Array(vec![Json::Bool(true)]),
        _ => Json::Object(vec![("secret".to_string(), Json::Null)]),
    };
    let expected = match &place.ty {
        Type::Int => "a whole number",
        Type::Enum(id) => &any_of(&decls[*id].names),
        Type::Float | Type::Decimal => "a number",
        Type::Bool => "a boolean",
        Type::String => "a text",
        Type::Date => "a date such as 2026-12-24",
        Type::Time => "a time such as 2026-12-24T09:30:00Z",
        Type::List(_) => "a list",
        Type::Map(_) | Type::Struct(..) => "an object",
        Type::Json | Type::Option(_) | Type::Param => return None,
    };
    let found = match (&wrong, &place.ty) {
        (Json::Null, _) if place.is_optional => return None,
        (Json::Null, _) => "null",
        (Json::Bool(_), Type::Bool) => return None,
        (Json::Bool(_), _) => "a boolean",
        (Json::Number(n), Type::Int) if n == "0.5" => "a fraction",
        (Json::Number(_), Type::Int) => "one that is too large",
        (Json::Number(_), Type::Float | Type::Decimal) => return None,
        (Json::Number(_), _) => "a number",
        (Json::String(_), Type::String) => return None,
        (Json::String(text), Type::Enum(id)) if decls[*id].names.contains(text) => return None,
        (Json::String(_), Type::Date | Type::Time | Type::Enum(_)) => "another text",
        (Json::String(_), _) => "a text",
        (Json::Array(_), Type::List(_)) => return None,
        (Json::Array(_), _) => "a list",
        (Json::Object(_), Type::Map(_) | Type::Struct(..)) => return None,
        (Json::Object(_), _) => "an object",
    };
    *now = wrong;
    let colon = if place.name.is_empty() { "" } else { ": " };
    let name = &place.name;
    Some(format!("{name}{colon}expected {expected}, found {found}"))
}

/// `"a", "b" or "c"`
fn any_of(names: &[String]) -> String {
    let mut names: Vec<String> = names.iter().map(|name| json_text(name)).collect();
    let last = names.pop().unwrap();
    match names.is_empty() {
        true => last,
        false => format!("{} or {last}", names.join(", ")),
    }
}

/// The types of a program, and which of them it is about.
fn types(random: &mut Random) -> (Vec<Decl>, Type) {
    let mut decls: Vec<Decl> = Vec::new();
    let count = 1 + random.below(5);
    for id in 0..count {
        if id + 1 < count && random.percent(35) {
            let variants = 1 + random.below(4);
            decls.push(Decl {
                variants,
                names: names(random, 'V', variants),
                ..Decl::default()
            });
            continue;
        }
        let generic = random.percent(40);
        let mut fields = Vec::new();
        for _ in 0..1 + random.below(4) {
            fields.push(Type::random(random, &decls, generic, 2));
        }
        if generic {
            fields.push(Type::Param);
        } else if random.percent(30) {
            fields.push(Type::List(Box::new(Type::Struct(id, None))));
        }
        decls.push(Decl {
            generic,
            names: names(random, 'f', fields.len()),
            fields,
            variants: 0,
        });
    }
    let id = decls.len() - 1;
    let given = decls[id].generic;
    let given = given.then(|| Box::new(Type::random(random, &decls[..id], false, 2)));
    let ty = Type::Struct(id, given);
    let whole = match random.below(4) {
        0 => Type::List(Box::new(ty)),
        1 => Type::Map(Box::new(ty)),
        _ => ty,
    };
    (decls, whole)
}

fn program(decls: &[Decl], ty: &Type, source: &str) -> String {
    let mut text = String::new();
    for (id, decl) in decls.iter().enumerate() {
        let other_name = |own: String, i: usize| match decl.names[i] == own {
            true => String::new(),
            false => format!(" as {}", source_text(&decl.names[i])),
        };
        if decl.variants > 0 {
            text += &format!("enum E{id}: ToJson + FromJson {{\n");
            for i in 0..decl.variants {
                text += &format!("    V{i}{}\n", other_name(format!("V{i}"), i));
            }
            text += "}\n\n";
            continue;
        }
        let params = if decl.generic {
            "<T: ToJson + FromJson>"
        } else {
            ""
        };
        text += &format!("struct S{id}{params}: ToJson + FromJson {{\n");
        for (i, ty) in decl.fields.iter().enumerate() {
            let other_name = other_name(format!("f{i}"), i);
            text += &format!("    f{i}: {}{other_name}\n", ty.name());
        }
        text += "}\n\n";
    }
    let name = ty.name();
    text + &format!(
        r#"fn read(text: String) -> Result<{name}, String> {{
    return Ok(from_json(text.parse_json()?)?)
}}

fn main() {{
    let value: {name} = {source}
    print(to_json(value))
    match File.read("lines.txt") {{
        Ok(text) => {{
            for line in text.split("\n") {{
                match read(line) {{
                    Ok(value) => print(to_json(value))
                    Err(why) => print(why)
                }}
            }}
        }}
        Err(error) => print(error)
    }}
}}
"#
    )
}

/// What was tried, so that the test can tell whether that was enough.
#[derive(Debug, Default)]
struct Seen {
    programs: usize,
    values: usize,
    broken: usize,
    missing: usize,
    /// How many of them were in an enum, and how many at a place with another name.
    in_enum: usize,
    renamed: usize,
    deepest: usize,
    /// JSON from the programs, with the same values as they are written in Python.
    python: Vec<(String, String)>,
}

fn try_types(seed: u64, seen: &mut Seen) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let (decls, ty) = types(&mut random);
    let (json, source) = value(&ty, &decls, &mut random, 4);
    let mut lines = Vec::new();
    let mut expected = vec![json.text()];
    seen.python.push((json.text(), json.python()));
    for _ in 0..6 {
        let (json, _) = value(&ty, &decls, &mut random, 4);
        lines.push(json.text());
        expected.push(json.text());
        seen.python.push((json.text(), json.python()));
        let mut other = json.clone();
        disguise(&mut other, &ty, &decls, &mut random);
        lines.push(other.text());
        expected.push(json.text());
        seen.values += 2;

        let mut all = Vec::new();
        let start = Place {
            steps: Vec::new(),
            name: String::new(),
            ty: ty.clone(),
            is_optional: false,
            is_field: false,
        };
        places(&json, start, &decls, &mut all);
        for _ in 0..10 {
            let place = &all[random.below(all.len())];
            let mut broken = json.clone();
            let Some(message) = break_at(&mut broken, place, &decls, &mut random) else {
                continue;
            };
            seen.broken += 1;
            seen.missing += usize::from(message.ends_with("missing"));
            seen.in_enum += usize::from(matches!(place.ty, Type::Enum(_)));
            let last = place.name.rsplit('.').next().unwrap();
            let is_own = last.len() == 2 && last.starts_with('f');
            seen.renamed += usize::from(place.is_field && !is_own);
            seen.deepest = seen.deepest.max(place.steps.len());
            lines.push(broken.text());
            expected.push(message);
        }
    }
    let source = program(&decls, &ty, &source);
    let files = [
        ("main.cns", source.as_str()),
        ("lines.txt", &lines.join("\n")),
    ];
    let dir = folder(&format!("random_{seed}"), &files);
    let (code, out, err) = cns(&dir, &["run", "main.cns"]);
    if err.contains("is too large") {
        return;
    }
    assert_eq!((code, err.as_str()), (0, ""), "seed {seed}\n{source}");
    let found: Vec<&str> = out.lines().collect();
    for (i, (found, expected)) in found.iter().zip(&expected).enumerate() {
        let line = if i == 0 { "the value" } else { &lines[i - 1] };
        assert_eq!(found, expected, "seed {seed}, for {line}\n{source}");
    }
    assert_eq!(found.len(), expected.len(), "seed {seed}");
    seen.programs += 1;
    std::fs::remove_dir_all(dir).unwrap();
}

/// Compares each line of JSON with the value behind the tab. Shows how many there were.
const PYTHON: &str = r#"
import json, sys
from decimal import Decimal
class Pairs(list): pass
count = 0
for line in sys.stdin.buffer.read().decode().split("\n"):
    text, value = line.split("\t")
    read = json.loads(text, parse_int=Decimal, parse_float=Decimal, object_pairs_hook=Pairs)
    # Each with its number of digits behind the point.
    if repr(read) != repr(eval(value)):
        sys.exit(f"{text} is {read!r}")
    count += 1
print(count)
"#;

fn python(values: &[(String, String)]) -> Option<String> {
    let mut python = Command::new("python3")
        .args(["-I", "-c", PYTHON])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let lines = values
        .iter()
        .map(|(json, value)| format!("{json}\t{value}"));
    let lines = lines.collect::<Vec<_>>().join("\n");
    let mut input = python.stdin.take().unwrap();
    input.write_all(lines.as_bytes()).unwrap();
    drop(input);
    let output = python.wait_with_output().unwrap();
    Some(String::from_utf8(output.stdout).unwrap())
}

#[test]
fn random_types_go_into_json_and_back() {
    const THREADS: u64 = 4;
    let run = |thread: u64| {
        let mut seen = Seen::default();
        for seed in 1..=100 {
            try_types(seed * THREADS + thread, &mut seen);
        }
        seen
    };
    let all: Vec<Seen> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS).map(|i| scope.spawn(move || run(i))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut values = Vec::new();
    for mut seen in all {
        values.append(&mut seen.python);
        println!("{seen:?}");
        assert!(seen.programs > 80 && seen.values > 1000);
        assert!(seen.broken > 1500 && seen.missing > 150 && seen.deepest > 5);
        assert!(seen.in_enum > 50 && seen.renamed > 100);
    }
    match python(&values) {
        Some(count) => assert_eq!(count.trim(), values.len().to_string()),
        None => eprintln!("there is no Python here, so this is not tested"),
    }
}
