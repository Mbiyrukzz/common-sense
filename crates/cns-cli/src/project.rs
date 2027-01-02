//! Where the files of a program are, and what `common.toml` says about it.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use cns_bytecode::Effect;
use cns_sema::allow::Line;
use cns_sema::names::closest;
use cns_syntax::{
    Diagnostic, ENTRY, GODOT, MAX_SOURCE, Missing, Package, Sources, Span, Text, Wanted,
};
use toml::Spanned;
use toml::de::{DeString, DeTable, DeValue};

use crate::paths::{Shown, has_exactly, whole};

pub const MANIFEST: &str = "common.toml";

/// What an editor has instead of some files, because they are not saved yet.
pub type Open = HashMap<PathBuf, String>;

/// Where the modules of a program are, and those of the packages it uses.
pub struct Root {
    /// For each package, the folder that its modules are in.
    folders: Vec<Folder>,
    /// The first one is the program itself.
    pub packages: Vec<Package>,
    /// For each package, what it allows each of its dependencies.
    pub lines: Vec<Vec<Line>>,
    /// Where they are, as written there.
    paths: Vec<Vec<String>>,
    /// How much memory the program has, if it runs without a system.
    pub area: Option<usize>,
    /// What the program is as an app, if it is one.
    pub app: Option<App>,
    /// Whether Godot starts it.
    pub is_for_godot: bool,
    open: Rc<Open>,
}

/// What others see of a program that is an app. On Linux and macOS, nobody does.
#[derive(Clone)]
pub struct App {
    pub title: String,
    /// Different from all other apps in the world, such as `org.example.blocks`.
    pub id: String,
    /// Three numbers, without zeros in front of them.
    pub version: String,
    /// The path of a square picture.
    pub icon: PathBuf,
}

struct Folder {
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
    /// How much memory it has, if it runs without a system.
    pub area: Option<usize>,
    /// Whether Godot starts it. Also true for a single file of such a project.
    pub is_for_godot: bool,
}

impl Target {
    /// For a command that was given a file.
    pub fn file(file: PathBuf) -> Self {
        // If something is wrong there, whoever reads the file finds it too.
        let root = Root::of(&file).ok().map(|(root, _)| root);
        Target {
            file,
            project: None,
            area: root.as_ref().and_then(|root| root.area),
            is_for_godot: root.is_some_and(|root| root.is_for_godot),
        }
    }

    /// True for a project that has code but no place to start.
    pub fn is_library(&self) -> bool {
        let src = self.file.parent().filter(|_| self.project.is_some());
        src.is_some_and(Path::is_dir) && !self.file.exists()
    }

    /// Whether it starts in its file. A library starts nowhere, and a program for Godot in each script.
    pub fn has_start(&self) -> bool {
        !self.is_library() && !self.is_for_godot
    }
}

/// Why something could not be read.
pub enum Problem {
    /// Mistakes in the code, or in `common.toml`.
    Mistakes(Sources, Vec<Diagnostic>),
    Other(String),
}

/// The project that the current folder is in.
pub fn current() -> Result<Target, Problem> {
    let here = std::env::current_dir()
        .map_err(|e| Problem::Other(format!("cannot tell the current folder: {e}")))?;
    let mut shown = PathBuf::new();
    for dir in here.ancestors() {
        if dir.join(MANIFEST).is_file() {
            let manifest = manifest(&shown.join(MANIFEST))?;
            return Ok(Target {
                file: shown.join("src/main.cns"),
                project: Some((shown, manifest.name)),
                area: manifest.area,
                is_for_godot: manifest.godot.is_some(),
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
        Root::with(file, &Rc::default())
    }

    /// The same, with what is open in an editor. Those are the paths without links.
    pub fn with(file: &Path, open: &Rc<Open>) -> Result<(Root, String), Problem> {
        let shown = file.parent().unwrap_or(Path::new(""));
        let folder = match shown.as_os_str().is_empty() {
            true => Path::new("."),
            false => shown,
        };
        let dir = whole(folder)
            .map_err(|e| Problem::Other(format!("cannot open {}: {e}", folder.shown())))?;
        let name = file.file_stem().unwrap_or_default().to_string_lossy();

        // How to get from `src` to the file.
        let mut below: Vec<String> = Vec::new();
        let mut shown_above = shown.to_path_buf();
        for src in dir.ancestors() {
            let project = src.parent().filter(|_| src.ends_with("src"));
            if let Some(project) = project.filter(|project| project.join(MANIFEST).is_file()) {
                let mut root = packages(project, &above(&shown_above))?;
                root.folders[0].shown = shown_above;
                root.open = Rc::clone(open);
                let parts = below.iter().rev().map(String::as_str);
                let parts: Vec<&str> = parts.chain([name.as_ref()]).collect();
                return Ok((root, parts.join("/")));
            }
            let part = src.file_name().unwrap_or_default();
            below.push(part.to_string_lossy().into_owned());
            shown_above = above(&shown_above);
        }
        let shown = shown.to_path_buf();
        let package = Package {
            name: name.to_string(),
            dependencies: Vec::new(),
        };
        let root = Root {
            folders: vec![Folder { dir, shown }],
            packages: vec![package],
            lines: vec![Vec::new()],
            paths: vec![Vec::new()],
            area: None,
            app: None,
            is_for_godot: false,
            open: Rc::clone(open),
        };
        Ok((root, name.into_owned()))
    }

    /// The name of a package, with its folder if others have the same name.
    pub fn shown_name(&self, package: usize) -> String {
        let name = &self.packages[package].name;
        let same = self.packages.iter().filter(|other| other.name == *name);
        match same.count() {
            1 => name.clone(),
            _ => format!("{name} ({})", self.home(package).shown()),
        }
    }

    /// What a package calls another one.
    pub fn name_for(&self, package: usize, other: usize) -> String {
        let mut names = self.packages[package].dependencies.iter();
        match names.find(|(_, index)| *index == other) {
            Some((name, _)) => name.clone(),
            None => self.shown_name(other),
        }
    }

    /// A name under which a package that does not list another one could do so.
    fn new_name(&self, package: usize, other: usize) -> String {
        let name = &self.packages[other].name;
        let used = &self.packages[package].dependencies;
        let dir = &self.folders[package].dir;
        let is_free = |new: &String| {
            let own = [format!("{new}.cns"), new.clone()];
            used.iter().all(|(name, _)| name != new)
                && !own.iter().any(|own| dir.join(own).exists())
        };
        let others = (2..).map(|n| format!("{name}{n}"));
        let mut names = std::iter::once(name.clone()).chain(others);
        names.find(is_free).expect("only some names are used")
    }

    /// Says what to write so that a package allows another one an effect.
    pub fn how_to_allow(&self, package: usize, other: usize, effect: Effect) -> String {
        let file = self.manifest_of(package);
        let mut lines = self.lines[package].iter().zip(&self.paths[package]);
        let known = lines.find(|(line, _)| line.package == other);
        let (name, path, mut allow) = match known {
            Some((line, path)) => {
                let name = self.name_for(package, other);
                (name, path.clone(), line.allow.clone())
            }
            None => {
                let (from, to) = (&self.folders[package].dir, &self.folders[other].dir);
                let path = path_between(from, to).shown();
                (self.new_name(package, other), path, Vec::new())
            }
        };
        allow.push(effect);
        allow.sort_unstable();
        let allow: Vec<String> = allow.iter().map(|effect| format!("\"{effect}\"")).collect();
        let allow = allow.join(", ");
        let line = format!("{name} = {{ path = {path:?}, allow = [{allow}] }}");
        match known {
            Some(_) => format!("write `{line}` in {}", file.shown()),
            None => format!("add `{line}` to `[dependencies]` in {}", file.shown()),
        }
    }

    /// Reads a module.
    pub fn find(&self, wanted: Wanted) -> Result<Text, Missing> {
        let folder = &self.folders[wanted.package];
        let file = format!("{}.cns", wanted.path);
        let shown = folder.shown.join(&file);
        if has_exactly(&folder.dir, &file) {
            return self
                .read(&folder.dir.join(&file), &shown)
                .map_err(|label| Missing { label, help: None });
        }
        Err(Missing {
            label: format!("there is no {}", shown.shown()),
            help: self.instead_of(&wanted),
        })
    }

    /// Reads every module of the program itself. Also returns what went wrong
    /// with others.
    pub fn all(&self) -> (Vec<(String, Text)>, Vec<String>) {
        let root = &self.folders[0];
        let mut paths: Vec<String> = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let dir = root.dir.join(&folder);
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
            match self.read(&root.dir.join(&file), &root.shown.join(&file)) {
                Ok(text) => modules.push((path, text)),
                Err(problem) => problems.push(problem),
            }
        }
        (modules, problems)
    }

    /// Reads a file, or takes what an editor has instead.
    fn read(&self, file: &Path, shown: &Path) -> Result<Text, String> {
        if !self.open.is_empty()
            && let Ok(real) = whole(file)
            && let Some(text) = self.open.get(&real)
        {
            return Ok((shown.shown(), text.clone()));
        }
        read_text(file, shown)
    }

    /// Suggests what may have been meant by a path that leads nowhere.
    fn instead_of(&self, wanted: &Wanted) -> Option<String> {
        let dir = &self.folders[wanted.package].dir;
        let path = wanted.path;
        if let (Some(package), ENTRY) = (wanted.name, path) {
            let modules = modules_in(dir);
            let inside = modules.iter().find(|name| *name != "main")?;
            return Some(format!(
                "that is what `{package}` alone stands for; \
                 import another file, as in `import {package}/{inside}`"
            ));
        }
        let before = wanted.name.map_or(String::new(), |name| format!("{name}/"));
        if let Some(inside) = modules_in(&dir.join(path)).first() {
            let path = format!("{before}{path}");
            return Some(format!(
                "`{path}` is a folder; import a file in it, as in `import {path}/{inside}`"
            ));
        }
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let names = modules_in(&dir.join(folder));
        // An import can only name files without capital letters.
        let same = |known: &&String| known.eq_ignore_ascii_case(name);
        if let Some(file) = names.iter().find(same) {
            return Some(format!(
                "names of modules have no capital letters, so rename {file}.cns to {name}.cns"
            ));
        }
        if let Some(similar) = closest(name, names.iter().map(String::as_str)) {
            return Some(match folder {
                "" => format!("did you mean `{before}{similar}`?"),
                _ => format!("did you mean `{before}{folder}/{similar}`?"),
            });
        }
        if wanted.name.is_some() {
            return None;
        }
        if path == GODOT {
            let help = "this is there in projects for Godot, which have the line `[godot]` in their common.toml; \
                        `cns new --godot island` makes one";
            return Some(help.to_string());
        }
        // It may be meant as the name of a package.
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        let names = |package: &'_ Package| -> Vec<String> {
            let all = package.dependencies.iter();
            all.map(|(name, _)| name.clone()).collect()
        };
        let own = names(&self.packages[wanted.package]);
        if let Some(similar) = closest(first, own.iter().map(String::as_str)) {
            return Some(match rest {
                "" => format!("did you mean `{similar}`?"),
                _ => format!("did you mean `{similar}/{rest}`?"),
            });
        }
        let mut others = self.packages.iter().flat_map(names);
        others.any(|name| name == first).then(|| {
            format!(
                "only another package uses `{first}`; \
                 to use it here, add it to `[dependencies]` in {}",
                self.manifest_of(wanted.package).shown()
            )
        })
    }

    /// Where the `common.toml` of a package is.
    pub fn manifest_of(&self, package: usize) -> PathBuf {
        self.home(package).join(MANIFEST)
    }

    /// The folder of a package.
    fn home(&self, package: usize) -> PathBuf {
        above(&self.folders[package].shown)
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

/// How to get from the folder of a package to that of another one, given where
/// both have their modules, without links and `..`.
fn path_between(from: &Path, to: &Path) -> PathBuf {
    let (from, to) = (from.parent().unwrap_or(from), to.parent().unwrap_or(to));
    let same = from.components().zip(to.components());
    let same = same.take_while(|(a, b)| a == b).count();
    let up = from.components().skip(same).map(|_| Component::ParentDir);
    up.chain(to.components().skip(same)).collect()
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
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", shown.shown()))?;
    to_text(bytes, shown)
}

pub fn to_text(bytes: Vec<u8>, shown: &Path) -> Result<Text, String> {
    if bytes.len() > MAX_SOURCE {
        return Err(format!("{} is too large", shown.shown()));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok((shown.shown(), text)),
        Err(_) => Err(format!("{} is not valid UTF-8 text", shown.shown())),
    }
}

/// What a `common.toml` says.
struct Manifest {
    name: String,
    dependencies: Vec<Dependency>,
    /// As in `Root`.
    area: Option<usize>,
    /// The icon is as written there, and nobody has looked at it yet.
    app: Option<(App, Span)>,
    /// Where `[godot]` is, if it is there.
    godot: Option<Span>,
}

/// What a program without a system has if `common.toml` does not say it.
const USUAL_AREA: usize = 16 << 20;

/// `name = { path = "../name", allow = ["fs"] }`
struct Dependency {
    name: String,
    path: String,
    allow: Vec<Effect>,
    name_span: Span,
    path_span: Span,
}

fn manifest(file: &Path) -> Result<Manifest, Problem> {
    let (name, text) = read_text(file, file).map_err(Problem::Other)?;
    check_manifest(&text, 0).map_err(|diags| {
        let mut sources = Sources::default();
        sources.add(name, text);
        Problem::Mistakes(sources, diags)
    })
}

/// Finds the package in the folder `dir`, and every package that it uses,
/// directly or not. A folder that is used twice is still one package.
fn packages(dir: &Path, shown: &Path) -> Result<Root, Problem> {
    let mut sources = Sources::default();
    let mut diags = Vec::new();
    let mut known = HashMap::from([(dir.to_path_buf(), 0)]);
    let mut folders = vec![(dir.to_path_buf(), shown.to_path_buf())];
    let mut packages = vec![Package::default()];
    let (mut lines, mut paths) = (Vec::new(), Vec::new());
    let (mut area, mut app, mut godot) = (None, None, None);
    // Where each dependency is written.
    let mut spans: Vec<Vec<Span>> = Vec::new();
    // This loop makes the list longer.
    let mut next = 0;
    while let Some((dir, shown)) = folders.get(next).cloned() {
        spans.push(Vec::new());
        lines.push(Vec::new());
        paths.push(Vec::new());
        let file = shown.join(MANIFEST);
        let (name, text) = read_text(&dir.join(MANIFEST), &file).map_err(Problem::Other)?;
        let Some(start) = sources.add(name, text.clone()) else {
            let message = format!("{} is too large", file.shown());
            return Err(Problem::Other(message));
        };
        let dependencies = match check_manifest(&text, start as usize) {
            Ok(manifest) => {
                // The others are called what those who use them write.
                if next == 0 {
                    packages[0].name = manifest.name;
                    // It is the program that has a system or not, and with it all that it uses.
                    area = manifest.area;
                    godot = manifest.godot;
                    app = manifest.app.and_then(|(mut own, span)| {
                        let found = icon(&dir.join(&own.icon));
                        own.icon = shown.join(own.icon);
                        let Err(why) = found else {
                            return Some(own);
                        };
                        let message = format!("{} cannot be the icon of an app", own.icon.shown());
                        let help = "it has to be a PNG file with a square picture, from 256 to 1024 dots wide";
                        diags.push(Diagnostic::new("E0601", span, message, why).help(help));
                        None
                    });
                }
                manifest.dependencies
            }
            Err(mistakes) => {
                diags.extend(mistakes);
                Vec::new()
            }
        };
        // In a program for Godot, this is also so for the packages that it uses.
        let own = format!("src/{GODOT}.cns");
        if let Some(span) = godot.filter(|_| dir.join(&own).exists()) {
            let message = format!("`{GODOT}` would mean two things in an import");
            let label = format!("there is also {}", shown.join(own).shown());
            let help = "give that file another name";
            diags.push(Diagnostic::new("E0601", span, message, label).help(help));
        }
        for Dependency {
            name,
            path,
            allow,
            name_span,
            path_span,
        } in dependencies
        {
            if godot.is_some() && name == GODOT {
                let message = format!("`{name}` would mean two things in an import");
                let label = format!("with `[{GODOT}]`, it is Godot itself");
                let help =
                    "files use the name written here, so the package can have a different one";
                diags.push(Diagnostic::new("E0601", name_span, message, label).help(help));
            }
            let own = [format!("src/{name}.cns"), format!("src/{name}")];
            if let Some(own) = own.iter().find(|own| dir.join(own).exists()) {
                let message = format!("`{name}` would mean two things in an import");
                let label = format!("there is also {}", shown.join(own).shown());
                let help =
                    "files use the name written here, so the package can have a different one";
                diags.push(Diagnostic::new("E0601", name_span, message, label).help(help));
            }
            let folder = whole(&dir.join(&path)).ok();
            let Some(folder) = folder.filter(|folder| folder.join(MANIFEST).is_file()) else {
                let message = format!("cannot find the package `{name}`");
                let wanted = shown.join(&path).join(MANIFEST);
                let label = format!("there is no {}", wanted.shown());
                let help = "the path starts at the folder of this file";
                diags.push(Diagnostic::new("E0601", path_span, message, label).help(help));
                continue;
            };
            let index = *known.entry(folder).or_insert_with_key(|folder| {
                folders.push((folder.clone(), shown.join(&path)));
                packages.push(Package {
                    name: name.clone(),
                    dependencies: Vec::new(),
                });
                packages.len() - 1
            });
            packages[next].dependencies.push((name, index));
            spans[next].push(path_span);
            lines[next].push(Line {
                package: index,
                allow,
            });
            paths[next].push(path);
        }
        next += 1;
    }
    find_circles(&packages, &spans, &mut diags);
    if !diags.is_empty() {
        return Err(Problem::Mistakes(sources, diags));
    }
    let src = |(dir, shown): (PathBuf, PathBuf)| Folder {
        dir: dir.join("src"),
        shown: shown.join("src"),
    };
    Ok(Root {
        folders: folders.into_iter().map(src).collect(),
        packages,
        lines,
        paths,
        area,
        app,
        is_for_godot: godot.is_some(),
        open: Rc::default(),
    })
}

/// Finds out from the first bytes of a picture whether it can be an icon. If not, this says why.
fn icon(path: &Path) -> Result<(), String> {
    let mut start = [0; 24];
    let read = File::open(path).and_then(|mut file| file.read_exact(&mut start));
    read.map_err(|error| match error.kind() {
        ErrorKind::NotFound => "there is no such file".to_string(),
        ErrorKind::UnexpectedEof => "this is no PNG file".to_string(),
        _ => format!("cannot read it: {error}"),
    })?;
    // First comes always the same, and then the width and the height, each in 4 bytes.
    let (is_png, size) = (
        start.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
        &start[16..],
    );
    let (width, height) = size.split_at(4);
    let number = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0, |all, byte| all << 8 | u32::from(*byte))
    };
    match (number(width), number(height)) {
        _ if !is_png => Err("this is no PNG file".to_string()),
        (width, height) if width != height => {
            Err(format!("it is {width} dots wide and {height} high"))
        }
        (width, _) if !(256..=1024).contains(&width) => Err(format!("it is {width} dots wide")),
        _ => Ok(()),
    }
}

/// Reports packages that need themselves. `spans` has the place of every
/// dependency.
fn find_circles(packages: &[Package], spans: &[Vec<Span>], diags: &mut Vec<Diagnostic>) {
    let mut done = vec![false; packages.len()];
    let mut open = vec![false; packages.len()];
    // The packages on the way here, and which dependency of each is next.
    let mut path = vec![(0, 0)];
    open[0] = true;
    while let Some((package, next)) = path.last_mut() {
        let package = *package;
        let Some((name, wanted)) = packages[package].dependencies.get(*next) else {
            (open[package], done[package]) = (false, true);
            path.pop();
            continue;
        };
        let span = spans[package][*next];
        *next += 1;
        if open[*wanted] {
            let (message, label) = match *wanted == package {
                true => (
                    "a package cannot use itself".to_string(),
                    "this is the same folder",
                ),
                false => (
                    "packages cannot use each other in a circle".to_string(),
                    "this package uses the one in this file, directly or not",
                ),
            };
            let help = format!("move what both need out of `{name}`, into a package of its own");
            let mut diag = Diagnostic::new("E0601", span, message, label);
            diag.help = (*wanted != package).then_some(help);
            diags.push(diag);
        } else if !done[*wanted] {
            open[*wanted] = true;
            path.push((*wanted, 0));
        }
    }
}

/// `start` is the position of the text among all files.
fn check_manifest(text: &str, start: usize) -> Result<Manifest, Vec<Diagnostic>> {
    let span = |at: Range<usize>| Span::new(start + at.start, start + at.end);
    let problem =
        |at, message: String, label: &str| Diagnostic::new("E0601", span(at), message, label);
    let table = DeTable::parse(text).map_err(|e| {
        let message = "this is not valid TOML".to_string();
        vec![problem(e.span().unwrap_or(0..0), message, e.message())]
    })?;

    let mut diags = Vec::new();
    let mut name = None;
    let mut dependencies = Vec::new();
    let mut has_system = true;
    let mut version: Option<(&str, Range<usize>)> = None;
    let mut app = None;
    let mut godot = None;
    // How much there is, and where that is written.
    let mut memory: Option<(usize, Range<usize>)> = None;
    for (section, content) in table.get_ref() {
        let section_name = section.get_ref().as_ref();
        if !["package", "dependencies", "app", "godot"].contains(&section_name) {
            let later = ["runtime", "security"];
            let label = match later.contains(&section_name) {
                true => "not supported yet",
                false => "there are `package`, `dependencies`, `app` and `godot`",
            };
            let message = format!("unknown section `{section_name}`");
            diags.push(problem(section.span(), message, label));
            continue;
        }
        let DeValue::Table(settings) = content.get_ref() else {
            let message = format!("`{section_name}` has to be a section");
            let diag = problem(content.span(), message, "only a value");
            diags.push(diag.help(format!("write `[{section_name}]` on a line of its own")));
            continue;
        };
        if section_name == "dependencies" {
            for (key, value) in settings {
                match dependency(key, value) {
                    Ok((path, allow)) => dependencies.push(Dependency {
                        name: key.get_ref().to_string(),
                        path: path.get_ref().to_string(),
                        allow,
                        name_span: span(key.span()),
                        path_span: span(path.span()),
                    }),
                    Err((at, message, label, help)) => {
                        let mut diag = problem(at, message, label);
                        diag.help = help;
                        diags.push(diag);
                    }
                }
            }
            continue;
        }
        if section_name == "godot" {
            for (key, _) in settings {
                let message = format!("unknown setting `{}`", key.get_ref());
                diags.push(problem(key.span(), message, "there are none for Godot"));
            }
            godot = Some(section.span());
            continue;
        }
        if section_name == "app" {
            match about_app(section, settings) {
                Ok((given, icon)) => app = Some((given, icon, section.span())),
                Err(mistakes) => {
                    diags.extend(mistakes.into_iter().map(|(at, message, label, help)| {
                        let mut diag = problem(at, message, label);
                        diag.help = help;
                        diag
                    }))
                }
            }
            continue;
        }
        for (key, value) in settings {
            let key_name = key.get_ref().as_ref();
            if !["name", "version", "system", "memory"].contains(&key_name) {
                let message = format!("unknown setting `{key_name}`");
                let label = "there are `name`, `version`, `system` and `memory`";
                diags.push(problem(key.span(), message, label));
                continue;
            }
            let given = value.get_ref().as_str();
            match key_name {
                "system" => {
                    has_system = given != Some("none");
                    if has_system {
                        let message = "unknown system".to_string();
                        let label = "there is only \"none\", for a program that runs without one";
                        diags.push(problem(value.span(), message, label));
                    }
                    continue;
                }
                "memory" => {
                    match given.and_then(size) {
                        Some(bytes) => memory = Some((bytes, key.span())),
                        None => {
                            let message = "this cannot be the memory of a program".to_string();
                            let label = "from \"1 MiB\" to \"2 GiB\", in quotes";
                            diags.push(problem(value.span(), message, label));
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let (fits, label) = match key_name {
                "name" => (
                    given.is_some_and(|name| is_name(name, '-')),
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
            match key_name {
                "name" => name = Some(given.unwrap_or_default().to_string()),
                _ => version = given.map(|given| (given, value.span())),
            }
        }
    }
    if name.is_none() && diags.is_empty() {
        let message = "the package has no name".to_string();
        let diag = problem(0..0, message, "needed in this file");
        diags.push(diag.help("write `[package]`, and below it `name = \"my-api\"`"));
    }
    if let (true, Some((_, at)), true) = (has_system, &memory, diags.is_empty()) {
        let message = "only a program without a system has its own memory".to_string();
        let diag = problem(at.clone(), message, "the system decides about this");
        diags.push(diag.help("write `system = \"none\"` too, or use `--memory` for a limit"));
    }
    if let (Some((app, ..)), true) = (&mut app, diags.is_empty()) {
        let (given, at) = version.unwrap_or(("0.1.0", 0..0));
        match version_of_app(given) {
            Some(version) => app.version = version,
            None => {
                let message = "this cannot be the version of an app".to_string();
                let label = "TVs by Samsung have no higher one than \"255.255.65535\"";
                diags.push(problem(at, message, label));
            }
        }
    }
    if let (Some((.., at)), false, true) = (&app, has_system, diags.is_empty()) {
        let message = "a program without a system cannot be an app".to_string();
        let label = "`system = \"none\"` says that it is one";
        diags.push(problem(at.clone(), message, label));
    }
    if let (Some(at), false, true) = (&godot, has_system, diags.is_empty()) {
        let message = "a program without a system cannot be for Godot".to_string();
        let label = "`system = \"none\"` says that it is one";
        diags.push(problem(at.clone(), message, label));
    }
    if let (Some((.., at)), Some(_), true) = (&app, &godot, diags.is_empty()) {
        let message = "a program for Godot cannot be an app of its own".to_string();
        let label = "Godot makes the app, and has settings for what is written here";
        diags.push(problem(at.clone(), message, label));
    }
    match name {
        Some(name) if diags.is_empty() => Ok(Manifest {
            name,
            dependencies,
            area: (!has_system).then(|| memory.map_or(USUAL_AREA, |(bytes, _)| bytes)),
            app: app.map(|(app, icon, _)| (app, span(icon))),
            godot: godot.map(span),
        }),
        _ => {
            diags.sort_by_key(|diag| diag.span.start);
            Err(diags)
        }
    }
}

/// Where a mistake is, what it is, a label and maybe some help.
type Mistake = (Range<usize>, String, &'static str, Option<String>);

/// Returns what is under `[app]`, still without the version, and where the icon is written.
fn about_app(
    section: &Spanned<DeString>,
    settings: &DeTable,
) -> Result<(App, Range<usize>), Vec<Mistake>> {
    let mut app = App {
        title: String::new(),
        id: String::new(),
        version: String::new(),
        icon: PathBuf::new(),
    };
    let mut icon = 0..0;
    let mut mistakes = Vec::new();
    for (key, value) in settings {
        let name = key.get_ref().as_ref();
        let given = value.get_ref().as_str().unwrap_or_default();
        let (fits, label) = match name {
            "title" => {
                app.title = given.to_string();
                (
                    is_title(given),
                    "1 to 50 characters in quotes, all in one line",
                )
            }
            "id" => {
                app.id = given.to_string();
                (
                    is_id(given),
                    "names with a `.` between them, as in \"org.example.blocks\"",
                )
            }
            "icon" => {
                (app.icon, icon) = (given.into(), value.span());
                (
                    !given.is_empty(),
                    "the path of a PNG file in quotes, as in \"icon.png\"",
                )
            }
            _ => {
                let label = "there are `title`, `id` and `icon`";
                mistakes.push((key.span(), format!("unknown setting `{name}`"), label, None));
                continue;
            }
        };
        if !fits {
            let message = format!("this cannot be the {name} of an app");
            let help = (name == "id").then(|| {
                "each name has only the letters a to z and digits, and starts with a letter. Whoever has an address on \
                 the web can turn that around, so that nobody else has the same id"
                    .to_string()
            });
            mistakes.push((value.span(), message, label, help));
        }
    }
    let examples = [
        ("title", "Blocks"),
        ("id", "org.example.blocks"),
        ("icon", "icon.png"),
    ];
    let mut missing = examples
        .into_iter()
        .filter(|(name, _)| !settings.contains_key(*name));
    if let (Some((name, example)), true) = (missing.next(), mistakes.is_empty()) {
        let help = Some(format!("write `{name} = \"{example}\"` below it"));
        let message = format!("the app has no {name}");
        mistakes.push((
            section.span(),
            message,
            "an app needs a title, an id and an icon",
            help,
        ));
    }
    match mistakes.is_empty() {
        true => Ok((app, icon)),
        false => Err(mistakes),
    }
}

/// Returns what is in `name = { path = "../name", allow = ["fs"] }`.
fn dependency<'v>(
    key: &Spanned<DeString>,
    value: &'v Spanned<DeValue>,
) -> Result<(Spanned<&'v str>, Vec<Effect>), Mistake> {
    let name = key.get_ref().as_ref();
    if name == "std" {
        let message = "a package cannot be called `std` here".to_string();
        let label = "set aside for the standard library";
        return Err((key.span(), message, label, None));
    }
    if !is_name(name, '_') {
        let message = format!("files could not import `{name}`");
        let label = "lowercase letters a to z, digits and `_`, starting with a letter";
        let help = Some(name.replace('-', "_")).filter(|name| is_name(name, '_'));
        let help =
            help.map(|name| format!("write `{name}`; it can differ from the package's own name"));
        return Err((key.span(), message, label, help));
    }
    let help = || Some(format!("write `{name} = {{ path = \"../{name}\" }}`"));
    let DeValue::Table(settings) = value.get_ref() else {
        let message = format!("this does not say where `{name}` is");
        let label = "only packages from other folders are supported";
        return Err((value.span(), message, label, help()));
    };
    let (mut path, mut allow) = (None, Vec::new());
    for (key, value) in settings {
        match key.get_ref().as_ref() {
            "path" => path = Some(value),
            "allow" => allow = allowed(name, value)?,
            other => {
                let message = format!("unknown setting `{other}`");
                let label = "there are `path` and `allow`";
                return Err((key.span(), message, label, help()));
            }
        }
    }
    match path.map(|path| (path, path.get_ref().as_str())) {
        Some((at, Some(path))) => Ok((Spanned::new(at.span(), path), allow)),
        Some((at, None)) => {
            let message = "this cannot be a path".to_string();
            Err((at.span(), message, "a text in quotes is needed", help()))
        }
        None => {
            let message = format!("this does not say where `{name}` is");
            Err((value.span(), message, "`path` is missing", help()))
        }
    }
}

/// Returns the effects in `allow = ["fs"]`.
fn allowed(name: &str, value: &Spanned<DeValue>) -> Result<Vec<Effect>, Mistake> {
    let DeValue::Array(items) = value.get_ref() else {
        let message = format!("this does not say what `{name}` may do");
        let help = Some("write `allow = [\"fs\"]`".to_string());
        return Err((value.span(), message, "a list of effects is needed", help));
    };
    let mut allow = Vec::new();
    for item in items {
        let given = item.get_ref().as_str().unwrap_or_default();
        let Some(effect) = Effect::ALL.into_iter().find(|e| e.to_string() == given) else {
            let label = match given {
                "run" => "not supported yet",
                _ => "there are \"fs\", \"net\", \"sql\", \"env\" and \"raw\"",
            };
            let message = "unknown effect".to_string();
            return Err((item.span(), message, label, None));
        };
        if allow.contains(&effect) {
            let message = format!("`{effect}` is allowed twice");
            return Err((item.span(), message, "leave this out", None));
        }
        allow.push(effect);
    }
    Ok(allow)
}

/// `mark` is allowed in it as well.
pub fn is_name(name: &str, mark: char) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == mark)
}

/// The bytes in `16 MiB`.
fn size(text: &str) -> Option<usize> {
    let (number, unit) = text.split_once(' ')?;
    let unit = match unit {
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        _ => return None,
    };
    let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    let number: usize = is_number.then(|| number.parse().ok())??;
    let bytes = number.checked_mul(unit)?;
    (1 << 20..=2 << 30).contains(&bytes).then_some(bytes)
}

fn is_title(title: &str) -> bool {
    let count = title.chars().count();
    (1..=50).contains(&count) && !title.trim().is_empty() && !title.contains(char::is_control)
}

/// Whether this can be the id of an app everywhere. Each system also allows some other characters, but not the same ones.
fn is_id(id: &str) -> bool {
    id.len() <= 100 && id.contains('.') && id.split('.').all(|part| is_name(part, 'a'))
}

/// The same version without zeros in front of its numbers, if all systems can have it.
fn version_of_app(version: &str) -> Option<String> {
    let numbers = version.split('.').map(|part| part.parse::<u32>().ok());
    let numbers = numbers.collect::<Option<Vec<u32>>>()?;
    let fits = numbers
        .iter()
        .zip([255, 255, 65535])
        .all(|(number, most)| *number <= most);
    fits.then(|| {
        numbers
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".")
    })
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
        assert_eq!(check_manifest(name, 0).unwrap().name, "my-api");
        let version = format!("# Mine\n{name}version = \"0.1.0\"");
        assert_eq!(check_manifest(&version, 0).unwrap().name, "my-api");
        for (section, count) in [
            ("[dependencies]", 0),
            (
                "[dependencies]\na = { path = \"../a\" }\nb_2 = {path=\"/b\"}",
                2,
            ),
            ("[dependencies.a]\npath = \"../a\"", 1),
        ] {
            let manifest = check_manifest(&format!("{name}{section}"), 0).unwrap();
            assert_eq!(manifest.dependencies.len(), count, "{section}");
        }
        for (rest, area) in [
            ("", None),
            ("system = \"none\"", Some(16 << 20)),
            ("system = \"none\"\nmemory = \"1 MiB\"", Some(1 << 20)),
            ("memory = \"2 GiB\"\nsystem = \"none\"", Some(2 << 30)),
            ("system = \"none\"\nmemory = \"1500 KiB\"", Some(1500 << 10)),
        ] {
            let manifest = check_manifest(&format!("{name}{rest}"), 0).unwrap();
            assert_eq!(manifest.area, area, "{rest}");
        }
        let app = "[app]\ntitle = \"Blocks\"\nid = \"org.example.blocks\"\nicon = \"a/icon.png\"\n";
        for (rest, version) in [
            ("", "0.1.0"),
            ("version = \"1.02.0\"", "1.2.0"),
            ("version = \"255.255.65535\"", "255.255.65535"),
        ] {
            let manifest = check_manifest(&format!("{name}{rest}\n{app}"), 0).unwrap();
            let (app, icon) = manifest.app.unwrap();
            let found = (app.title.as_str(), app.id.as_str(), app.version.as_str());
            assert_eq!(found, ("Blocks", "org.example.blocks", version));
            assert_eq!(app.icon, Path::new("a/icon.png"));
            assert_eq!(icon.end - icon.start, 12);
        }
        assert!(check_manifest(name, 0).unwrap().app.is_none());
        let godot = check_manifest(&format!("{name}[godot]\n"), 0)
            .unwrap()
            .godot;
        assert_eq!(godot.map(|span| (span.start, span.end)), Some((27, 32)));
        assert!(check_manifest(name, 0).unwrap().godot.is_none());
        for (from, to) in [
            ("\"Blocks\"", "1"),
            ("Blocks", ""),
            ("Blocks", "  "),
            ("Blocks", "Two\\nlines"),
            ("Blocks", &"a".repeat(51)),
            ("org.example.blocks", "blocks"),
            ("org.example.blocks", "org..blocks"),
            ("org.example.blocks", "org.example.Blocks"),
            ("org.example.blocks", "org.example.my-blocks"),
            ("org.example.blocks", "org.example.2blocks"),
            ("org.example.blocks", "org.example.blocks."),
            ("org.example.blocks", &format!("a.{}", "a".repeat(100))),
            ("a/icon.png", ""),
            ("\"a/icon.png\"", "[]"),
            ("title = \"Blocks\"\n", ""),
            ("id = \"org.example.blocks\"\n", ""),
            ("icon = \"a/icon.png\"\n", ""),
            ("title", "color = 1\ntitle"),
            ("[app]", "version = \"256.0.0\"\n[app]"),
            ("[app]", "version = \"0.0.99999999999\"\n[app]"),
            ("[app]", "system = \"none\"\n[app]"),
            ("[app]", "[godot]\n[app]"),
        ] {
            let wrong = format!("{name}{}", app.replace(from, to));
            assert_eq!(check_manifest(&wrong, 0).err().unwrap().len(), 1, "{wrong}");
        }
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
            "[package]\nname = \"a\"\n[security]",
            "[package]\nname = \"a\"\n[godot]\nversion = \"4.8\"",
            "[package]\nname = \"a\"\nsystem = \"none\"\n[godot]",
            "godot = true\n[package]\nname = \"a\"",
            "[package]\nname = \"a\"\nsystem = \"linux\"",
            "[package]\nname = \"a\"\nmemory = \"16 MiB\"",
            "[package]\nname = \"a\"\nsystem = \"none\"\nmemory = 16",
            "[package]\nname = \"a\"\nsystem = \"none\"\nmemory = \"16\"",
            "[package]\nname = \"a\"\nsystem = \"none\"\nmemory = \"1023 KiB\"",
            "[package]\nname = \"a\"\nsystem = \"none\"\nmemory = \"3 GiB\"",
            "[package]\nname = \"a\"\nsystem = \"none\"\nmemory = \"+16 MiB\"",
            "dependencies = 1\n[package]\nname = \"a\"",
            "[package]\nname = \"a\"\n[dependencies]\nb = \"1.0\"",
            "[package]\nname = \"a\"\n[dependencies]\nb = {}",
            "[package]\nname = \"a\"\n[dependencies]\nb = { path = 1 }",
            "[package]\nname = \"a\"\n[dependencies]\nb = { path = \"b\", version = \"1\" }",
            "[package]\nname = \"a\"\n[dependencies]\nb-c = { path = \"b\" }",
            "[package]\nname = \"a\"\n[dependencies]\nstd = { path = \"b\" }",
            "[package]\nname = \"a\"\n[dependencies]\nb = { path = \"b\" }\nb = { path = \"c\" }",
            "[package\nname = \"a\"",
            "[package]\nname = \"a\"\nname = \"b\"",
        ] {
            assert_eq!(check_manifest(wrong, 0).err().unwrap().len(), 1, "{wrong}");
        }
    }
}
