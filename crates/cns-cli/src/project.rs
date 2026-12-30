//! Where the files of a program are, and what `common.toml` says about it.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use cns_bytecode::Effect;
use cns_sema::allow::Line;
use cns_sema::names::closest;
use cns_syntax::{Diagnostic, ENTRY, MAX_SOURCE, Missing, Package, Sources, Span, Text, Wanted};
use toml::Spanned;
use toml::de::{DeString, DeTable, DeValue};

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
    open: Rc<Open>,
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
}

impl Target {
    /// For a command that was given a file.
    pub fn file(file: PathBuf) -> Self {
        // If something is wrong there, whoever reads the file finds it too.
        let area = Root::of(&file).ok().and_then(|(root, _)| root.area);
        Target {
            file,
            project: None,
            area,
        }
    }

    /// True for a project that has code but no place to start.
    pub fn is_library(&self) -> bool {
        let src = self.file.parent().filter(|_| self.project.is_some());
        src.is_some_and(Path::is_dir) && !self.file.exists()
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
            let Manifest { name, area, .. } = manifest(&shown.join(MANIFEST))?;
            return Ok(Target {
                file: shown.join("src/main.cns"),
                project: Some((shown, name)),
                area,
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
        let dir = folder
            .canonicalize()
            .map_err(|e| Problem::Other(format!("cannot open {}: {e}", folder.display())))?;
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
            _ => format!("{name} ({})", self.home(package).display()),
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
                let path = path_between(from, to).display().to_string();
                (self.new_name(package, other), path, Vec::new())
            }
        };
        allow.push(effect);
        allow.sort_unstable();
        let allow: Vec<String> = allow.iter().map(|effect| format!("\"{effect}\"")).collect();
        let allow = allow.join(", ");
        let line = format!("{name} = {{ path = {path:?}, allow = [{allow}] }}");
        match known {
            Some(_) => format!("write `{line}` in {}", file.display()),
            None => format!("add `{line}` to `[dependencies]` in {}", file.display()),
        }
    }

    /// Reads a module.
    pub fn find(&self, wanted: Wanted) -> Result<Text, Missing> {
        let folder = &self.folders[wanted.package];
        let file = format!("{}.cns", wanted.path);
        let shown = folder.shown.join(&file);
        if folder.dir.join(&file).is_file() {
            return self
                .read(&folder.dir.join(&file), &shown)
                .map_err(|label| Missing { label, help: None });
        }
        Err(Missing {
            label: format!("there is no {}", shown.display()),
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
            && let Ok(real) = file.canonicalize()
            && let Some(text) = self.open.get(&real)
        {
            return Ok((shown.display().to_string(), text.clone()));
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
        if let Some(similar) = closest(name, names.iter().map(String::as_str)) {
            return Some(match folder {
                "" => format!("did you mean `{before}{similar}`?"),
                _ => format!("did you mean `{before}{folder}/{similar}`?"),
            });
        }
        if wanted.name.is_some() {
            return None;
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
                self.manifest_of(wanted.package).display()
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

/// What a `common.toml` says.
struct Manifest {
    name: String,
    dependencies: Vec<Dependency>,
    /// As in `Root`.
    area: Option<usize>,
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
    let mut area = None;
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
            let message = format!("{} is too large", file.display());
            return Err(Problem::Other(message));
        };
        let dependencies = match check_manifest(&text, start as usize) {
            Ok(manifest) => {
                // The others are called what those who use them write.
                if next == 0 {
                    packages[0].name = manifest.name;
                    // It is the program that has a system or not, and with it all that it uses.
                    area = manifest.area;
                }
                manifest.dependencies
            }
            Err(mistakes) => {
                diags.extend(mistakes);
                Vec::new()
            }
        };
        for Dependency {
            name,
            path,
            allow,
            name_span,
            path_span,
        } in dependencies
        {
            let own = [format!("src/{name}.cns"), format!("src/{name}")];
            if let Some(own) = own.iter().find(|own| dir.join(own).exists()) {
                let message = format!("`{name}` would mean two things in an import");
                let label = format!("there is also {}", shown.join(own).display());
                let help =
                    "files use the name written here, so the package can have a different one";
                diags.push(Diagnostic::new("E0601", name_span, message, label).help(help));
            }
            let folder = dir.join(&path).canonicalize().ok();
            let Some(folder) = folder.filter(|folder| folder.join(MANIFEST).is_file()) else {
                let message = format!("cannot find the package `{name}`");
                let wanted = shown.join(&path).join(MANIFEST);
                let label = format!("there is no {}", wanted.display());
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
        open: Rc::default(),
    })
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
    // How much there is, and where that is written.
    let mut memory: Option<(usize, Range<usize>)> = None;
    for (section, content) in table.get_ref() {
        let section_name = section.get_ref().as_ref();
        if !["package", "dependencies"].contains(&section_name) {
            let later = ["application", "runtime", "security"];
            let label = match later.contains(&section_name) {
                true => "not supported yet",
                false => "there are `package` and `dependencies`",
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
    if let (true, Some((_, at)), true) = (has_system, &memory, diags.is_empty()) {
        let message = "only a program without a system has its own memory".to_string();
        let diag = problem(at.clone(), message, "the system decides about this");
        diags.push(diag.help("write `system = \"none\"` too, or use `--memory` for a limit"));
    }
    match name {
        Some(name) if diags.is_empty() => Ok(Manifest {
            name,
            dependencies,
            area: (!has_system).then(|| memory.map_or(USUAL_AREA, |(bytes, _)| bytes)),
        }),
        _ => {
            diags.sort_by_key(|diag| diag.span.start);
            Err(diags)
        }
    }
}

/// Where a mistake is, what it is, a label and maybe some help.
type Mistake = (Range<usize>, String, &'static str, Option<String>);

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
