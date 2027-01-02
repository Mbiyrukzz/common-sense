//! What is in a project for Godot besides the source: the library, a file that says where it is, and a line in a list that Godot
//! has. This also starts Godot.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use cns_godot::Classes;
use cns_library::{SYSTEMS, System};

use crate::instead;
use crate::paths::Shown;

/// The folder of a project in which all of this is.
const FOLDER: &str = "cns";

/// Where Godot has what it makes itself, and in there, what it loads, and what it has made of pictures and models.
const OF_GODOT: &str = ".godot";
const LIST: &str = "extension_list.cfg";
const IMPORTED: &str = "imported";

/// The name of this computer's system, as in `--for`. It can also be one that is not there.
fn here() -> String {
    let processor = match env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{processor}", env::consts::OS)
}

/// The library of a project for this system, such as `cns/libisland.linux-x86_64.so`.
fn library(name: &str, system: &str) -> String {
    let end = match system.split('-').next() {
        Some("macos") => "dylib",
        Some("windows") => "dll",
        _ => "so",
    };
    format!("{FOLDER}/lib{name}.{system}.{end}")
}

/// What is in the file that Godot reads first. It says the same for all systems, also if there is no library for some of them yet.
fn about(name: &str) -> String {
    let mut text = format!(
        "; Made by cns. This is where Godot finds what is written in cns-lang.\n\n[configuration]\n\n\
         entry_symbol = \"cns_godot\"\ncompatibility_minimum = \"{}\"\nreloadable = true\n\n[libraries]\n\n",
        Classes::all().version
    );
    let systems = SYSTEMS.iter().filter(|system| !system.is_web());
    let mut systems: Vec<String> = systems.map(|system| system.name.to_string()).collect();
    if !systems.contains(&here()) {
        systems.push(here());
    }
    for system in systems {
        let library = library(name, &system);
        // Somebody can also build a Godot in which positions have 64 bits. It would get other numbers than it wants.
        text += &format!(
            "{}.single = \"res://{library}\"\n",
            system.replace('-', ".")
        );
    }
    text
}

/// The files that `cns` writes into a project.
pub struct Files {
    project: PathBuf,
    name: String,
    /// Where the library is.
    pub library: PathBuf,
}

impl Files {
    /// For a project with this folder and name, and for a system. Without one, it is for this computer.
    pub fn of(project: &Path, name: &str, system: Option<&System>) -> Self {
        let system = system.map_or_else(here, |system| system.name.to_string());
        Files {
            project: project.to_path_buf(),
            name: name.to_string(),
            library: project.join(library(name, &system)),
        }
    }

    /// Makes the folder for the library.
    pub fn make_folder(&self) -> Result<(), String> {
        let folder = self.project.join(FOLDER);
        fs::create_dir_all(&folder).map_err(|error| cannot("make", &folder, error))
    }

    /// Tells Godot about the library, and gives the path of the file that does.
    pub fn tell(&self) -> Result<PathBuf, String> {
        let name = format!("{FOLDER}/{}.gdextension", self.name);
        let path = self.project.join(&name);
        let wanted = about(&self.name);
        // An editor that is open would read a new one again.
        if fs::read_to_string(&path).ok().as_ref() != Some(&wanted) {
            fs::write(&path, wanted).map_err(|error| cannot("write", &path, error))?;
        }

        // Usually, the editor writes this list, when somebody opens the project there.
        let list = self.project.join(OF_GODOT).join(LIST);
        let line = format!("res://{name}");
        let known = match fs::read_to_string(&list) {
            Ok(known) => known,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(error) => return Err(cannot("read", &list, error)),
        };
        if known.lines().all(|known| known.trim() != line) {
            let before = known.trim_end();
            let before = before.lines().map(|known| format!("{known}\n"));
            let text = before.chain([line]).collect::<String>();
            let folder = self.project.join(OF_GODOT);
            fs::create_dir_all(&folder).map_err(|error| cannot("make", &folder, error))?;
            fs::write(&list, text).map_err(|error| cannot("write", &list, error))?;
        }
        Ok(path)
    }
}

fn cannot(what: &str, path: &Path, error: std::io::Error) -> String {
    format!("cannot {what} {}: {error}", path.shown())
}

/// The program that `GODOT` names, or the usual one.
pub struct Godot {
    program: PathBuf,
    /// What comes before all other arguments.
    args: Vec<String>,
}

impl Godot {
    /// Looks for it, and asks for its version: an older one would start the game without the scripts. This folder has to have
    /// something to start.
    pub fn find(project: &Path) -> Result<Self, String> {
        let wanted = project.join("project.godot");
        if !wanted.is_file() {
            return Err(format!(
                "there is no {}, so this is no project for Godot yet. Open the folder in Godot, which makes one",
                wanted.shown()
            ));
        }
        let named = env::var("GODOT").unwrap_or_default();
        let named = named.trim();
        let godot = if named.is_empty() {
            let usual = Path::new("/Applications/Godot.app/Contents/MacOS/Godot");
            let is_there = cfg!(target_os = "macos") && usual.is_file();
            Godot {
                program: if is_there { usual } else { Path::new("godot") }.to_path_buf(),
                args: Vec::new(),
            }
        } else if Path::new(named).is_file() {
            Godot {
                program: named.into(),
                args: Vec::new(),
            }
        } else {
            // As in `flatpak run org.godotengine.Godot`.
            let mut words = named.split_whitespace();
            Godot {
                program: words.next().unwrap_or_default().into(),
                args: words.map(str::to_string).collect(),
            }
        };
        let wanted = Classes::all().version;
        let asked = godot.command().arg("--version").output();
        let asked = asked.map_err(|error| godot.not_started(wanted, &error))?;
        let version = String::from_utf8_lossy(&asked.stdout);
        // It can say other things before that, such as why there is no sound.
        let version = version.lines().rev().find_map(numbers);
        let program = godot.program.shown();
        match version {
            None => Err(format!(
                "`{program}` does not say which version it is, as Godot does with `--version`"
            )),
            Some(version) if Some(version) < numbers(wanted) => Err(format!(
                "`{program}` is Godot {}.{}, and what is written in cns-lang needs at least {wanted}",
                version.0, version.1
            )),
            Some(_) => Ok(godot),
        }
    }

    fn not_started(&self, wanted: &str, error: &std::io::Error) -> String {
        let program = self.program.shown();
        match error.kind() {
            ErrorKind::NotFound => format!(
                "there is no `{program}`, which starts the game. It is one download from https://godotengine.org/download, and \
                 `cns` was tried with version {wanted}. If it is somewhere else, name it in the variable GODOT"
            ),
            _ => format!("cannot start `{program}`: {error}"),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    /// Starts the game, which takes the place of this program. Only gives something if that does not work.
    pub fn start(&self, files: &Files, args: &[String]) -> String {
        let project = match files.project.as_os_str().is_empty() {
            true => Path::new("."),
            false => &files.project,
        };
        // A game cannot load pictures and models as they are. The editor makes other files of them, also without a window.
        if !files.project.join(OF_GODOT).join(IMPORTED).is_dir() {
            let mut import = self.command();
            import
                .args(["--headless", "--import", "--path"])
                .arg(project);
            match import.output() {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    let said = String::from_utf8_lossy(&output.stderr);
                    return format!("Godot cannot open the project:\n{}", said.trim_end());
                }
                Err(error) => return self.not_started(Classes::all().version, &error),
            }
        }
        let mut command = self.command();
        command.arg("--path").arg(project).args(args);
        let error = instead::start(command);
        self.not_started(Classes::all().version, &error)
    }
}

/// The first two numbers of a version, such as `4.8.stable.official`.
fn numbers(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let mut number = || {
        let part = parts.next()?;
        let end = part
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(part.len());
        part[..end].parse().ok()
    };
    Some((number()?, number()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for (version, wanted) in [
            ("4.8.stable.official.6b1d9928d", Some((4, 8))),
            ("4.10.1.stable", Some((4, 10))),
            ("5.0-dev2", Some((5, 0))),
            ("4.8", Some((4, 8))),
            ("Godot Engine v4.8", None),
            ("4", None),
            ("", None),
        ] {
            assert_eq!(numbers(version), wanted, "{version}");
        }
    }

    #[test]
    fn godot_knows_all_systems() {
        let about = about("island");
        for line in [
            "linux.x86_64.single = \"res://cns/libisland.linux-x86_64.so\"",
            "macos.arm64.single = \"res://cns/libisland.macos-arm64.dylib\"",
            "android.arm64.single = \"res://cns/libisland.android-arm64.so\"",
        ] {
            assert!(about.lines().any(|known| known == line), "{line}");
        }
        assert!(!about.contains("web"));
    }
}
