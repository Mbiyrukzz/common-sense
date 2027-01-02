//! The classes of Godot with their functions, for programs that `import godot`.
//!
//! Godot itself writes a list of all that it has. `classes.txt` is what we need of it, and the program in `examples` makes that. Each line
//! has several parts, with a tab between them:
//!
//! - For a class, its name after a `=`, the class that it belongs to or `-`, and some marks: `c` if Godot counts who uses an object of
//!   it, `m` if one can make them, `e` if only the editor has it, and `s` if there is one object that everybody knows by this name.
//! - Then follow its functions: the name, some marks with a number, the type of the result or `-`, and a name and type for each parameter.
//!   The marks are `s` if it belongs to no object, `v` if Godot calls it and scripts can write it, and `o` if it takes any number of values.
//!   Godot wants to have the number when we ask for a function, so that it is surely the one that was meant.
//! - Before its functions, a class has its names for numbers, if there are any: a kind of them after a `+`, the mark `b` if several can be
//!   together, and each name with its number. Numbers that belong to no kind have nothing after the `+`. Those that belong to no class
//!   are in front of the first one.

use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

use cns_bytecode::Whole;
use flate2::read::GzDecoder;

const PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/classes.gz"));

/// A class, by its position in the list.
pub type ClassId = usize;

/// The class that all others belong to. It can be of any kind.
pub const OBJECT: &str = "Object";

/// The class of everything that can be in a scene.
pub const NODE: &str = "Node";

/// A kind of numbers that have names, by its position.
pub type KindId = usize;

/// Numbers that belong together, such as a vector or a colour. Here, it is a struct with the same fields: `std/vectors` in `cns-syntax`
/// has the vectors with Floats, and `std/godot.cns` has all others.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub name: &'static str,
    /// What Godot has for this type in `Variant.Type`.
    pub number: u8,
    /// How many numbers it has. In Godot, all of them have 32 bits.
    pub count: usize,
    /// Whether they are whole.
    pub is_whole: bool,
    /// Whether the first nine are three vectors that are the columns of a table. Godot keeps its rows.
    pub is_turned: bool,
}

/// All of them.
pub static GROUPS: [Group; 16] = [
    Group::new("Vector2", 5, 2),
    Group::new("Vector3", 9, 3),
    Group::new("Vector4", 12, 4),
    Group::new("Vector2i", 6, 2).whole(),
    Group::new("Vector3i", 10, 3).whole(),
    Group::new("Vector4i", 13, 4).whole(),
    Group::new("Rect2", 7, 4),
    Group::new("Rect2i", 8, 4).whole(),
    Group::new("AABB", 16, 6),
    Group::new("Plane", 14, 4),
    Group::new("Quaternion", 15, 4),
    Group::new("Basis", 17, 9).turned(),
    Group::new("Transform2D", 11, 6),
    Group::new("Transform3D", 18, 12).turned(),
    Group::new("Projection", 19, 16),
    Group::new("Color", 20, 4),
];

impl Group {
    const fn new(name: &'static str, number: u8, count: usize) -> Group {
        Group {
            name,
            number,
            count,
            is_whole: false,
            is_turned: false,
        }
    }

    const fn whole(mut self) -> Group {
        self.is_whole = true;
        self
    }

    const fn turned(mut self) -> Group {
        self.is_turned = true;
        self
    }

    /// The one with this name.
    pub fn named(name: &str) -> Option<&'static Group> {
        GROUPS.iter().find(|group| group.name == name)
    }

    /// The place in Godot for the number that is at this place here.
    pub fn place(&self, at: usize) -> usize {
        match self.is_turned && at < 9 {
            true => at % 3 * 3 + at / 3,
            false => at,
        }
    }

    /// The numbers in a text such as `Color(1, 1, 1, 1)`, in the order of the fields here.
    fn read(&self, text: &str) -> Option<Vec<f64>> {
        let inside = text.strip_prefix(self.name)?;
        let inside = inside.strip_prefix('(')?.strip_suffix(')')?;
        let all = inside.split(',').map(|part| part.trim().parse().ok());
        let all: Vec<f64> = all.collect::<Option<_>>()?;
        let there = (0..self.count).map(|at| all.get(self.place(at)).copied());
        there
            .collect::<Option<_>>()
            .filter(|_| all.len() == self.count)
    }
}

/// What Godot has for an Int in `Variant.Type`.
pub const INT: u8 = 2;
/// The same for an Array. Its packed arrays have the numbers after that.
pub const ARRAY: u8 = 28;
/// The same for Bytes.
pub const BYTES: u8 = 29;

/// For a value that can have any of these types. Godot has no number for that, as such a value says itself which one it has.
pub const ANYTHING: u8 = 64;

/// All types that a value can have which can be anything, by their numbers in `Variant.Type`. The enum `Variant` in `std/godot.cns` has
/// the same order.
const TYPES: [&str; 39] = [
    "Nil",
    "bool",
    "int",
    "float",
    "String",
    "Vector2",
    "Vector2i",
    "Rect2",
    "Rect2i",
    "Vector3",
    "Vector3i",
    "Transform2D",
    "Vector4",
    "Vector4i",
    "Plane",
    "Quaternion",
    "AABB",
    "Basis",
    "Transform3D",
    "Projection",
    "Color",
    "StringName",
    "NodePath",
    "RID",
    "Object",
    "Callable",
    "Signal",
    "Dictionary",
    "Array",
    "PackedByteArray",
    "PackedInt32Array",
    "PackedInt64Array",
    "PackedFloat32Array",
    "PackedFloat64Array",
    "PackedStringArray",
    "PackedVector2Array",
    "PackedVector3Array",
    "PackedColorArray",
    "PackedVector4Array",
];

/// How a type ends if the object has to be there.
const NEEDED: &str = ":required";

/// All classes.
pub struct Classes {
    /// Such as `4.8`. A game needs at least this one.
    pub version: &'static str,
    all: Vec<Class>,
    ids: HashMap<&'static str, ClassId>,
    kinds: Vec<Kind>,
    /// By the name of the class and its own. Those without a class have an empty one.
    kind_ids: HashMap<(&'static str, &'static str), KindId>,
    /// All names for numbers, in the same way.
    numbers: HashMap<(&'static str, &'static str), Number>,
}

/// Numbers that have names, such as the keys of a keyboard.
#[derive(Debug)]
pub struct Kind {
    /// The name of the class, or an empty one.
    pub class: &'static str,
    pub name: &'static str,
    /// Whether several can be together in one number.
    pub is_set: bool,
    /// In the order of Godot. Two names can have the same number.
    pub names: Vec<(&'static str, i64)>,
}

/// What a name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Number {
    /// Nothing if it is only a number.
    pub kind: Option<KindId>,
    pub value: i64,
}

pub struct Class {
    pub name: &'static str,
    /// The one that it belongs to. All objects of this class are also objects of that one.
    pub parent: Option<ClassId>,
    /// Whether an object goes away with the last one that uses it. All others stay until somebody frees them. An `Object` can be both,
    /// so a program counts who uses it.
    pub is_counted: bool,
    pub can_be_made: bool,
    /// Whether it is missing in a finished game.
    pub is_for_editor: bool,
    /// Whether its functions are called by the name of the class, as there is only one object.
    pub is_single: bool,
    /// The lines with its functions.
    lines: &'static str,
    /// Most programs only need a few classes, so their lines are only read then.
    functions: OnceLock<Vec<Function>>,
}

#[derive(Debug)]
pub struct Function {
    /// As in Godot. If Godot calls it, this starts with a `_`.
    pub name: &'static str,
    pub is_static: bool,
    /// Whether Godot calls it, and scripts write it.
    pub is_virtual: bool,
    /// Whether it takes any number of values, as a List after the others. That is the last one of `params`.
    pub is_open: bool,
    /// What Godot wants to have with the name.
    pub hash: u32,
    pub gives: Option<Value>,
    /// Whether an object that it gives is always there. Most can also give none.
    pub gives_always: bool,
    pub params: Vec<Param>,
}

#[derive(Debug)]
pub struct Param {
    pub name: &'static str,
    pub value: Value,
    /// Whether it has to be an object. Most can also be none.
    pub is_needed: bool,
    /// What Godot takes if a call ends before this one.
    pub usual: Option<Usual>,
}

/// The type of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    /// Godot passes all of them with 64 bits, but some have to fit into fewer.
    Whole(Whole),
    Float,
    Bool,
    Text(Text),
    Group(&'static Group),
    Object(ClassId),
    /// A whole number that can have a name.
    Named(KindId),
    /// Something inside of Godot, which only Godot knows.
    Rid,
    Bytes,
    /// An array of these. The number says which type that is in `Variant.Type`: one of the packed ones, or `ARRAY`.
    List(u8, &'static Value),
    /// A value of any type, which is a `Variant`.
    Any,
    Dictionary,
    /// A function that somebody else can call.
    Callable,
    Signal,
    /// An address in C, and this is what Godot calls it. Only who extends Godot itself needs these.
    Other(&'static str),
}

impl Value {
    /// Its type in `Variant.Type`, or `ANYTHING`.
    pub fn number(self) -> u8 {
        match self {
            Value::Bool => 1,
            Value::Whole(_) | Value::Named(_) => INT,
            Value::Float => 3,
            Value::Text(Text::String) => 4,
            Value::Group(group) => group.number,
            Value::Text(Text::Name) => 21,
            Value::Text(Text::Path) => 22,
            Value::Rid => 23,
            Value::Object(_) => 24,
            Value::Callable => 25,
            Value::Signal => 26,
            Value::Dictionary => 27,
            Value::List(number, _) => number,
            Value::Bytes => BYTES,
            Value::Any => ANYTHING,
            Value::Other(_) => 0,
        }
    }

    /// Whether a program can have it.
    pub fn is_known(self) -> bool {
        match self {
            Value::Other(_) => false,
            Value::List(_, of) => of.is_known(),
            _ => true,
        }
    }
}

/// For Godot, these are different types. Here, all of them are a String.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Text {
    String,
    /// It is faster to compare two of these.
    Name,
    /// Where a node is, as seen from another one.
    Path,
}

/// What a parameter is if nobody says it.
#[derive(Clone, Debug, PartialEq)]
pub enum Usual {
    Whole(i64),
    Float(f64),
    Bool(bool),
    Text(&'static str),
    /// The numbers of a group, in the order of its fields.
    Group(Vec<f64>),
    /// No object, or an empty list and the like.
    Nothing,
    /// What a program cannot have.
    Other,
}

impl Classes {
    /// The list. The first call unpacks it.
    pub fn all() -> &'static Classes {
        static ALL: OnceLock<Classes> = OnceLock::new();
        ALL.get_or_init(|| {
            let mut text = String::new();
            let unpacked = GzDecoder::new(PACKED).read_to_string(&mut text);
            unpacked.expect("the build script has packed a text");
            // It is needed until the end.
            Classes::read(text.leak())
        })
    }

    fn read(text: &'static str) -> Classes {
        let is_note = |line: &&str| line.starts_with('#');
        let notes: usize = text
            .split_inclusive('\n')
            .take_while(is_note)
            .map(str::len)
            .sum();
        let mut parts = text[notes..].split("\n=");
        let first = parts.next().and_then(|part| part.strip_prefix("version "));
        let first = first.expect("the list starts with it");
        let (version, own) = first.split_once('\n').unwrap_or((first, ""));
        let parts: Vec<&str> = parts.collect();
        let name = |part: &&'static str| part.split('\t').next().unwrap_or_default();
        let ids = parts.iter().map(name).zip(0..);
        let ids: HashMap<&str, ClassId> = ids.collect();
        let mut kinds = Vec::new();
        let mut numbers = HashMap::new();
        read_numbers("", own, &mut kinds, &mut numbers);
        let all = parts.iter().map(|part| {
            let (head, lines) = part.split_once('\n').unwrap_or((part, ""));
            let lines = read_numbers(name(part), lines, &mut kinds, &mut numbers);
            let mut head = head.split('\t').skip(1);
            let parent = head.next().and_then(|name| ids.get(name).copied());
            let marks = head.next().unwrap_or_default();
            let is_any = name(part) == OBJECT;
            Class {
                name: name(part),
                parent,
                is_counted: marks.contains('c') || is_any,
                // Nobody would free it, and it can do nothing.
                can_be_made: marks.contains('m') && !is_any,
                is_for_editor: marks.contains('e'),
                is_single: marks.contains('s'),
                lines,
                functions: OnceLock::new(),
            }
        });
        let all = all.collect();
        let kind_ids = kinds.iter().zip(0..);
        let kind_ids = kind_ids.map(|(kind, id): (&Kind, _)| ((kind.class, kind.name), id));
        Classes {
            version,
            all,
            ids,
            kind_ids: kind_ids.collect(),
            kinds,
            numbers,
        }
    }

    /// The kind of numbers with this name in a class itself. Nothing stands for those that are in no class.
    pub fn kind_named(&self, class: &str, name: &str) -> Option<KindId> {
        self.kind_ids.get(&(class, name)).copied()
    }

    pub fn kind(&self, id: KindId) -> &Kind {
        &self.kinds[id]
    }

    pub fn kinds(&self) -> &[Kind] {
        &self.kinds
    }

    /// The names of all numbers in a class itself, or in none.
    pub fn numbers_of(&'static self, class: &str) -> impl Iterator<Item = &'static str> + use<> {
        let class = self.named(class).map_or("", |id| self.all[id].name);
        let names = self.numbers.keys().filter(move |(of, _)| *of == class);
        names.map(|(_, name)| *name)
    }

    /// What a name stands for in a class and all that it belongs to, or outside of them.
    pub fn number(&self, class: Option<ClassId>, name: &str) -> Option<Number> {
        let find = |class| self.numbers.get(&(class, name)).copied();
        match class {
            Some(class) => self.line(class).find_map(|id| find(self.all[id].name)),
            None => find(""),
        }
    }

    pub fn named(&self, name: &str) -> Option<ClassId> {
        self.ids.get(name).copied()
    }

    pub fn get(&self, id: ClassId) -> &Class {
        &self.all[id]
    }

    /// How many classes there are. Their numbers start at 0.
    pub fn count(&self) -> usize {
        self.all.len()
    }

    /// The names of all classes.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.all.iter().map(|class| class.name)
    }

    /// This class, and all that it belongs to.
    pub fn line(&self, id: ClassId) -> impl Iterator<Item = ClassId> + '_ {
        std::iter::successors(Some(id), |&id| self.all[id].parent)
    }

    /// Whether each object of a class is also one of the other.
    pub fn is_a(&self, id: ClassId, other: ClassId) -> bool {
        self.line(id).any(|id| id == other)
    }

    /// Whether objects of this class can be in a scene.
    pub fn is_node(&self, id: ClassId) -> bool {
        self.line(id).any(|id| self.all[id].name == NODE)
    }

    /// The functions that a class has itself, in the order of their names in Godot.
    pub fn functions(&self, id: ClassId) -> &[Function] {
        let class = &self.all[id];
        class.functions.get_or_init(|| {
            let lines = class.lines.lines();
            lines.map(|line| self.read_function(line)).collect()
        })
    }

    /// The function with this name that objects of a class have, and the class that it is from.
    pub fn function(&self, id: ClassId, name: &str) -> Option<(ClassId, &Function)> {
        self.line(id).find_map(|id| {
            let mut own = self.functions(id).iter();
            Some((id, own.find(|func| func.name == name)?))
        })
    }

    fn read_function(&self, line: &'static str) -> Function {
        let mut parts = line.split('\t');
        let mut next = || parts.next().unwrap_or_default();
        let (name, marks, gives) = (next(), next(), next());
        let (marks, hash) = marks.split_at(marks.find(|c: char| c.is_ascii_digit()).unwrap_or(0));
        let is_open = marks.contains('o');
        let others = is_open.then_some(Param {
            name: "values",
            value: Value::List(ARRAY, &Value::Any),
            is_needed: false,
            usual: Some(Usual::Nothing),
        });
        let params = parts.map(|part| {
            let (name, rest) = part.split_once(' ').unwrap_or((part, ""));
            let (ty, usual) = match rest.split_once('=') {
                Some((ty, usual)) => (ty, Some(usual)),
                None => (rest, None),
            };
            let value = self.value(ty);
            Param {
                name,
                value,
                is_needed: ty.ends_with(NEEDED),
                usual: usual.map(|text| Usual::read(value, text)),
            }
        });
        Function {
            name,
            is_static: marks.contains('s'),
            is_virtual: marks.contains('v'),
            is_open,
            hash: hash.parse().unwrap_or_default(),
            gives: (gives != "-").then(|| self.value(gives)),
            gives_always: gives.ends_with(NEEDED),
            params: params.chain(others).collect(),
        }
    }

    /// What a value can be that can be anything, by the number of its type. The first one is nothing.
    pub fn types(&self) -> impl Iterator<Item = Option<Value>> + '_ {
        let all = TYPES.iter().enumerate();
        all.map(|(number, name)| (number > 0).then(|| self.value(name)))
    }

    fn value(&self, ty: &'static str) -> Value {
        // There are only a few hundred of these.
        let list = |number, of: Value| match of {
            Value::Other(_) => Value::Other(ty),
            _ => Value::List(number, Box::leak(Box::new(of))),
        };
        if let Some(of) = ty.strip_prefix("typedarray::") {
            return list(ARRAY, self.value(of));
        }
        let (name, form) = match ty.split_once(':') {
            Some(("enum" | "bitfield", name)) => {
                let name = name.trim_start_matches(':');
                let parts = name.split_once('.').unwrap_or(("", name));
                let id = self.kind_ids.get(&parts).copied();
                return id.map_or(Value::Other(name), Value::Named);
            }
            // Others have a `::` in them, and then a name.
            Some((name, form)) if !form.starts_with(':') => (name, form),
            _ => (ty, ""),
        };
        match name {
            "int" => Value::Whole(match form {
                "int8" => Whole::Int8,
                "int16" => Whole::Int16,
                "int32" => Whole::Int32,
                "uint8" => Whole::UInt8,
                "uint16" => Whole::UInt16,
                "uint32" | "char32" => Whole::UInt32,
                "uint64" => Whole::UInt64,
                _ => Whole::Int,
            }),
            "float" => Value::Float,
            "bool" => Value::Bool,
            "String" => Value::Text(Text::String),
            "StringName" => Value::Text(Text::Name),
            "NodePath" => Value::Text(Text::Path),
            "RID" => Value::Rid,
            "Variant" => Value::Any,
            "Dictionary" => Value::Dictionary,
            "Callable" => Value::Callable,
            "Signal" => Value::Signal,
            "Array" => list(ARRAY, Value::Any),
            "PackedByteArray" => Value::Bytes,
            "PackedInt32Array" => list(30, Value::Whole(Whole::Int32)),
            "PackedInt64Array" => list(31, Value::Whole(Whole::Int)),
            "PackedFloat32Array" => list(32, Value::Float),
            "PackedFloat64Array" => list(33, Value::Float),
            "PackedStringArray" => list(34, Value::Text(Text::String)),
            "PackedVector2Array" => list(35, self.value("Vector2")),
            "PackedVector3Array" => list(36, self.value("Vector3")),
            "PackedColorArray" => list(37, self.value("Color")),
            "PackedVector4Array" => list(38, self.value("Vector4")),
            _ => match Group::named(name) {
                Some(group) => Value::Group(group),
                None => self.named(name).map_or(Value::Other(name), Value::Object),
            },
        }
    }
}

/// Reads the names for numbers at the start of these lines, and gives the lines after them.
fn read_numbers(
    class: &'static str,
    mut lines: &'static str,
    kinds: &mut Vec<Kind>,
    numbers: &mut HashMap<(&'static str, &'static str), Number>,
) -> &'static str {
    while let Some(rest) = lines.strip_prefix('+') {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        lines = after;
        let mut parts = line.split('\t');
        let (name, marks) = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        let names = parts.filter_map(|part| {
            let (name, value) = part.split_once(' ')?;
            Some((name, value.parse().ok()?))
        });
        let names: Vec<(&str, i64)> = names.collect();
        let kind = (!name.is_empty()).then_some(kinds.len());
        let all = names
            .iter()
            .map(|&(name, value)| ((class, name), Number { kind, value }));
        numbers.extend(all);
        // Such as `Variant.Type`, which is in no class.
        let (class, name) = name.split_once('.').unwrap_or((class, name));
        if kind.is_some() {
            kinds.push(Kind {
                class,
                name,
                is_set: marks.contains('b'),
                names,
            });
        }
    }
    lines
}

impl Usual {
    fn read(value: Value, text: &'static str) -> Usual {
        let found = match value {
            Value::Whole(_) | Value::Named(_) => text.parse().ok().map(Usual::Whole),
            Value::Float => text.parse().ok().map(Usual::Float),
            Value::Bool => text.parse().ok().map(Usual::Bool),
            // Such as `"a"`, `&"a"` or `NodePath("a")`. None of them has a quote in it.
            Value::Text(_) => text.split('"').nth(1).map(Usual::Text),
            Value::Group(group) => group.read(text).map(Usual::Group),
            // None of them is an empty one.
            Value::Object(_) | Value::Rid => {
                ["null", "RID()"].contains(&text).then_some(Usual::Nothing)
            }
            Value::Any if text == "null" => Some(Usual::Nothing),
            Value::Any => text.parse().ok().map(Usual::Whole),
            // Such as `[]`, `{}`, `Callable()`, `PackedByteArray()` or `Array[RID]([])`.
            Value::Bytes | Value::List(..) | Value::Dictionary | Value::Callable => {
                let is_empty = ["[]", "{}", "()", "([])"]
                    .iter()
                    .any(|end| text.ends_with(end));
                is_empty.then_some(Usual::Nothing)
            }
            Value::Signal | Value::Other(_) => None,
        };
        found.unwrap_or(Usual::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> ClassId {
        Classes::all().named(name).expect("Godot has this class")
    }

    fn group(name: &str) -> Value {
        Value::Group(Group::named(name).expect("Godot has this type"))
    }

    #[test]
    fn the_list_is_read_as_godot_has_written_it() {
        let all = Classes::all();
        assert_eq!(all.version, "4.8");
        assert_eq!(all.names().count(), 1069);
        let functions = || (0..all.count()).flat_map(|id| all.functions(id));
        assert_eq!(functions().count(), 17205);
        assert!(functions().all(|func| !func.name.is_empty() && func.hash != 0));
        // Everything that is left out of a call has a value, unless the type is missing.
        let params = functions().flat_map(|func| &func.params);
        for param in params.filter(|param| param.usual == Some(Usual::Other)) {
            assert!(matches!(param.value, Value::Other(_)), "{param:?}");
        }
        let object = named(OBJECT);
        assert!((0..all.count()).all(|id| all.is_a(id, object)));
    }

    #[test]
    fn classes_have_the_functions_of_those_they_belong_to() {
        let all = Classes::all();
        let (body, node) = (named("CharacterBody3D"), named(NODE));
        assert!(all.is_a(body, node) && all.is_node(body) && !all.is_a(node, body));
        assert!(!all.get(body).is_counted && all.get(named("InputEvent")).is_counted);
        assert!(all.get(body).can_be_made && !all.get(named("InputEvent")).can_be_made);
        assert!(all.get(named("Input")).is_single && !all.get(body).is_single);
        assert!(all.get(named("EditorPlugin")).is_for_editor);

        let (from, func) = all.function(body, "set_position").expect("it can be moved");
        assert_eq!(all.get(from).name, "Node3D");
        assert_eq!((func.hash, func.gives), (3460891852, None));
        assert_eq!(func.params[0].name, "position");
        assert_eq!(func.params[0].value, group("Vector3"));
        assert!(all.function(node, "set_position").is_none());

        let (_, func) = all
            .function(named("Input"), "get_vector")
            .expect("it is there");
        assert_eq!(func.params.len(), 5);
        assert_eq!(func.params[0].value, Value::Text(Text::Name));
        assert_eq!(func.params[0].usual, None);
        assert_eq!(func.params[4].usual, Some(Usual::Float(-1.0)));
        let (_, func) = all
            .function(body, "_process")
            .expect("scripts can write it");
        assert!(func.is_virtual && !func.is_static && !func.is_open);
        let (_, func) = all.function(body, "get_node").expect("it is there");
        assert_eq!(
            (func.gives, func.gives_always),
            (Some(Value::Object(node)), false)
        );
        let (_, func) = all.function(body, "add_child").expect("it is there");
        assert!(func.params[0].is_needed);
        let kind = all.kind_named(NODE, "InternalMode");
        assert_eq!(func.params[2].value, Value::Named(kind.unwrap()));
        assert_eq!(func.params[2].usual, Some(Usual::Whole(0)));
        let tree = all
            .function(named("SceneTree"), "create_tween")
            .expect("it is there");
        assert!(tree.1.gives_always && all.get(named("Tween")).is_counted);
    }

    #[test]
    fn numbers_have_the_names_that_godot_gives_them() {
        let all = Classes::all();
        let number = |class: Option<&str>, name| {
            let number = all.number(class.map(named), name)?;
            Some((number.kind.map(|kind| all.kind(kind).name), number.value))
        };
        assert_eq!(number(None, "KEY_SPACE"), Some((Some("Key"), 32)));
        assert_eq!(number(None, "OK"), Some((Some("Error"), 0)));
        // It is from a class that this one belongs to.
        let shading = Some((Some("ShadingMode"), 0));
        assert_eq!(
            number(Some("StandardMaterial3D"), "SHADING_MODE_UNSHADED"),
            shading
        );
        assert_eq!(number(Some(NODE), "NOTIFICATION_READY"), Some((None, 13)));
        assert_eq!(number(Some(NODE), "KEY_SPACE"), None);
        let held = all.kind(all.kind_named("", "KeyModifierMask").unwrap());
        assert!(held.is_set && held.names.iter().any(|(name, _)| *name == "KEY_MASK_CTRL"));
        // Each function only names what is there.
        for func in (0..all.count()).flat_map(|id| all.functions(id)) {
            let values = func
                .params
                .iter()
                .map(|param| param.value)
                .chain(func.gives);
            for value in values {
                assert!(
                    !matches!(value, Value::Other(name) if name.contains('.')),
                    "{func:?}"
                );
            }
        }
    }

    #[test]
    fn groups_have_the_numbers_that_godot_has_for_their_types() {
        let all = Classes::all();
        let kind = all.kind(all.kind_named("Variant", "Type").unwrap());
        for group in &GROUPS {
            let name = format!("TYPE_{}", group.name.to_uppercase());
            let number = kind.names.iter().find(|(known, _)| *known == name);
            assert_eq!(
                number.map(|(_, number)| *number),
                Some(group.number.into()),
                "{name}"
            );
            // Each place is there once.
            let mut places: Vec<usize> = (0..group.count).map(|at| group.place(at)).collect();
            places.sort();
            assert_eq!(places, (0..group.count).collect::<Vec<_>>());
        }
    }

    #[test]
    fn anything_has_the_types_of_godot() {
        let all = Classes::all();
        let kind = all.kind(all.kind_named("Variant", "Type").unwrap());
        // After the last one is only how many there are.
        assert_eq!(kind.names.len(), TYPES.len() + 1);
        for (number, name) in TYPES.iter().enumerate() {
            let (known, value) = kind.names[number];
            let known = known.strip_prefix("TYPE_").unwrap().replace('_', "");
            assert_eq!(
                (known.as_str(), value),
                (&name.to_uppercase()[..], number as i64)
            );
        }
        for (number, value) in all.types().enumerate().skip(1) {
            let value = value.unwrap();
            assert!(
                value.is_known() && usize::from(value.number()) == number,
                "{value:?}"
            );
        }
        let nodes = all.function(named(NODE), "get_children").unwrap().1;
        let node = Value::Object(named(NODE));
        assert_eq!(
            nodes.gives,
            Some(Value::List(ARRAY, Box::leak(Box::new(node))))
        );
        let (_, call) = all.function(named(OBJECT), "call").unwrap();
        assert!(call.is_open && call.params.len() == 2);
        // What is left has an address in C.
        let functions = (0..all.count()).filter(|&id| !all.get(id).is_for_editor);
        let functions = functions.flat_map(|id| all.functions(id));
        let functions = functions.filter(|func| !func.is_virtual);
        let left = functions.filter(|func| {
            let params = func.params.iter().map(|param| param.value);
            !params.chain(func.gives).all(Value::is_known)
        });
        assert_eq!(left.count(), 3);
    }

    #[test]
    fn what_a_call_leaves_out_is_read_by_its_type() {
        let read = |value, text| Usual::read(value, text);
        let text = Value::Text(Text::Name);
        assert_eq!(read(Value::Whole(Whole::Int), "-1"), Usual::Whole(-1));
        assert_eq!(read(Value::Bool, "true"), Usual::Bool(true));
        assert_eq!(read(text, "&\"Master\""), Usual::Text("Master"));
        assert_eq!(read(text, "NodePath(\"\")"), Usual::Text(""));
        let up = Usual::Group(vec![0.0, 1.0, 0.0]);
        assert_eq!(read(group("Vector3"), "Vector3(0, 1, 0)"), up);
        assert_eq!(read(group("Vector3"), "Vector3(0, 1)"), Usual::Other);
        // Godot writes down the rows of a table, and the fields here are its columns.
        let rows = "Basis(1, 2, 3, 4, 5, 6, 7, 8, 9)";
        let columns = [1.0, 4.0, 7.0, 2.0, 5.0, 8.0, 3.0, 6.0, 9.0];
        assert_eq!(read(group("Basis"), rows), Usual::Group(columns.to_vec()));
        assert_eq!(read(Value::Object(0), "null"), Usual::Nothing);
        assert_eq!(read(Value::Any, "null"), Usual::Nothing);
        assert_eq!(read(Value::Any, "0"), Usual::Whole(0));
        let ids = Value::List(ARRAY, &Value::Rid);
        assert_eq!(read(ids, "Array[RID]([])"), Usual::Nothing);
        assert_eq!(read(Value::Bytes, "PackedByteArray()"), Usual::Nothing);
        assert_eq!(read(Value::Other("void*"), "0"), Usual::Other);
    }
}
