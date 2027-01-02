//! Makes the folder of a new project.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::paths::{Shown, whole};
use crate::project::{MANIFEST, is_name};

const MAIN: &str = "\
fn greeting(name: String) -> String {
    return \"Hello, ${name}!\"
}

fn main() {
    print(greeting(\"world\"))
}

test \"it greets by name\" {
    assert(greeting(\"Ann\") == \"Hello, Ann!\")
}
";

/// The same for Godot: somebody who walks over a meadow.
const PLAYER: &str = include_str!("godot/player.cns");
const SETTINGS: &str = include_str!("godot/project.godot");
const WORLD: &str = include_str!("godot/world.tscn");

/// Makes the project in this folder, and gives the files in it. The folder can be there already, but only
/// with `.git` in it. Nothing is overwritten.
pub fn make(folder: &Path, is_for_godot: bool) -> Result<Vec<PathBuf>, String> {
    let shown = folder.shown();
    let cannot = |path: &Path, e| format!("cannot make {}: {e}", path.shown());
    let name = match folder.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        // As in `cns new .`
        None => {
            let full = whole(folder).map_err(|e| cannot(folder, e))?;
            let name = full.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        }
    };
    if !is_name(&name, '-') {
        let similar = similar(&name);
        let help = match similar.is_empty() {
            true => String::new(),
            false => format!(", such as `{similar}`"),
        };
        return Err(format!(
            "a project cannot be called `{name}`; its name consists of a to z, digits and `-`{help}"
        ));
    }
    match fs::read_dir(folder) {
        Ok(mut files) => {
            let is_git =
                |file: Result<fs::DirEntry, _>| file.is_ok_and(|f| f.file_name() == ".git");
            if !files.all(is_git) {
                return Err(format!("{shown} is there already, and is not empty"));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) if e.kind() == ErrorKind::NotADirectory => {
            return Err(format!("{shown} is there already, and is no folder"));
        }
        Err(e) => return Err(format!("cannot open {shown}: {e}")),
    }

    let src = folder.join("src");
    fs::create_dir_all(&src).map_err(|e| cannot(&src, e))?;
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    // The last one has what `cns build` makes, and what Godot makes.
    let files = match is_for_godot {
        false => vec![
            (MANIFEST, manifest),
            ("src/main.cns", MAIN.to_string()),
            (
                ".gitignore",
                format!("/{name}\n/{name}.exe\n/{name}.csbc\n"),
            ),
        ],
        true => vec![
            (MANIFEST, format!("{manifest}\n[godot]\n")),
            ("src/player.cns", PLAYER.to_string()),
            ("project.godot", SETTINGS.replace("{name}", &name)),
            ("world.tscn", WORLD.to_string()),
            (".gitignore", "/.godot/\n/cns/\n".to_string()),
        ],
    };
    let mut made = Vec::new();
    for (path, text) in files {
        let path = folder.join(path);
        let mut file = OpenOptions::new();
        let file = file.write(true).create_new(true).open(&path);
        let written = file.and_then(|mut file| file.write_all(text.as_bytes()));
        written.map_err(|e| cannot(&path, e))?;
        made.push(path);
    }
    Ok(made)
}

/// The nearest name that a project can have.
fn similar(name: &str) -> String {
    let name = name.to_lowercase();
    let parts = name.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit());
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    let name = parts.join("-");
    if is_name(&name, '-') {
        name
    } else {
        String::new()
    }
}
