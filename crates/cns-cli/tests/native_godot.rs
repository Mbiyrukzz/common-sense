//! Games in the real Godot, without a window: the projects in `tests/godot`, a new one by `cns new --godot`, and an editor that is
//! open while the library changes. `GODOT` says which Godot it is, as for `cns`. Without one, only what does not need it is tried.
//! `tests/godot/run.sh` gets one.

#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use native::{build_watched_library, cns_in, scratch, text};

const PROJECTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/godot");

/// The program, if it is there.
fn godot() -> Option<&'static str> {
    static GODOT: LazyLock<Option<String>> = LazyLock::new(|| {
        let named = std::env::var("GODOT").ok().filter(|name| !name.is_empty());
        let godot = named.clone().unwrap_or_else(|| "godot".to_string());
        let version = Command::new(&godot).arg("--version").output();
        let is_there = version.is_ok_and(|output| output.status.success());
        assert!(is_there || named.is_none(), "there is no {godot}");
        is_there.then_some(godot)
    });
    if GODOT.is_none() {
        println!("there is no Godot for this, so nothing was tried");
    }
    GODOT.as_deref()
}

/// Gives a program its own files of Godot, which are next to the project.
fn with_own_files<'c>(command: &'c mut Command, project: &Path) -> &'c mut Command {
    let home = project.with_added_extension("home");
    for name in ["CONFIG", "DATA", "CACHE"] {
        let folder = home.join(name.to_lowercase());
        fs::create_dir_all(&folder).unwrap();
        command.env(format!("XDG_{name}_HOME"), folder);
    }
    command.current_dir(project)
}

/// Starts a program in the folder of a project, and gives its exit code and all that it says.
fn start(command: &mut Command, project: &Path) -> (Option<i32>, String) {
    let log = project.with_added_extension("said");
    let file = File::create(&log).unwrap();
    with_own_files(command, project)
        .stdin(Stdio::null())
        .stdout(file.try_clone().unwrap())
        .stderr(file);
    let mut running = command.spawn().unwrap();
    let begin = Instant::now();
    let status = loop {
        if let Some(status) = running.try_wait().unwrap() {
            break status;
        }
        if begin.elapsed() > Duration::from_secs(120) {
            running.kill().unwrap();
            panic!(
                "{} goes on:\n{}",
                project.display(),
                text(&fs::read(log).unwrap())
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    (status.code(), text(&fs::read(log).unwrap()))
}

/// What a game says, and not what Godot says about itself. How many calls fit depends on the computer.
fn said(all: &str) -> String {
    let lines = all.lines().filter(|line| {
        // Such as `[  50% ]` or `[ DONE ]`. A game can also say `[P: (1.0, 2.0), S: (3.0, 4.0)]`, or something with `[R0001]`.
        let is_progress = line.starts_with(['\u{1b}', '['])
            && !line[1..].starts_with(|c: char| c.is_ascii_alphabetic());
        !is_progress && !line.starts_with("Godot Engine v")
    });
    let lines = lines.map(|line| match line.trim_start().starts_with("... ") {
        true => "  ... and more calls ...".to_string(),
        false => line.to_string(),
    });
    let lines: Vec<String> = lines.collect();
    format!("{}\n", lines.join("\n").trim())
}

/// The arguments for a game that runs for this many pictures, each of which takes as long as the next.
fn for_pictures(count: &str) -> [&str; 5] {
    ["--headless", "--fixed-fps", "60", "--quit-after", count]
}

/// Copies what is in a folder.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let from = entry.unwrap().path();
        let to = to.join(from.file_name().unwrap());
        if from.is_dir() {
            copy(&from, &to);
        } else {
            fs::copy(from, to).unwrap();
        }
    }
}

/// A copy of all projects for a test.
fn projects(test: &str) -> PathBuf {
    let folder = scratch(test);
    copy(Path::new(PROJECTS), &folder);
    folder
}

/// Makes the library of a project, and gives its path.
fn build(project: &Path, options: &[&str]) -> PathBuf {
    let output = cns_in(project, &[&["build", "--native"], options].concat());
    let (out, error) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{}: {error}", project.display());
    let library = out.lines().next().unwrap().strip_prefix("wrote ").unwrap();
    project.join(library)
}

/// Puts a library that watches itself in its place. It looks for what C leaves open, and ends Godot if an object is left.
fn watch(project: &Path, library: &Path, options: &[&str]) {
    let folder = project.with_added_extension("c");
    fs::create_dir_all(&folder).unwrap();
    let args = ["build", "--c", folder.to_str().unwrap()];
    let output = cns_in(project, &[&args[..], options].concat());
    assert!(output.status.success(), "{}", text(&output.stderr));
    for entry in fs::read_dir(project.join("src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "c") {
            fs::copy(&path, folder.join(path.file_name().unwrap())).unwrap();
        }
    }
    let watched = project.with_added_extension("library");
    build_watched_library(&folder, &watched).unwrap();
    fs::rename(watched, library).unwrap();
}

/// If this fails because Godot says something else than before: `CNS_EXPECT=1 tests/godot/run.sh` writes that down.
#[test]
fn every_project_does_what_it_should() {
    let Some(godot) = godot() else { return };
    let folder = projects("every");
    let writes = std::env::var_os("CNS_EXPECT").is_some();
    let try_it = |name: &str| {
        let project = folder.join(name);
        let expected = Path::new(PROJECTS).join(name).join("expected.txt");
        // Filling all that a program may have takes long otherwise.
        let options = ["--memory", "20"];
        let library = build(&project, &options);
        for is_watched in [false, true] {
            if is_watched {
                watch(&project, &library, &options);
            }
            let args = ["--path", "."].into_iter().chain(for_pictures("30"));
            let (code, all) = start(Command::new(godot).args(args), &project);
            let all = format!("{}ended with {code:?}\n", said(&all));
            if writes && !is_watched {
                fs::write(&expected, &all).unwrap();
            }
            let expected = fs::read_to_string(&expected).unwrap_or_default();
            assert!(all == expected, "{name}, watched: {is_watched}:\n{all}");
        }
    };
    std::thread::scope(|scope| {
        for name in [
            "errors", "fields", "middle", "names", "parts", "places", "things",
        ] {
            scope.spawn(move || try_it(name));
        }
    });
}

/// Presses a key, and says where the player is.
const WATCH: &str = r#"import godot

struct Watch: godot.Script {
    node: godot.Node
    private steps: Int

    fn new(node: godot.Node) -> Watch { return Watch { node: node, steps: 0 } }

    fn ready(self) { godot.Input.action_press("forward") }

    fn physics_process(mut self, seconds: Float) {
        self.steps += 1
        if self.steps % 60 != 1 { return }
        match godot.Node3D.from(self.node.get_node("../Player")) {
            Some(player) => {
                let place = player.get_position()
                print("${to_int(place.x.round())} ${place.y > 0.9 && place.y < 1.1} ${to_int(place.z.round())}")
            }
            None => print("there is no player")
        }
    }
}
"#;

#[test]
fn somebody_walks_in_a_new_game() {
    let folder = scratch("new");
    assert!(
        cns_in(&folder, &["new", "--godot", "island"])
            .status
            .success()
    );
    let project = folder.join("island");
    fs::write(project.join("src/watch.cns"), WATCH).unwrap();
    let world = project.join("world.tscn");
    let scene = fs::read_to_string(&world).unwrap();
    let watch = "\n[node name=\"Watch\" type=\"Watch\" parent=\".\"]\n";
    fs::write(&world, scene + watch).unwrap();
    build(&project, &[]);
    let Some(godot) = godot() else { return };

    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(["run", "--native", "--"]);
    command.args(for_pictures("190")).env("GODOT", godot);
    let (code, all) = start(&mut command, &project);
    // It walks 5 metres in a second.
    assert_eq!(
        (code, said(&all).as_str()),
        (Some(0), "0 true 0\n0 true -5\n0 true -10\n0 true -15\n"),
        "{all}"
    );
}

#[test]
fn an_open_editor_gets_a_new_library() {
    let Some(godot) = godot() else { return };
    let project = projects("editor").join("again");
    build(&project, &[]);
    let mut command = Command::new(godot);
    command.args(["--headless", "--editor", "--path", "."]);
    command.env("CNS", env!("CARGO_BIN_EXE_cns"));
    let (code, all) = start(&mut command, &project);
    let expected = Path::new(PROJECTS).join("again/expected.txt");
    let all = format!("{}ended with {code:?}\n", said(&all));
    if std::env::var_os("CNS_EXPECT").is_some() {
        fs::write(&expected, &all).unwrap();
    }
    assert!(
        all == fs::read_to_string(expected).unwrap_or_default(),
        "{all}"
    );
}

/// What `cns` asks Godot for, which is a script here that writes down its arguments.
#[test]
fn godot_first_looks_at_the_files_of_a_game() {
    let folder = projects("asked");
    let project = folder.join("errors");
    let godot = folder.join("my godot");
    let script = "#!/bin/sh\necho \"$*\" >> \"$0.log\"\ncase \"$*\" in\n\
                  *--version) echo; echo \"${VERSION:-4.9.stable}\" ;;\n\
                  *--import*) mkdir .godot/imported ;;\nesac\n";
    fs::write(&godot, script).unwrap();
    fs::set_permissions(&godot, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |godot: &str, version: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        command.args(["run", "--native", "--", "--headless", "a b"]);
        command.env("GODOT", godot).env("VERSION", version);
        start(&mut command, &project)
    };
    let asked = || {
        let log = folder.join("my godot.log");
        let asked = fs::read_to_string(&log).unwrap();
        fs::remove_file(log).unwrap();
        asked
    };
    let godot = godot.to_str().unwrap();
    let old = "error: `GODOT` is Godot 4.7, and what is written in cns-lang needs at least 4.8\n";
    assert_eq!(
        run(godot, "4.7.1.stable"),
        (Some(2), old.replace("GODOT", godot))
    );
    assert_eq!(asked(), "--version\n");
    let none = "error: `GODOT` does not say which version it is, as Godot does with `--version`\n";
    assert_eq!(run(godot, "none"), (Some(2), none.replace("GODOT", godot)));
    assert_eq!(asked(), "--version\n");
    assert!(!project.join("cns").exists());

    assert_eq!(run(godot, ""), (Some(0), String::new()));
    assert_eq!(
        asked(),
        "--version\n--headless --import --path .\n--path . --headless a b\n"
    );
    // Once is enough.
    assert_eq!(run(godot, ""), (Some(0), String::new()));
    assert_eq!(asked(), "--version\n--path . --headless a b\n");
    // With arguments of its own.
    let link = folder.join("godot");
    std::os::unix::fs::symlink(godot, &link).unwrap();
    assert_eq!(
        run(&format!("{} --verbose", link.display()), ""),
        (Some(0), String::new())
    );
    let log = fs::read_to_string(folder.join("godot.log")).unwrap();
    assert_eq!(
        log,
        "--verbose --version\n--verbose --path . --headless a b\n"
    );
}

/// With `tests/systems/run.sh`, this is for another system. Whatever is missing in a library would only turn out when somebody starts
/// the game there.
#[test]
fn a_library_can_be_loaded_where_it_belongs() {
    let folder = projects("loaded");
    let library = build(&folder.join("parts"), &[]);
    let source = folder.join("godot.cns");
    for name in ["godot.cns", "godot.c"] {
        let from = Path::new(PROJECTS).join("../systems").join(name);
        fs::copy(from, folder.join(name)).unwrap();
    }
    if native::systems::is_windows() {
        // Every program there has these functions.
        let text = fs::read_to_string(&source).unwrap();
        let (start, rest) = text.split_once("extern \"dl\"").unwrap();
        let (_, rest) = rest.split_once("}\n").unwrap();
        fs::write(&source, format!("{start}{rest}")).unwrap();
    }
    let program = folder.join("program");
    let args = ["build", "--native", source.to_str().unwrap(), "-o"];
    let output = cns_in(&folder, &[&args[..], &[program.to_str().unwrap()]].concat());
    assert!(output.status.success(), "{}", text(&output.stderr));
    let output = Command::new(program).arg(library).output().unwrap();
    // C ends a line there as Windows does.
    let error = text(&output.stderr).replace("\r\n", "\n");
    assert_eq!(
        (text(&output.stdout).as_str(), error.as_str()),
        (
            "it was loaded, and looks for Godot\n",
            "error: this version of Godot has no `object_get_instance_id`, which the program needs\n"
        )
    );
}

#[test]
fn an_open_editor_only_notices_what_is_new() {
    let project = projects("twice").join("fields");
    let library = build(&project, &[]);
    let about = project.join("cns/fields.gdextension");
    let list = project.join(".godot/extension_list.cfg");
    assert_eq!(
        fs::read_to_string(&list).unwrap(),
        "res://cns/fields.gdextension"
    );
    let changed = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
    let before = [&library, &about, &list].map(|path| changed(path));
    build(&project, &[]);
    assert_eq!([&library, &about, &list].map(|path| changed(path)), before);

    // Others can be in the list as well.
    fs::write(&list, "res://addons/terrain.gdextension\n").unwrap();
    let source = project.join("src/fields.cns");
    let text = fs::read_to_string(&source).unwrap();
    fs::write(&source, text.replace("legs: 4", "legs: 5")).unwrap();
    build(&project, &[]);
    assert!(changed(&library) != before[0] && changed(&about) == before[1]);
    assert_eq!(
        fs::read_to_string(&list).unwrap(),
        "res://addons/terrain.gdextension\nres://cns/fields.gdextension"
    );
    let all = fs::read_dir(project.join("cns")).unwrap().count();
    assert_eq!(all, 2, "nothing else is left there");
}
