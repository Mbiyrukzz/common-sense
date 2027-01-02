//! Makes `classes.txt` from what Godot says about itself. This is only needed for a new version of Godot:
//!
//!     godot --headless --dump-extension-api
//!     cargo run -p cns-godot --example list -- extension_api.json > crates/cns-godot/classes.txt

use std::collections::HashSet;
use std::fmt::Write;
use std::{env, fs};

use serde_json::Value;

/// What the first lines of the list say.
const HEAD: &str = "\
# The classes of Godot, and what their functions get and give. This is from Godot itself: `cargo run --example list` in
# this folder has made it, and `src/lib.rs` says what stands where.
#
# Copyright (c) 2014-present Godot Engine contributors (see AUTHORS.md in https://github.com/godotengine/godot).
# Copyright (c) 2007-2014 Juan Linietsky, Ariel Manzur.
#
# Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
# documentation files (the \"Software\"), to deal in the Software without restriction, including without limitation the
# rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
# persons to whom the Software is furnished to do so, subject to the following conditions:
#
# The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
# Software.
#
# THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
# WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
# COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
# OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
";

fn main() {
    let path = env::args()
        .nth(1)
        .expect("name the file that Godot has written");
    let all = fs::read_to_string(path).expect("the file can be read");
    let all: Value = serde_json::from_str(&all).expect("Godot writes JSON");
    let header = &all["header"];
    println!(
        "{HEAD}version {}.{}",
        header["version_major"], header["version_minor"]
    );
    for names in list(&all["global_enums"]) {
        println!("{}", names_of(names));
    }
    // Functions only use this one of those that belong to a type which is no class. The others have the same names in them.
    let vectors = list(&all["builtin_classes"]).filter(|one| one["name"] == "Vector3");
    for axis in vectors.flat_map(|one| list(&one["enums"])) {
        println!("{}", names_of(axis).replacen('+', "+Vector3.", 1));
    }
    let single: HashSet<&str> = list(&all["singletons"])
        .map(|one| text(&one["type"]))
        .collect();
    for class in list(&all["classes"]) {
        let name = text(&class["name"]);
        let parent = class["inherits"].as_str().unwrap_or("-");
        let marks = marks(&[
            ('c', class["is_refcounted"] == true),
            ('m', class["is_instantiable"] == true),
            ('e', class["api_type"] == "editor"),
            ('s', single.contains(name)),
        ]);
        println!("={name}\t{parent}\t{marks}");
        for names in list(&class["enums"]) {
            println!("{}", names_of(names));
        }
        // These are only numbers.
        let others = names_and_numbers(&class["constants"]);
        if !others.is_empty() {
            println!("+\t{others}");
        }
        for func in list(&class["methods"]) {
            let marks = self::marks(&[
                ('s', func["is_static"] == true),
                ('v', func["is_virtual"] == true),
                ('o', func["is_vararg"] == true),
            ]);
            let gives = match func.get("return_value") {
                Some(gives) => with_form(gives),
                None => "-".to_string(),
            };
            let mut line = format!("{}\t{marks}{}\t{gives}", text(&func["name"]), func["hash"]);
            for param in list(&func["arguments"]) {
                let _ = write!(line, "\t{} {}", text(&param["name"]), with_form(param));
                if let Some(usual) = param["default_value"].as_str() {
                    let _ = write!(line, "={usual}");
                }
            }
            println!("{line}");
        }
    }
}

/// A kind of numbers with their names.
fn names_of(all: &Value) -> String {
    let marks = marks(&[('b', all["is_bitfield"] == true)]);
    let values = names_and_numbers(&all["values"]);
    format!("+{}\t{marks}{values}", text(&all["name"]))
}

fn names_and_numbers(all: &Value) -> String {
    let each = |one: &Value| format!("\t{} {}", text(&one["name"]), one["value"]);
    list(all).map(each).collect()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> &str {
    value.as_str().expect("this is a text")
}

fn marks(all: &[(char, bool)]) -> String {
    all.iter()
        .filter(|(_, is_set)| *is_set)
        .map(|(mark, _)| mark)
        .collect()
}

/// A type, and what else is known about its values, such as that a number has 32 bits.
fn with_form(value: &Value) -> String {
    let name = text(&value["type"]);
    match value["meta"].as_str() {
        // A Float has more digits than either, and an Int as many as this one.
        None | Some("float" | "double" | "int64") => name.to_string(),
        Some(form) => format!("{name}:{form}"),
    }
}
