//! Projects for Godot, as far as no Godot is needed: what the compiler says about scripts and calls, and what the commands do
//! there. `native_godot.rs` starts games.

use std::path::{Path, PathBuf};
use std::process::Command;

const MANIFEST: &str = "[package]\nname = \"game\"\n\n[godot]\n";

/// A folder of its own for a test, with these files in it.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("godot")
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The exit code and all output of `cns` in `dir`. There is no Godot.
fn cns(dir: &Path, args: &[&str]) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(args).current_dir(dir).env("GODOT", "/nowhere");
    let output = command.output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8(text).unwrap();
    (output.status.code().unwrap(), text)
}

/// A script, and what is in its function `ready`.
fn with_ready(name: &str, body: &str) -> String {
    format!(
        "struct {name}: godot.Script {{\n    node: godot.Node3D\n\n    \
         fn new(node: godot.Node3D) -> {name} {{ return {name} {{ node: node }} }}\n\n    \
         fn ready(mut self) {{\n        {body}\n    }}\n}}\n"
    )
}

#[test]
fn a_new_game_has_all_it_needs() {
    let dir = project("new", &[("full/notes.txt", "mine")]);
    let made = "wrote island/common.toml\nwrote island/src/player.cns\nwrote island/project.godot\n\
                wrote island/world.tscn\nwrote island/.gitignore\n\
                To start it: cd island && cns run --native\n";
    for args in [["new", "island", "--godot"], ["new", "--godot", "island"]] {
        assert_eq!(cns(&dir, &args), (0, made.to_string()));
        let island = dir.join("island");
        assert_eq!(cns(&island, &["check"]), (0, "no errors\n".to_string()));
        assert_eq!(cns(&island, &["fmt", "--check"]).0, 0);
        let about = std::fs::read_to_string(island.join("project.godot")).unwrap();
        assert!(about.contains("config/name=\"island\""), "{about}");
        std::fs::remove_dir_all(island).unwrap();
    }
    let (code, text) = cns(&dir, &["new", "--godot", "full"]);
    assert!(code == 2 && text.contains("is not empty"), "{code} {text}");
}

/// What is wrong in a file after `import godot`, the first line of its only error, and a part of the help.
const WRONG_SCRIPTS: &[(&str, &str, &str)] = &[
    (
        "struct A: godot.Script { node: godot.Node }",
        "[E0370] Error: the script `A` has no `new`",
        "add `fn new(node: godot.Node3D) -> A`",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new() -> A { return A { n: 1 } } }",
        "[E0370] Error: `new` is not what Godot needs",
        "write `fn new(node: godot.Node3D) -> A`",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(paint: godot.Material) -> A { return A { n: 1 } } }",
        "[E0370] Error: `new` is not what Godot needs",
        "with the class that its node has",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Light3D) -> A { return A { n: 1 } } }",
        "[E0370] Error: a script cannot be a `godot.Light3D`",
        "choose one that belongs to it",
    ),
    (
        "enum A: godot.Script { B, C }",
        "[E0370] Error: `A` is an enum, which cannot be a script",
        "",
    ),
    (
        "struct A<T>: godot.Script { it: T\n    fn new(node: godot.Node) -> A<T> { return A.new(node) } }",
        "[E0370] Error: the script `A` has type parameters",
        "knows nothing about types of cns",
    ),
    (
        "struct Node3D: godot.Script { n: Int\n    fn new(node: godot.Node) -> Node3D { return Node3D { n: 1 } } }",
        "[E0370] Error: Godot has a class `Node3D` as well",
        "choose another name; for what Godot has, write `godot.Node3D`",
    ),
    (
        "struct A: godot.Script { position: Vector3\n    fn new(node: godot.Node3D) -> A { return A { position: node.get_position() } } }",
        "[E0370] Error: a `godot.Node3D` has something called `position` as well",
        "or make this one `private`",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node) -> A { return A { n: 1 } }\n    fn process(self) { } }",
        "[E0370] Error: Godot calls `process`, but not like this",
        "write `fn process(self, delta: Float)`, or choose another name",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node) -> A { return A { n: 1 } }\n    fn process(self, delta: Float) -> Int { return 1 } }",
        "[E0370] Error: Godot calls `process`, but not like this",
        "write `fn process(self, delta: Float)`",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node) -> A { return A { n: 1 } }\n    fn _ready(self) { } }",
        "[E0370] Error: here, this function is called `ready`",
        "",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node) -> A { return A { n: 1 } }\n    fn physic_process(self, delta: Float) { } }",
        "[E0370] Error: nobody calls `physic_process`",
        "did you mean `physics_process`?",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node3D) -> A { return A { n: 1 } }\n    fn get_configuration_warnings(self) -> String { return \"\" } }",
        "[E0370] Error: Godot calls `get_configuration_warnings`, but not like this",
        "write `fn get_configuration_warnings(self) -> List<String>`",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"opn\")) }\n    fn open(mut self) { } }",
        "[E0316] Error: `A` has no function `opn`",
        "did you mean `open`?",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"start\")) }\n    fn start(mut self) { } }",
        "[E0370] Error: a `godot.Timer` has a function `start` as well",
        "choose another name",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"ready\")) }\n     }",
        "[E0370] Error: Godot calls `ready` itself",
        "a function with another name",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"open\")) }\n    fn open(mut self, all: Map<String, Int>) { } }",
        "[E0369] Error: Godot cannot call `A.open`",
        "it can give and take numbers, Bool, String, Bytes, objects",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"open\")) }\n    fn open(self) -> Option<Int> { return None } }",
        "[E0369] Error: Godot cannot call `A.open`",
        "it can give and take numbers, Bool, String, Bytes, objects",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.node.connect(\"timeout\", godot.Callable.new(self, \"open\")) }\n    fn open() { } }",
        "[E0369] Error: Godot cannot call `A.open`",
        "it can give and take numbers, Bool, String, Bytes, objects",
    ),
    (
        "struct A: godot.Script { node: godot.Timer\n    fn new(node: godot.Timer) -> A { return A { node: node } }\n    fn ready(self) { self.wait(\"open\") }\n    fn open(mut self) { }\n    fn wait(self, name: String) { self.node.connect(\"timeout\", godot.Callable.new(self, name)) } }",
        "[E0369] Error: the name of the function has to be a text in the source",
        "`node.call(name, [...])` can call it",
    ),
    // Others can call it, also if the program never does.
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Node) -> A { return A { n: 1 } }\n    fn open(self) { sleep(Duration.seconds(1)) } }",
        "[E0603] Error: a script for Godot cannot `sleep`",
        "add up the seconds that `process` gets",
    ),
    (
        "struct A: godot.Script { n: Int\n    fn new(node: godot.Timer) -> A { return A { n: 1 } }\n    fn ready(self) { let _ = godot.Callable.new(self, \"open\") }\n    fn open(mut self) { } }",
        "[E0369] Error: `A` does not keep its node",
        "such as `node: godot.Timer`",
    ),
    (
        "fn show() -> godot.Callable { return godot.Callable.new(3, \"open\") }",
        "[E0310] Error: expected a script or an object of Godot, found Int",
        "in a script, that is mostly `self`",
    ),
    (
        "fn show(node: godot.Node) -> godot.Callable { return godot.Callable.new(node, \"queue_fre\") }",
        "[E0316] Error: `godot.Node` has no function `queue_fre`",
        "did you mean `queue_free`?",
    ),
    (
        "fn main() { }",
        "[E0302] Error: a program for Godot has no `main`",
        "what happens first goes into `ready` of a script",
    ),
    (
        "fn show(node: godot.Nod3D) { }",
        "[E0304] Error: module `godot` has no type `Nod3D`",
        "did you mean `godot.Node3D`?",
    ),
    (
        "fn show(key: godot.Kay) { }",
        "[E0304] Error: module `godot` has no type `Kay`",
        "did you mean `godot.Key`?",
    ),
    (
        "fn show(mode: godot.Node3D.ProcesMode) { }",
        "[E0304] Error: `godot.Node3D` has no type `ProcesMode`",
        "did you mean `godot.Node3D.ProcessMode`?",
    ),
    (
        "fn show(mode: godot.Nod3D.ProcessMode) { }",
        "[E0304] Error: module `godot` has no `Nod3D`",
        "did you mean `godot.Node3D`?",
    ),
    (
        "fn show(mode: godot.Key.Code) { }",
        "[E0304] Error: `godot.Key` has no types in it",
        "",
    ),
    (
        "fn show(node: godot.EditorInterface) { }",
        "[E0369] Error: `godot.EditorInterface` is only in the editor of Godot",
        "where there is no editor",
    ),
    (
        "fn show() -> godot.Object { return godot.Object.new() }",
        "[E0369] Error: `godot.Object` cannot be made",
        "make one that belongs to it, such as `godot.Node`",
    ),
    (
        "fn show() -> godot.Dictionary { return godot.Dictionary { entries: [] } }",
        "[E0338] Error: `godot.Dictionary` cannot be made here, because `entries` is private",
        "",
    ),
];

/// The same for what is in a function of a script.
const WRONG_CALLS: &[(&str, &str, &str)] = &[
    (
        "self.node.rotate_y(1)",
        "[E0310] Error: expected Float, found Int",
        "write `1.0`",
    ),
    (
        "self.node.rotate_y(true)",
        "[E0310] Error: expected Float, found Bool",
        "it is `rotate_y(angle: Float)`",
    ),
    (
        "self.node.rotate_y()",
        "[E0315] Error: `rotate_y` takes 1 argument, not 0",
        "it is `rotate_y(angle: Float)`",
    ),
    (
        "self.node.look_at()",
        "[E0315] Error: `look_at` takes 1 to 3 arguments, not 0",
        "up: Vector3 = ..., use_model_front: Bool = false)`",
    ),
    (
        "self.node.rotat_y(1.0)",
        "[E0316] Error: `godot.Node3D` has no function `rotat_y`",
        "did you mean `rotate_y`?",
    ),
    (
        "self.node.position(1.0)",
        "[E0316] Error: `godot.Node3D` has no function `position`",
        "`.get_position()` gives it, and `.set_position(...)` changes it",
    ),
    (
        "print(self.node.position)",
        "[E0316] Error: godot.Node3D has no fields",
        "`.get_position()` gives it, and `.set_position(...)` changes it",
    ),
    (
        "self.node.free()",
        "[E0316] Error: `godot.Node3D` has no function `free`",
        "`.queue_free()` removes a node",
    ),
    (
        "self.node._ready()",
        "[E0369] Error: only Godot calls `_ready`",
        "a script can have it, as `fn ready(mut self)`",
    ),
    (
        "self.node.get_children()",
        "[E0307] Error: this value is never used",
        "write `let _ = ...`",
    ),
    (
        "self.node.set_meta(\"price\", 20)",
        "[E0310] Error: expected godot.Variant, found Int",
        "it is `set_meta(name: String, value: godot.Variant)`",
    ),
    (
        "let _ = self.node.call(\"show\", godot.Variant.Int(1))",
        "[E0310] Error: expected List<godot.Variant>, found godot.Variant",
        "it is `call(method: String, values: List<godot.Variant> = []) -> godot.Variant`",
    ),
    (
        "godot.Polygon2D.new().set_polygon([1.0])",
        "[E0310] Error: expected Vector2, found Float",
        "",
    ),
    (
        "self.node.get_tree().quit()",
        "[E0206] Error: Option<godot.SceneTree> has no methods",
        "get the value out with `match` or `?`",
    ),
    (
        "self.node.add_child(self.node.get_parent())",
        "[E0310] Error: expected godot.Node, found Option<godot.Node>",
        "get the value out with `match` or `?`",
    ),
    (
        "self.node.add_child(godot.Camera3D.from(self.node))",
        "[E0310] Error: expected godot.Node, found Option<godot.Camera3D>",
        "get the value out with `match` or `?`",
    ),
    (
        "self.node.add_child(godot.BoxMesh.new())",
        "[E0310] Error: expected godot.Node, found godot.BoxMesh",
        "it is `add_child(node: godot.Node, ",
    ),
    (
        "let camera: godot.Camera3D = self.node",
        "[E0310] Error: expected godot.Camera3D, found godot.Node3D",
        "",
    ),
    (
        "let camera = godot.Camera2D.from(self.node)",
        "[E0310] Error: a `godot.Node3D` is never a `godot.Camera2D`",
        "",
    ),
    (
        "print(self.node == godot.BoxMesh.new())",
        "[E0313] Error: `==` cannot be used on godot.Node3D and godot.BoxMesh",
        "",
    ),
    (
        "self.node.get_child_count()",
        "[E0307] Error: this value is never used",
        "if the program does not need it, write `let _ = ...`",
    ),
    (
        "print(self.node)",
        "[E0322] Error: godot.Node3D has no text form",
        "such as `.get_name()`",
    ),
    (
        "let names: Map<godot.Node3D, Int> = [:]",
        "[E0333] Error: godot.Node3D cannot be the key of a Map",
        "",
    ),
    (
        "godot.Node3D.rotate_y(1.0)",
        "[E0340] Error: `rotate_y` is called on an object, not on `godot.Node3D`",
        "write `node.rotate_y(...)`",
    ),
    (
        "let light = godot.Light3D.new()",
        "[E0369] Error: `godot.Light3D` cannot be made",
        "make one that belongs to it, such as `godot.AreaLight3D`",
    ),
    (
        "let keys = godot.Input.new()",
        "[E0369] Error: there is only one `godot.Input`",
        "as in `godot.Input.name(...)`",
    ),
    (
        "let keys = godot.Input",
        "[E0311] Error: `godot.Input` is a class of Godot, not a value",
        "as in `godot.Input.name(...)`",
    ),
    (
        "let box = godot.BoxMesh { }",
        "[E0304] Error: `godot.BoxMesh` is a class of Godot, not a struct",
        "to make one, write `godot.BoxMesh.new()`",
    ),
    (
        "godot.EditorInterface.save_scene()",
        "[E0369] Error: `godot.EditorInterface` is only in the editor of Godot",
        "where there is no editor",
    ),
    (
        "self.node.set_process_mode(3)",
        "[E0310] Error: expected godot.Node.ProcessMode, found Int",
        "use one with a name, such as `godot.Node.PROCESS_MODE_INHERIT`; `godot.Node.ProcessMode.from(...)` makes one out of any number",
    ),
    (
        "self.node.set_process_mode(godot.KEY_SPACE)",
        "[E0310] Error: expected godot.Node.ProcessMode, found godot.Key",
        "it is `set_process_mode(mode: godot.Node.ProcessMode)`",
    ),
    (
        "godot.AimModifier3D.new().set_primary_rotation_axis(0, 1)",
        "[E0310] Error: expected godot.Vector3.Axis, found Int",
        "`godot.AXIS_X`",
    ),
    (
        "let _ = self.node.get_child(godot.KEY_SPACE)",
        "[E0310] Error: expected Int, found godot.Key",
        "`to_int(...)` gives its number",
    ),
    (
        "self.node.add_child()",
        "[E0315] Error: `add_child` takes 1 to 3 arguments, not 0",
        "internal: godot.Node.InternalMode = INTERNAL_MODE_DISABLED)`",
    ),
    (
        "print(godot.KEY_SPACE)",
        "[E0322] Error: godot.Key has no text form",
        "`to_int(...)` gives its number",
    ),
    (
        "print(godot.BoxMesh.new().get_rid())",
        "[E0322] Error: godot.RID has no text form",
        "`.is_valid()` says whether it is there",
    ),
    (
        "print(to_int(godot.KEY_SPAC))",
        "[E0311] Error: module `godot` has no `KEY_SPAC`",
        "did you mean `godot.KEY_SPACE`?",
    ),
    (
        "self.node.set_process_mode(godot.Node3D.PROCESS_MODE_ALWAY)",
        "[E0311] Error: `godot.Node3D` has no `PROCESS_MODE_ALWAY`",
        "did you mean `godot.Node3D.PROCESS_MODE_ALWAYS`?",
    ),
    (
        "print(to_int(godot.Node3D.KEY_SPACE))",
        "[E0311] Error: `godot.Node3D` has no `KEY_SPACE`",
        "it belongs to no class: `godot.KEY_SPACE`",
    ),
    (
        "let key = godot.Key.SPACE",
        "[E0311] Error: `godot.Key` has no `SPACE`",
        "write `godot.KEY_SPACE`",
    ),
    (
        "let mode = godot.Node.ProcessMode.ALWAYS",
        "[E0311] Error: `godot.Node.ProcessMode` has no `ALWAYS`",
        "write `godot.Node.PROCESS_MODE_ALWAYS`",
    ),
    (
        "let key = godot.Key",
        "[E0311] Error: `godot.Key` is a type, not a value",
        "such as `godot.KEY_NONE`",
    ),
    (
        "let key = godot.Key { }",
        "[E0304] Error: `godot.Key` is a type of Godot, not a struct",
        "",
    ),
    (
        "let key = godot.Key.from(1.5)",
        "[E0310] Error: expected Int, found Float",
        "",
    ),
    (
        "let both = godot.KEY_A | godot.KEY_B",
        "[E0313] Error: `|` works with the bits of a whole number",
        "",
    ),
    (
        "print(godot.KEY_MASK_CTRL.has(godot.KEY_A))",
        "[E0310] Error: expected godot.KeyModifierMask, found godot.Key",
        "",
    ),
    (
        "print(godot.KEY_A.has(godot.KEY_A))",
        "[E0206] Error: godot.Key has no methods",
        "compare it with `==`, or use `match`",
    ),
    (
        "print(godot.KEY_A < godot.KEY_B)",
        "[E0313] Error: `<` cannot be used on godot.Key and godot.Key",
        "",
    ),
    (
        "match godot.Key.from(1) { godot.KEY_A => print(1) }",
        "[E0330] Error: not every godot.Key is handled",
        "add `_ => ...` for all others",
    ),
    (
        "match godot.Key.from(1) { KEY_A => print(1), _ => print(2) }",
        "[E0358] Error: `KEY_A` is no pattern for godot.Key",
        "say where the name is from",
    ),
    (
        "match godot.Key.from(1) { godot.KEY_A => print(1), godot.Key.KEY_A => print(3), _ => print(2) }",
        "[E0311] Error: `godot.Key` has no `KEY_A`",
        "write `godot.KEY_A`",
    ),
    (
        "let paint = godot.StandardMaterial3D.new()\n        paint.set_albedo(Vector4.new(1.0, 1.0, 1.0, 1.0))",
        "[E0310] Error: expected godot.Color, found Vector4",
        "it is `set_albedo(albedo: godot.Color)`",
    ),
    (
        "self.node.set_position(godot.Vector3i.new(1, 2, 3))",
        "[E0310] Error: expected Vector3, found godot.Vector3i",
        "it is `set_position(position: Vector3)`",
    ),
    (
        "self.node.set_transform(self.node.get_basis())",
        "[E0310] Error: expected godot.Transform3D, found godot.Basis",
        "it is `set_transform(local: godot.Transform3D)`",
    ),
    (
        "let tile = godot.Vector2i.new(1.0, 2)",
        "[E0310] Error: expected Int, found Float",
        "",
    ),
    (
        "let paint = godot.Colour.new(1.0, 1.0, 1.0)",
        "[E0311] Error: module `godot` has no `Colour`",
        "did you mean `godot.Color`?",
    ),
    (
        "sleep(Duration.seconds(1))",
        "[E0603] Error: a script for Godot cannot `sleep`",
        "add up the seconds that `process` gets",
    ),
    (
        "let line = Input.line()",
        "[E0603] Error: a script for Godot cannot read what somebody types",
        "the way there is `a.A.ready > Input.line`; the game would stand still",
    ),
    (
        "scope { }",
        "[E0603] Error: a script for Godot cannot use tasks yet",
        "what takes long can be done in several parts",
    ),
];

#[test]
fn mistakes_have_an_error_with_advice() {
    let check = |name: &str, source: &str, error: &str, help: &str| {
        let source = format!("import godot\n\n{source}\n");
        let dir = project(name, &[("common.toml", MANIFEST), ("src/a.cns", &source)]);
        let (code, text) = cns(&dir, &["check"]);
        let errors: Vec<&str> = text.lines().filter(|line| line.starts_with("[E")).collect();
        assert!(code == 1 && errors == [error], "{source}\n{text}");
        let shown = text.lines().any(|line| {
            let advice = line.split_once("Help: ");
            advice.map_or(help.is_empty(), |(_, advice)| advice.contains(help))
        });
        assert!(shown, "{source}\n{text}");
    };
    for (i, (source, error, help)) in WRONG_SCRIPTS.iter().enumerate() {
        check(&format!("script{i}"), source, error, help);
    }
    for (i, (body, error, help)) in WRONG_CALLS.iter().enumerate() {
        // The value may have a name that nobody uses.
        check(&format!("call{i}"), &with_ready("A", body), error, help);
    }
}

#[test]
fn each_script_has_its_own_name() {
    let script = with_ready("Oak", "print(1)");
    let source = format!("import godot\n\n{script}");
    let other = ("other/src/lib.cns", source.replace("struct", "pub struct"));
    let files = [
        ("common.toml", MANIFEST.to_string()),
        ("src/a.cns", source.clone()),
        ("src/b.cns", source),
    ];
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (*path, &text[..]))
        .collect();
    let dir = project("names", &files);
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        text.starts_with("[E0370] Error: two scripts are called `Oak`\n"),
        "{text}"
    );
    assert!(text.contains("the first one") && text.contains("each needs its own name"));

    // Also one of a package.
    std::fs::remove_file(dir.join("src/b.cns")).unwrap();
    std::fs::create_dir_all(dir.join("other/src")).unwrap();
    std::fs::write(
        dir.join("other/common.toml"),
        "[package]\nname = \"other\"\n",
    )
    .unwrap();
    std::fs::write(dir.join(other.0), other.1).unwrap();
    let manifest = MANIFEST.replace(
        "[godot]",
        "[godot]\n\n[dependencies]\nother = { path = \"other\", allow = [\"raw\"] }",
    );
    std::fs::write(dir.join("common.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/c.cns"), "import other\n").unwrap();
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        text.starts_with("[E0370] Error: two scripts are called `Oak`\n"),
        "{text}"
    );
}

#[test]
fn packages_need_to_be_allowed_to_call_godot() {
    let turn = "import godot\n\npub fn turn(node: godot.Node3D) { node.rotate_y(0.1) }\n";
    let game = format!(
        "import godot\nimport turns\n\n{}",
        with_ready("A", "turns.turn(self.node)")
    );
    let manifest = |allow: &str| {
        format!("{MANIFEST}\n[dependencies]\nturns = {{ path = \"turns\"{allow} }}\n")
    };
    let dir = project(
        "packages",
        &[
            ("common.toml", &manifest("")),
            ("src/a.cns", &game),
            ("turns/common.toml", "[package]\nname = \"turns\"\n"),
            ("turns/src/lib.cns", turn),
        ],
    );
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        text.starts_with(
            "[E0602] Error: `turns` is not allowed to call Godot, which can do anything\n"
        ),
        "{text}"
    );
    std::fs::write(dir.join("common.toml"), manifest(", allow = [\"raw\"]")).unwrap();
    assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
    let (_, text) = cns(&dir, &["effects"]);
    assert!(text.contains("> godot.Node3D.rotate_y"), "{text}");

    // Alone, it is no project for Godot, and the error says what would make it one.
    let (code, text) = cns(&dir.join("turns"), &["check"]);
    assert!(
        code == 1 && text.contains("which have the line `[godot]`"),
        "{text}"
    );
}

#[test]
fn godot_starts_it_as_a_native_program() {
    let script = format!("import godot\n\n{}", with_ready("A", "print(1)"));
    let dir = project(
        "commands",
        &[("common.toml", MANIFEST), ("src/a.cns", &script)],
    );
    for args in [&["run"][..], &["run", "src/a.cns"], &["build"], &["disasm"]] {
        let (code, text) = cns(&dir, args);
        assert!(
            code == 2 && text.contains("use `cns run --native` or `cns build --native`"),
            "{text}"
        );
    }
    for (args, why) in [
        (
            &["build", "--native", "--for", "web"][..],
            "cannot run in a browser",
        ),
        (&["build", "--native", "-o", "game"], "leave out -o"),
        (&["build", "--native", "src/a.cns"], "cannot be built alone"),
        (&["run", "--native", "src/a.cns"], "cannot be built alone"),
        (&["run", "--native"], "there is no project.godot"),
    ] {
        let (code, text) = cns(&dir, args);
        assert!(code == 2 && text.contains(why), "{args:?}: {code} {text}");
    }
    std::fs::write(dir.join("project.godot"), "config_version=5\n").unwrap();
    let (code, text) = cns(&dir, &["run", "--native"]);
    assert!(
        code == 2 && text.contains("name it in the variable GODOT"),
        "{text}"
    );
    assert!(!dir.join("cns").exists(), "nothing was built for that");

    // Without a script, there would be nothing in Godot.
    std::fs::write(
        dir.join("src/a.cns"),
        "pub fn twice(n: Int) -> Int { return 2 * n }\n",
    )
    .unwrap();
    assert_eq!(cns(&dir, &["check"]).0, 0);
    let (code, text) = cns(&dir, &["build", "--native"]);
    assert!(code == 2 && text.contains("script"), "{text}");
}

#[test]
fn what_godot_has_nothing_to_do_with_can_be_tested() {
    let source = format!(
        "import godot\n\nfn twice(n: Int) -> Int {{ return 2 * n }}\n\n\
         test \"twice\" {{ assert(twice(2) == 4) }}\n\n\
         test \"a node\" {{\n    let node = godot.Node.new()\n    print(node.get_name())\n}}\n\n{}",
        with_ready("A", "print(twice(1))")
    );
    let dir = project(
        "tests",
        &[("common.toml", MANIFEST), ("src/a.cns", &source)],
    );
    let (code, text) = cns(&dir, &["test"]);
    assert_eq!(code, 3);
    assert!(
        text.starts_with("a: twice ... ok\na: a node ... stopped\n[R0027] Stopped: "),
        "{text}"
    );
    assert!(text.contains("(src/a.cns:8:"), "{text}");
    assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
}
