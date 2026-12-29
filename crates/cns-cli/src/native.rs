//! Makes native programs: writes the C, and lets the C compiler of this computer do the rest.
//!
//! That takes much longer than everything before. So each file of C becomes an object file, which
//! is kept for the next time.

use std::io::{self, ErrorKind};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use std::{env, fs};

use aws_lc_rs::digest;
use cns_ir::{CFile, CProgram};
use cns_syntax::{Diagnostic, Sources};
use cns_system::databases::TemporaryFolder;

use crate::libraries::{self, Libraries};

/// What the C of every program starts with.
const HEADER: &str = include_str!("../../cns-runtime/src/cns.h");

/// The C that is the same for all programs.
const COMMON: [(&str, &str); 2] = [
    ("cns", include_str!("../../cns-runtime/src/cns.c")),
    (
        "cns_tasks",
        include_str!("../../cns-runtime/src/cns_tasks.c"),
    ),
];

/// The functions that are in Rust, as an object file or a library.
const RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cns_runtime.o"));

/// What the C compiler has to know. With `-g1`, a debugger shows the lines of the source. Without
/// the last three, the compiler could assume that something never happens which does, or calculate
/// with more digits than a Float has. `-fexceptions` lets an error end only the request that a task
/// answers.
const OPTIONS: &[&str] = &[
    "-std=gnu11",
    "-g1",
    "-w",
    "-fexceptions",
    "-fwrapv",
    "-fno-strict-aliasing",
    "-ffp-contract=off",
];

/// The same for C that somebody else has written.
const OPTIONS_FOR_OTHERS: &[&str] = &["-O2", "-g1"];

/// How much time the C compiler may take to make a program fast.
#[derive(Clone, Copy, PartialEq)]
pub enum Speed {
    /// For what is passed on to others.
    Program,
    /// For somebody who waits for it after each change. This takes about two thirds of the time.
    Now,
}

impl Speed {
    fn option(self, file: &CFile) -> &'static str {
        // Those that never change are only made once.
        let is_common = COMMON.iter().any(|(name, _)| *name == file.name);
        match self {
            Speed::Now if !is_common => "-O1",
            _ => "-O2",
        }
    }
}

/// Why there is no program.
pub enum Trouble {
    /// Something in the source is wrong.
    Mistakes(Vec<Diagnostic>),
    Other(String),
}

impl From<String> for Trouble {
    fn from(message: String) -> Self {
        Trouble::Other(message)
    }
}

fn with_common(mut files: Vec<CFile>) -> Vec<CFile> {
    files.extend(COMMON.map(|(name, code)| CFile {
        name: name.to_string(),
        code: code.to_string(),
        is_own: false,
    }));
    files
}

/// Writes the C into a folder, and returns the paths of the files.
pub fn write(folder: &Path, files: Vec<CFile>) -> Result<Vec<PathBuf>, String> {
    write_all(folder, &with_common(files))
}

fn write_all(folder: &Path, files: &[CFile]) -> Result<Vec<PathBuf>, String> {
    let cannot = |path: &Path, error| format!("cannot write {}: {error}", path.display());
    fs::create_dir_all(folder).map_err(|error| cannot(folder, error))?;
    let code = files.iter();
    let code = code.map(|file| (format!("{}.c", file.name), file.code.as_bytes()));
    let others = [
        ("cns.h".to_string(), HEADER.as_bytes()),
        ("cns_runtime.o".to_string(), RUNTIME),
    ];
    let mut paths = Vec::new();
    for (name, content) in code.chain(others) {
        let path = folder.join(name);
        fs::write(&path, content).map_err(|error| cannot(&path, error))?;
        paths.push(path);
    }
    Ok(paths)
}

/// Compiles the C into a program at `out`.
pub fn build(program: CProgram, sources: &Sources, out: &Path) -> Result<(), Trouble> {
    if out.is_dir() {
        let message = format!("{} is a folder; name another file with -o", out.display());
        return Err(Trouble::Other(message));
    }
    let compiler = Compiler::new();
    let cache = Cache::open(&compiler);
    Builder::new(program, sources, compiler, Speed::Program)?.build(cache.as_ref(), out)
}

/// Compiles the C and starts the program, which takes the place of this one. It is kept, so if nothing has changed, it
/// starts at once. `name` is what the program is known by.
pub fn run(
    program: CProgram,
    sources: &Sources,
    name: &Path,
    args: &[String],
) -> Result<u8, Trouble> {
    let compiler = Compiler::new();
    let cache = Cache::open(&compiler);
    let builder = Builder::new(program, sources, compiler, Speed::Now)?;
    let temporary = TemporaryFolder::new(false);
    let path = match &cache {
        Some(cache) => {
            let path = cache.program(name);
            let made_from = path.with_extension("from");
            let from = builder.name(cache);
            let is_same = |known: String| known == from;
            if !path.is_file() || !fs::read_to_string(&made_from).is_ok_and(is_same) {
                let _ = fs::remove_file(&made_from);
                // Somebody may still run the one from before.
                let new = path.with_extension(format!("{}.part", std::process::id()));
                let built = builder.build(Some(cache), &new);
                let moved = built.and_then(|()| {
                    let moved = fs::rename(&new, &path);
                    moved.map_err(|error| {
                        Trouble::Other(format!("cannot keep the program: {error}"))
                    })
                });
                if moved.is_err() {
                    let _ = fs::remove_file(&new);
                }
                moved?;
                let _ = fs::write(&made_from, from);
            }
            path
        }
        None => {
            let path = temporary.new_path();
            let path = path.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
            builder.build(None, &path)?;
            path
        }
    };
    let mut command = Command::new(&path);
    command.args(args);
    let cannot = |error| Trouble::Other(format!("cannot start the program: {error}"));
    if cache.is_some() {
        return Err(cannot(command.exec()));
    }
    let status = command.status().map_err(cannot)?;
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    Ok(code.unwrap_or(1))
}

/// What a program is made from.
struct Builder {
    program: CProgram,
    libraries: Libraries,
    compiler: Compiler,
    speed: Speed,
}

impl Builder {
    fn new(
        program: CProgram,
        sources: &Sources,
        compiler: Compiler,
        speed: Speed,
    ) -> Result<Self, Trouble> {
        // So that this is not said about a library first.
        if !program.libraries.is_empty() {
            compiler.version()?;
        }
        let libraries = libraries::find(&program.libraries, sources, &compiler);
        let libraries = libraries.map_err(Trouble::Mistakes)?;
        let program = CProgram {
            files: with_common(program.files),
            ..program
        };
        Ok(Builder {
            program,
            libraries,
            compiler,
            speed,
        })
    }

    fn build(&self, cache: Option<&Cache>, out: &Path) -> Result<(), Trouble> {
        let temporary = TemporaryFolder::new(false);
        let folder = temporary.new_path();
        let folder = folder.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
        write_all(&folder, &self.program.files)?;
        let objects = self.compile(&folder, cache)?;
        let mut linked = self.link(&objects, &folder, out);
        if linked.is_err() && cache.is_some() {
            // Something may have damaged what was kept, such as a power cut. So this makes all of it
            // again.
            let objects = self.compile(&folder, None)?;
            linked = self.link(&objects, &folder, out);
            if let (Ok(()), Some(cache)) = (&linked, cache) {
                for (file, object) in self.program.files.iter().zip(&objects) {
                    cache.keep(&cache.path(file, self.speed), object);
                }
            }
        }
        linked.map_err(|said| {
            let missing = libraries::undefined(&said, &self.program.libraries);
            match missing.is_empty() {
                true => Trouble::Other(said),
                false => Trouble::Mistakes(missing),
            }
        })
    }

    fn link(&self, objects: &[PathBuf], folder: &Path, out: &Path) -> Result<(), String> {
        self.compiler
            .link(objects, folder, &self.libraries.args, out)
    }

    /// Gives all object files. First come those of the program.
    fn compile(&self, folder: &Path, cache: Option<&Cache>) -> Result<Vec<PathBuf>, String> {
        let (files, others) = (&self.program.files, &self.libraries.files);
        let one = |i: usize| match files.get(i) {
            Some(file) => {
                let path = cache.map(|cache| cache.path(file, self.speed));
                kept(cache, path, || {
                    self.compiler.compile(file, self.speed, folder)
                })
            }
            None => {
                let file = &others[i - files.len()];
                let path = cache
                    .map(|cache| cache.path_of_other(file, &self.compiler))
                    .transpose()?;
                let object = folder.join(format!("other_{i}.o"));
                kept(cache, path, || self.compiler.compile_other(file, &object))
            }
        };
        at_once(files.len() + others.len(), one)
    }

    /// Something that is different whenever the program would be.
    fn name(&self, cache: &Cache) -> String {
        let files = self.program.files.iter();
        let own = files.map(|file| cache.path(file, self.speed));
        let others = self.libraries.files.iter();
        let others = others.map(|file| {
            cache
                .path_of_other(file, &self.compiler)
                .unwrap_or_default()
        });
        let all = own.chain(others).map(|path| path.display().to_string());
        // `cns` itself has a part of the program in it.
        let runtime = digest::digest(&digest::SHA256, RUNTIME);
        let all = all.chain([hex(runtime.as_ref())]);
        all.chain(self.libraries.args.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Gives what was made before at this path, or makes and keeps it.
fn kept(
    cache: Option<&Cache>,
    path: Option<PathBuf>,
    make: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let (Some(cache), Some(path)) = (cache, path) else {
        return make();
    };
    if cache.find(&path) {
        return Ok(path);
    }
    let made = make()?;
    cache.keep(&path, &made);
    Ok(made)
}

/// Does something for each number up to `count`, several at a time.
fn at_once(
    count: usize,
    one: impl Fn(usize) -> Result<PathBuf, String> + Sync,
) -> Result<Vec<PathBuf>, String> {
    let next = AtomicUsize::new(0);
    let results: Vec<_> = (0..count).map(|_| Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(count) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let result = one(i);
                    if result.is_err() {
                        // The others would only take time.
                        next.store(count, Ordering::Relaxed);
                    }
                    *results[i].lock().unwrap() = Some(result);
                }
            });
        }
    });
    let results = results.into_iter();
    let mut results: Vec<_> = results
        .filter_map(|result| result.into_inner().unwrap())
        .collect();
    if let Some(at) = results.iter().position(Result::is_err) {
        results.swap(0, at);
    }
    results.into_iter().collect()
}

/// The C compiler of this computer.
pub struct Compiler {
    program: String,
    /// What comes before all other arguments.
    args: Vec<String>,
}

impl Compiler {
    fn new() -> Self {
        let named = env::var("CC").unwrap_or_default();
        let mut words = named.split_whitespace().map(str::to_string);
        Compiler {
            program: words.next().unwrap_or("cc".to_string()),
            args: words.collect(),
        }
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    fn compile(&self, file: &CFile, speed: Speed, folder: &Path) -> Result<PathBuf, String> {
        let object = folder.join(format!("{}.o", file.name));
        let mut command = self.command();
        command
            .arg(speed.option(file))
            .args(OPTIONS)
            // The folder is another one each time, and should not show in the program.
            .arg(format!("-fdebug-prefix-map={}=cns", folder.display()));
        // A debugger looks for the source from here. The rest has none.
        if let (false, Ok(here)) = (file.is_own, env::current_dir()) {
            command.arg(format!("-fdebug-prefix-map={}=cns", here.display()));
        }
        command
            .arg("-c")
            .arg(folder.join(format!("{}.c", file.name)));
        command.arg("-o").arg(&object);
        self.run(command)?;
        Ok(object)
    }

    /// Compiles a C file that somebody has written. What the compiler says about it is shown.
    fn compile_other(&self, file: &Path, object: &Path) -> Result<PathBuf, String> {
        let mut command = self.command();
        command.args(OPTIONS_FOR_OTHERS).arg("-c").arg(file);
        command.arg("-o").arg(object);
        let said = self.run(command)?.stderr;
        eprint!("{}", String::from_utf8_lossy(&said));
        Ok(object.to_path_buf())
    }

    /// What it says about itself.
    fn version(&self) -> Result<Vec<u8>, String> {
        let mut version = self.command();
        version.arg("--version");
        Ok(self.run(version)?.stdout)
    }

    fn link(
        &self,
        objects: &[PathBuf],
        folder: &Path,
        libraries: &[String],
        out: &Path,
    ) -> Result<(), String> {
        let mut command = self.command();
        command.args(objects).arg(folder.join("cns_runtime.o"));
        // HTTP and databases take up much more than everything else. Without them, a program does
        // not have to contain that.
        if cfg!(target_os = "linux") {
            command.arg("-Wl,--gc-sections");
        }
        command.args(libraries).arg("-o").arg(out).arg("-lm");
        self.run(command).map(|_| ())
    }

    fn run(&self, mut command: Command) -> Result<Output, String> {
        let compiler = &self.program;
        let output = command.output().map_err(|error| match error.kind() {
            ErrorKind::NotFound => format!(
                "native programs need a C compiler, and there is no `{compiler}`. Install one, \
                 as with `sudo dnf install gcc` or `sudo apt install gcc`, or name one in the \
                 variable CC"
            ),
            _ => format!("cannot start `{compiler}`: {error}"),
        })?;
        if output.status.success() {
            return Ok(output);
        }
        let said = String::from_utf8_lossy(&output.stderr);
        Err(format!("`{compiler}` failed:\n{}", said.trim_end()))
    }
}

/// The object files from before. Each has a name that is made from everything it depends on, so
/// what is there is always right.
struct Cache {
    folder: PathBuf,
    /// What all of them depend on, apart from the C itself.
    common: digest::Context,
}

/// How long an object file stays that nobody uses.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How often to look for old ones.
const TIDIED: Duration = Duration::from_secs(24 * 60 * 60);

impl Cache {
    /// Gives nothing if there is no place for it. Then programs are built without it.
    fn open(compiler: &Compiler) -> Option<Self> {
        let folder = match env::var_os("XDG_CACHE_HOME").map(PathBuf::from) {
            Some(folder) if folder.is_absolute() => folder,
            _ => env::home_dir()?.join(".cache"),
        };
        let folder = folder.join("cns").join("native");
        fs::create_dir_all(&folder).ok()?;
        // Another version of the compiler can make something else.
        let version = compiler.version().ok()?;

        let mut common = digest::Context::new(&digest::SHA256);
        let options = OPTIONS.join(" ");
        let words = format!("{} {}", compiler.program, compiler.args.join(" "));
        for part in [
            &version,
            words.as_bytes(),
            options.as_bytes(),
            HEADER.as_bytes(),
        ] {
            add(&mut common, part);
        }
        let cache = Cache { folder, common };
        // It is no problem if this does not work.
        let _ = cache.tidy();
        Some(cache)
    }

    fn path(&self, file: &CFile, speed: Speed) -> PathBuf {
        let mut all = self.common.clone();
        add(&mut all, speed.option(file).as_bytes());
        // The names of source files are relative to this.
        let here = env::current_dir().ok().filter(|_| file.is_own);
        let here = here.unwrap_or_default();
        add(&mut all, here.as_os_str().as_encoded_bytes());
        add(&mut all, file.code.as_bytes());
        self.folder.join(hex(all.finish().as_ref()) + ".o")
    }

    /// The same for a C file that somebody has written. It can include others, so what counts is what the
    /// compiler gets after that.
    fn path_of_other(&self, file: &Path, compiler: &Compiler) -> Result<PathBuf, String> {
        let mut command = compiler.command();
        command.args(OPTIONS_FOR_OTHERS).arg("-E").arg(file);
        let mut all = self.common.clone();
        add(&mut all, OPTIONS_FOR_OTHERS.join(" ").as_bytes());
        add(&mut all, &compiler.run(command)?.stdout);
        Ok(self.folder.join(hex(all.finish().as_ref()) + ".o"))
    }

    /// Where to keep the program that is known by this path.
    fn program(&self, name: &Path) -> PathBuf {
        let name = name.canonicalize().unwrap_or(name.to_path_buf());
        let bytes = digest::digest(&digest::SHA256, name.as_os_str().as_encoded_bytes());
        self.folder.join(hex(bytes.as_ref()) + ".run")
    }

    fn find(&self, path: &Path) -> bool {
        // This also notes that somebody uses it. If that is not allowed, it still can be used.
        let opened = fs::File::options().append(true).open(path);
        if let Ok(opened) = opened {
            let _ = opened.set_modified(SystemTime::now());
        }
        path.is_file()
    }

    /// If this does not work, it is compiled again the next time.
    fn keep(&self, path: &Path, object: &Path) {
        // Nobody may ever find half of it. Others can do the same at the same time.
        let part = path.with_extension(format!("{}.part", std::process::id()));
        let kept = fs::copy(object, &part).and_then(|_| fs::rename(&part, path));
        if kept.is_err() {
            let _ = fs::remove_file(&part);
        }
    }

    /// Removes what nobody has used for a long time.
    fn tidy(&self) -> io::Result<()> {
        let last = self.folder.join("tidied");
        let age = |path: &Path| {
            let modified = fs::metadata(path)?.modified()?;
            Ok::<_, io::Error>(modified.elapsed().unwrap_or_default())
        };
        if age(&last).is_ok_and(|age| age < TIDIED) {
            return Ok(());
        }
        fs::write(&last, "")?;
        for entry in fs::read_dir(&self.folder)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let (start, end) = name.split_once('.').unwrap_or_default();
            let is_ours = start.len() == 64
                && start.bytes().all(|byte| byte.is_ascii_hexdigit())
                && (["o", "run", "from"].contains(&end) || end.ends_with(".part"));
            if is_ours && age(&path)? > KEPT {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Adds something such that it is clear where it ends.
fn add(to: &mut digest::Context, part: &[u8]) {
    to.update(&(part.len() as u64).to_le_bytes());
    to.update(part);
}
