//! Where the files of a program are, and what `common.toml` says about it.

use std::path::{Component, Path, PathBuf};

use cns_sema::names::closest;
use cns_syntax::{Diagnostic, MAX_SOURCE, Missing, Sources, Span, Text};
use toml::de::{DeTable, DeValue};

const MANIFEST: &str = "common.toml";

/// The folder that the modules of a program are in.
pub struct Root {
    /// Where to look.
    dir: PathBuf,
    /// How to refer to it in messages.
    shown: PathBuf,
}

/// The program that a command is about.
pub struct Target {
    pub file: PathBuf,
    /// The project, if the command was given no file: its folder and name.
    pub project: Option<(PathBuf, String)>,
}

/// Why something could not be read.
pub enum Problem {
    /// Mistakes in `common.toml`.
    Manifest(Sources, Vec<Diagnostic>),
    Other(String),
}

/// The project that the current folder is in.
pub fn current() -> Result<Target, Problem> {
    let here = std::env::current_dir()
        .map_err(|e| Problem::Other(format!("cannot tell the current folder: {e}")))?;
    let mut shown = PathBuf::new();
    for dir in here.ancestors() {
        if dir.join(MANIFEST).is_file() {
            let name = manifest(&shown.join(MANIFEST))?;
            return Ok(Target {
                file: shown.join("src/main.cns"),
                project: Some((shown, name)),
            });
        }
        shown.push("..");
    }
    Err(Problem::Other(format!(
        "there is no {MANIFEST} in this folder or above it; \
         name a file, as in `cns run hello.cns`"
    )))
}

impl Root {
    /// Finds out where a program starting at `file` has its modules, and which
    /// one `file` is itself. That is the `src` folder of its project, or else
    /// the folder that the file is in.
    pub fn of(file: &Path) -> Result<(Root, String), Problem> {
        let shown = file.parent().unwrap_or(Path::new(""));
        let folder = match shown.as_os_str().is_empty() {
            true => Path::new("."),
            false => shown,
        };
        let dir = folder
            .canonicalize()
            .map_err(|e| Problem::Other(format!("cannot open {}: {e}", folder.display())))?;
        let name = file.file_stem().unwrap_or_default().to_string_lossy();

        // How to get from `src` to the file.
        let mut below: Vec<String> = Vec::new();
        let mut shown_above = shown.to_path_buf();
        for src in dir.ancestors() {
            let project = src.parent().filter(|_| src.ends_with("src"));
            if project.is_some_and(|project| project.join(MANIFEST).is_file()) {
                manifest(&above(&shown_above).join(MANIFEST))?;
                let root = Root {
                    dir: src.to_path_buf(),
                    shown: shown_above,
                };
                let parts = below.iter().rev().map(String::as_str);
                let parts: Vec<&str> = parts.chain([name.as_ref()]).collect();
                return Ok((root, parts.join("/")));
            }
            let part = src.file_name().unwrap_or_default();
            below.push(part.to_string_lossy().into_owned());
            shown_above = above(&shown_above);
        }
        let shown = shown.to_path_buf();
        Ok((Root { dir, shown }, name.into_owned()))
    }

    /// Reads the module at `path`, such as `shop/orders`.
    pub fn find(&self, path: &str) -> Result<Text, Missing> {
        let file = format!("{path}.cns");
        let shown = self.shown.join(&file);
        if self.dir.join(&file).is_file() {
            return read_text(&self.dir.join(&file), &shown)
                .map_err(|label| Missing { label, help: None });
        }
        Err(Missing {
            label: format!("there is no {}", shown.display()),
            help: self.instead_of(path),
        })
    }

    /// Reads every module there is. Also returns what went wrong with others.
    pub fn all(&self) -> (Vec<(String, Text)>, Vec<String>) {
        let mut paths: Vec<String> = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let dir = self.dir.join(&folder);
            let names = modules_in(&dir).into_iter();
            paths.extend(names.map(|name| format!("{folder}{name}")));
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            // This leaves out links, which could lead back here.
            let inside = entries.filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()));
            let names = inside.filter_map(|entry| entry.file_name().into_string().ok());
            folders.extend(names.map(|name| format!("{folder}{name}/")));
        }
        paths.sort();
        let (mut modules, mut problems) = (Vec::new(), Vec::new());
        for path in paths {
            let file = format!("{path}.cns");
            match read_text(&self.dir.join(&file), &self.shown.join(&file)) {
                Ok(text) => modules.push((path, text)),
                Err(problem) => problems.push(problem),
            }
        }
        (modules, problems)
    }

    /// Suggests what may have been meant by a path that leads nowhere.
    fn instead_of(&self, path: &str) -> Option<String> {
        if let Some(inside) = modules_in(&self.dir.join(path)).first() {
            return Some(format!(
                "`{path}` is a folder; import a file in it, as in `import {path}/{inside}`"
            ));
        }
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let names = modules_in(&self.dir.join(folder));
        let similar = closest(name, names.iter().map(String::as_str))?;
        Some(match folder {
            "" => format!("did you mean `{similar}`?"),
            _ => format!("did you mean `{folder}/{similar}`?"),
        })
    }
}

/// The folder above, without looking at the disk.
fn above(path: &Path) -> PathBuf {
    match path.components().next_back() {
        Some(Component::Normal(_)) => path.parent().unwrap_or(Path::new("")).to_path_buf(),
        Some(Component::CurDir) => PathBuf::from(".."),
        _ => path.join(".."),
    }
}

/// The names of the source files in a folder, in alphabetical order.
fn modules_in(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = entries
        .map(|entry| entry.path())
        .filter(|path| path.is_file());
    let files = files.filter(|file| file.extension().is_some_and(|e| e == "cns"));
    let names = files.filter_map(|file| Some(file.file_stem()?.to_str()?.to_string()));
    let mut names: Vec<String> = names.collect();
    names.sort();
    names
}

/// Reads a source file. `shown` is how messages refer to it.
fn read_text(file: &Path, shown: &Path) -> Result<Text, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", shown.display()))?;
    to_text(bytes, shown)
}

pub fn to_text(bytes: Vec<u8>, shown: &Path) -> Result<Text, String> {
    if bytes.len() > MAX_SOURCE {
        return Err(format!("{} is too large", shown.display()));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok((shown.display().to_string(), text)),
        Err(_) => Err(format!("{} is not valid UTF-8 text", shown.display())),
    }
}

/// Reads `common.toml` and returns the name of the project.
fn manifest(file: &Path) -> Result<String, Problem> {
    let (name, text) = read_text(file, file).map_err(Problem::Other)?;
    check_manifest(&text).map_err(|diags| {
        let mut sources = Sources::default();
        sources.add(name, text);
        Problem::Manifest(sources, diags)
    })
}

fn check_manifest(text: &str) -> Result<String, Vec<Diagnostic>> {
    let problem = |at: std::ops::Range<usize>, message: String, label: &str| {
        Diagnostic::new("E0601", Span::new(at.start, at.end), message, label)
    };
    let table = DeTable::parse(text).map_err(|e| {
        let at = e.span().unwrap_or(0..0);
        vec![problem(
            at,
            "this is not valid TOML".to_string(),
            e.message(),
        )]
    })?;

    let mut diags = Vec::new();
    let mut name = None;
    for (section, content) in table.get_ref() {
        let section_name = section.get_ref().as_ref();
        if section_name != "package" {
            let later = ["dependencies", "application", "runtime", "security"];
            let label = match later.contains(&section_name) {
                true => "not supported yet",
                false => "there is only `package`",
            };
            let message = format!("unknown section `{section_name}`");
            diags.push(problem(section.span(), message, label));
            continue;
        }
        let DeValue::Table(package) = content.get_ref() else {
            let message = "`package` has to be a section".to_string();
            let diag = problem(content.span(), message, "only a value");
            diags.push(diag.help("write `[package]` on a line of its own"));
            continue;
        };
        for (key, value) in package {
            let key_name = key.get_ref().as_ref();
            if !["name", "version"].contains(&key_name) {
                let message = format!("unknown setting `{key_name}`");
                let label = "there are `name` and `version`";
                diags.push(problem(key.span(), message, label));
                continue;
            }
            let given = value.get_ref().as_str();
            let (fits, label) = match key_name {
                "name" => (
                    given.is_some_and(is_name),
                    "lowercase letters a to z, digits and `-`, starting with a letter",
                ),
                _ => (
                    given.is_some_and(is_version),
                    "three numbers in quotes, as in \"0.1.0\"",
                ),
            };
            if !fits {
                let message = format!("this cannot be the {key_name} of a package");
                diags.push(problem(value.span(), message, label));
            }
            if key_name == "name" {
                name = Some(given.unwrap_or_default().to_string());
            }
        }
    }
    if name.is_none() && diags.is_empty() {
        let message = "the package has no name".to_string();
        let diag = problem(0..0, message, "needed in this file");
        diags.push(diag.help("write `[package]`, and below it `name = \"my-api\"`"));
    }
    match name {
        Some(name) if diags.is_empty() => Ok(name),
        _ => {
            diags.sort_by_key(|diag| diag.span.start);
            Err(diags)
        }
    }
}

fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    let number = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    parts.len() == 3 && parts.iter().all(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_above() {
        for (path, expected) in [
            ("", ".."),
            ("..", "../.."),
            (".", ".."),
            ("src", ""),
            ("src/shop", "src"),
            ("../a", ".."),
        ] {
            assert_eq!(above(Path::new(path)), Path::new(expected), "{path}");
        }
    }

    #[test]
    fn manifests() {
        let name = "[package]\nname = \"my-api\"\n";
        assert_eq!(check_manifest(name).unwrap(), "my-api");
        let version = format!("# Mine\n{name}version = \"0.1.0\"");
        assert_eq!(check_manifest(&version).unwrap(), "my-api");
        for wrong in [
            "",
            "[package]",
            "package = 1",
            "[package]\nname = 1",
            "[package]\nname = \"My Api\"",
            "[package]\nname = \"../up\"",
            "[package]\nname = \"a\"\nversion = \"1\"",
            "[package]\nname = \"a\"\nversion = \"1..2\"",
            "[package]\nname = \"a\"\nother = 1",
            "[package]\nname = \"a\"\n[dependencies]",
            "[package\nname = \"a\"",
            "[package]\nname = \"a\"\nname = \"b\"",
        ] {
            assert_eq!(check_manifest(wrong).unwrap_err().len(), 1, "{wrong}");
        }
    }
}
