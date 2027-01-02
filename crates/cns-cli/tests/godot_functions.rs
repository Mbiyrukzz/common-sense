//! Programs that call each function of Godot that can be called, with everything that it takes and with as little as it needs. This
//! looks whether all of it compiles, also the C. What the calls do is tried in `native_godot.rs`.

// It needs a C compiler by this name.
#![cfg(unix)]

use std::fmt::Write;
use std::path::Path;
use std::process::{Command, Output};

use cns_godot::{Class, Classes, Function, GROUPS, Param, Usual, Value};

/// How many calls are in one function of the program.
const TOGETHER: usize = 50;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether a program can name this class.
fn is_known(class: &Class) -> bool {
    !class.is_for_editor
}

/// What has such objects. `godot.Script` is the trait, so a program cannot name the class. But it can have an object of one that belongs to
/// it.
fn with_name(id: usize) -> usize {
    let classes = Classes::all();
    match classes.get(id).name {
        "Script" => classes.named("GDScript").unwrap(),
        _ => id,
    }
}

/// Some value of this type. Nothing if there is none for it yet.
fn any(value: Value) -> Option<String> {
    let classes = Classes::all();
    Some(match value {
        Value::Whole(_) => "1".to_string(),
        Value::Float => "0.5".to_string(),
        Value::Bool => "true".to_string(),
        Value::Text(_) => "\"${1}\"".to_string(),
        Value::Group(group) => format!("any_{}()", group.name.to_lowercase()),
        Value::Object(class) if is_known(classes.get(class)) => {
            format!("any_{}()", with_name(class))
        }
        Value::Named(kind) => {
            let kind = classes.kind(kind);
            let class = match kind.class {
                "" => String::new(),
                class => format!("{class}."),
            };
            format!("godot.{class}{}.from(1)", kind.name)
        }
        Value::Rid => "any_rid()".to_string(),
        Value::Bytes => "\"a\".to_bytes()".to_string(),
        Value::List(_, of) => format!("[{}]", any(*of)?),
        Value::Any => "any_variant()".to_string(),
        Value::Dictionary => "any_dictionary()".to_string(),
        Value::Callable => "any_callable()".to_string(),
        Value::Signal => "any_signal()".to_string(),
        // Only the editor has these.
        Value::Object(_) | Value::Other(_) => return None,
    })
}

/// The arguments of a call with so many of them, if that is possible.
fn args(params: &[Param], count: usize) -> Option<String> {
    let (given, others) = params.split_at(count);
    if others.iter().any(|param| param.usual == Some(Usual::Other)) {
        return None;
    }
    let given: Option<Vec<String>> = given.iter().map(|param| any(param.value)).collect();
    Some(given?.join(", "))
}

/// The calls of a function, which are two if something can be left out.
fn calls(on: &str, func: &Function) -> Vec<String> {
    if func.is_virtual || func.gives.is_some_and(|gives| !gives.is_known()) {
        return Vec::new();
    }
    let least = func
        .params
        .iter()
        .filter(|param| param.usual.is_none())
        .count();
    let mut counts = vec![least, func.params.len()];
    counts.dedup();
    let start = if func.gives.is_some() { "let _ = " } else { "" };
    let all = counts
        .into_iter()
        .filter_map(|count| args(&func.params, count));
    all.map(|args| format!("    {start}{on}.{}({args})\n", func.name))
        .collect()
}

fn run(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    output
}

#[test]
fn each_function_that_can_be_called_compiles() {
    let classes = Classes::all();
    let mut source = "import godot\n\n".to_string();
    // None of them ever gives something, but only Godot could know that.
    let mut value = |name: &str, ty: &str| {
        let _ = write!(
            source,
            "fn any_{name}() -> {ty} {{ return any_{name}() }}\n\n"
        );
    };
    for name in ["RID", "Variant", "Dictionary", "Callable", "Signal"] {
        value(&name.to_lowercase(), &format!("godot.{name}"));
    }
    for group in &GROUPS {
        let is_vector = group.name.starts_with("Vector") && !group.is_whole;
        let module = if is_vector { "" } else { "godot." };
        value(
            &group.name.to_lowercase(),
            &format!("{module}{}", group.name),
        );
    }
    for id in (0..classes.count()).filter(|&id| is_known(classes.get(id)) && with_name(id) == id) {
        value(&id.to_string(), &format!("godot.{}", classes.get(id).name));
    }

    let (mut possible, mut all) = (0, 0);
    let mut lines = Vec::new();
    for id in 0..classes.count() {
        let class = classes.get(id);
        if class.is_for_editor {
            continue;
        }
        for func in classes.functions(id).iter().filter(|func| !func.is_virtual) {
            let is_on_class = func.is_static || class.is_single;
            let on = match is_on_class {
                true => format!("godot.{}", class.name),
                false => format!("any_{}()", with_name(id)),
            };
            let calls = calls(&on, func);
            all += 1;
            possible += usize::from(!calls.is_empty());
            lines.extend(calls);
        }
    }
    let parts = lines.chunks(TOGETHER);
    for (i, part) in parts.clone().enumerate() {
        let _ = write!(source, "fn part_{i}() {{\n{}}}\n\n", part.concat());
    }
    let called: String = (0..parts.len())
        .map(|i| format!("            part_{i}()\n"))
        .collect();
    let _ = write!(
        source,
        "struct Caller: godot.Script {{\n    node: godot.Node\n\n    \
         fn new(node: godot.Node) -> Caller {{ return Caller {{ node: node }} }}\n\n    \
         fn ready(self) {{\n        if self.node.get_child_count() == 1 {{\n{called}        }}\n    }}\n}}\n"
    );

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("godot_functions");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let manifest = "[package]\nname = \"all\"\n\n[godot]\n";
    std::fs::write(dir.join("common.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/all.cns"), source).unwrap();
    let mut cns = Command::new(env!("CARGO_BIN_EXE_cns"));
    run(cns.args(["build", "--c", "made"]).current_dir(&dir));

    let files = std::fs::read_dir(dir.join("made")).unwrap();
    let files = files.map(|entry| entry.unwrap().path());
    let files = files.filter(|path| path.extension().is_some_and(|end| end == "c"));
    let compiler = std::env::var("CC").unwrap_or("cc".to_string());
    let mut words = compiler.split_whitespace();
    let mut cc = Command::new(words.next().unwrap());
    cc.args(words).args([
        "-std=gnu11",
        "-fexceptions",
        "-fsyntax-only",
        "-Wall",
        "-Werror",
        "-Wno-unused",
    ]);
    run(cc.args(files).current_dir(dir.join("made")));

    // The language reference and the list of steps in `docs` have these numbers.
    assert_eq!((possible, all), (15_224, 15_227));
}
