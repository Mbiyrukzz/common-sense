//! Makes native programs: writes the C, and lets the C compiler of this computer do the rest.
//!
//! That takes much longer than everything before. So each file of C becomes an object file, which
//! is kept for the next time.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use std::{env, fs};

use aws_lc_rs::digest;
use cns_ir::CFile;
use cns_system::databases::TemporaryFolder;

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
    "-O2",
    "-g1",
    "-w",
    "-fexceptions",
    "-fwrapv",
    "-fno-strict-aliasing",
    "-ffp-contract=off",
];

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
    let files = with_common(files);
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
pub fn build(files: Vec<CFile>, out: &Path) -> Result<(), String> {
    if out.is_dir() {
        return Err(format!(
            "{} is a folder; name another file with -o",
            out.display()
        ));
    }
    let temporary = TemporaryFolder::new(false);
    let folder = temporary.new_path();
    let folder = folder.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
    write(&folder, files.clone())?;
    let files = with_common(files);

    let compiler = Compiler::new();
    let cache = Cache::open(&compiler);
    let objects = compile(&files, &folder, &compiler, cache.as_ref())?;
    let linked = compiler.link(&objects, &folder, out);
    if linked.is_ok() || cache.is_none() {
        return linked;
    }
    // Something may have damaged what was kept, such as a power cut. So this makes all of it
    // again.
    let objects = compile(&files, &folder, &compiler, None)?;
    compiler.link(&objects, &folder, out)?;
    for (file, object) in files.iter().zip(&objects) {
        cache.iter().for_each(|cache| cache.keep(file, object));
    }
    Ok(())
}

/// Gives an object file for each file of C. Those that nobody has compiled before are made in
/// `folder`, several at a time.
fn compile(
    files: &[CFile],
    folder: &Path,
    compiler: &Compiler,
    cache: Option<&Cache>,
) -> Result<Vec<PathBuf>, String> {
    let object = |file: &CFile| {
        if let Some(known) = cache.and_then(|cache| cache.find(file)) {
            return Ok(known);
        }
        let made = compiler.compile(file, folder)?;
        if let Some(cache) = cache {
            cache.keep(file, &made);
        }
        Ok(made)
    };
    let next = AtomicUsize::new(0);
    let results: Vec<_> = files.iter().map(|_| Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(files.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(i) else { break };
                    let result = object(file);
                    if result.is_err() {
                        // The others would only take time.
                        next.store(files.len(), Ordering::Relaxed);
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
struct Compiler {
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

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    fn compile(&self, file: &CFile, folder: &Path) -> Result<PathBuf, String> {
        let object = folder.join(format!("{}.o", file.name));
        let mut command = self.command();
        command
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

    fn link(&self, objects: &[PathBuf], folder: &Path, out: &Path) -> Result<(), String> {
        let mut command = self.command();
        command.args(objects).arg(folder.join("cns_runtime.o"));
        // HTTP and databases take up much more than everything else. Without them, a program does
        // not have to contain that.
        if cfg!(target_os = "linux") {
            command.arg("-Wl,--gc-sections");
        }
        command.arg("-o").arg(out).arg("-lm");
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
        let mut version = compiler.command();
        version.arg("--version");
        let version = compiler.run(version).ok()?.stdout;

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

    fn path(&self, file: &CFile) -> PathBuf {
        let mut all = self.common.clone();
        // The names of source files are relative to this.
        let here = env::current_dir().ok().filter(|_| file.is_own);
        let here = here.unwrap_or_default();
        add(&mut all, here.as_os_str().as_encoded_bytes());
        add(&mut all, file.code.as_bytes());
        let bytes = all.finish();
        let name: String = bytes
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.folder.join(name + ".o")
    }

    fn find(&self, file: &CFile) -> Option<PathBuf> {
        let path = self.path(file);
        // This also notes that somebody uses it. If that is not allowed, it still can be used.
        let opened = fs::File::options().append(true).open(&path);
        if let Ok(opened) = opened {
            let _ = opened.set_modified(SystemTime::now());
        }
        path.is_file().then_some(path)
    }

    /// If this does not work, it is compiled again the next time.
    fn keep(&self, file: &CFile, object: &Path) {
        let path = self.path(file);
        // Nobody may ever find half of it. Others can do the same at the same time.
        let part = path.with_extension(format!("{}.part", std::process::id()));
        let kept = fs::copy(object, &part).and_then(|_| fs::rename(&part, &path));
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
                && (end == "o" || end.ends_with(".part"));
            if is_ours && age(&path)? > KEPT {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}

/// Adds something such that it is clear where it ends.
fn add(to: &mut digest::Context, part: &[u8]) {
    to.update(&(part.len() as u64).to_le_bytes());
    to.update(part);
}
