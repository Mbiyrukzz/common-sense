//! Makes the library for other systems, with Zig as the C compiler. This is behind `release/system.sh`.

mod archive;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::{env, io};

use cns_library::{ANDROID, OWN_LIBRARY, SYSTEMS, System, ZIG, run};

fn main() -> ExitCode {
    let names: Vec<String> = env::args().skip(1).collect();
    let done = match &names[..] {
        [all @ .., name] if all == ["--settings"] => settings(name),
        names => make_all(names),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn named(name: &str) -> Result<&'static System, String> {
    let known = SYSTEMS.map(|system| system.name).join(", ");
    let system = System::named(name);
    system.ok_or(format!("unknown system `{name}`; there are {known}"))
}

/// The folder of the workspace, and the one where Cargo puts everything.
fn folders() -> Result<(PathBuf, PathBuf), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let target = env::var_os("CARGO_TARGET_DIR").map(|folder| root.join(folder));
    let target = target.unwrap_or(root.join("target"));
    Ok((root, target))
}

/// Prints for a shell what Cargo has to know to make whole programs for this system, such as `cns` itself. This is behind
/// `release/windows.sh`.
fn settings(name: &str) -> Result<(), String> {
    let system = named(name)?;
    let folder = folders()?.1.join("systems");
    let library = folder.join(system.file());
    if !library.is_file() {
        let script = format!("release/system.sh {name}");
        return Err(format!(
            "{} is not there; {script} makes it",
            library.display()
        ));
    }
    let folder = folder.join("build");
    let (cc, ar) = Tools::find()?
        .scripts(&folder, system, None)
        .map_err(|error| error.to_string())?;
    let linker = match system.is_windows() {
        true => {
            write_script(&folder, "zig-link", &linker(&cc)).map_err(|error| error.to_string())?
        }
        false => cc.clone(),
    };
    let name = system.rust.replace('-', "_");
    for (variable, path) in [
        (format!("CC_{name}"), &cc),
        (format!("AR_{name}"), &ar),
        (
            format!("CARGO_TARGET_{}_LINKER", name.to_uppercase()),
            &linker,
        ),
        (OWN_LIBRARY.to_string(), &library),
    ] {
        println!("export {variable}={}", quoted(path));
    }
    if system.is_windows() {
        let (variable, value) = ASSEMBLED;
        println!("export {variable}={value}");
    }
    Ok(())
}

/// A path as one word for a shell.
fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    format!("'{}'", path.replace('\'', r"'\''"))
}

/// The package for TLS has a part in a language that Zig does not know, and brings the same already compiled for Windows.
const ASSEMBLED: (&str, &str) = ("AWS_LC_SYS_PREBUILT_NASM", "1");

fn make_all(names: &[String]) -> Result<(), String> {
    let systems = names.iter().map(|name| named(name));
    let mut systems = systems.collect::<Result<Vec<_>, _>>()?;
    if systems.is_empty() {
        systems.extend(&SYSTEMS);
    }
    let (root, target) = folders()?;
    let tools = Tools::find()?;
    for system in systems {
        let path = tools
            .make(&root, &target.join("systems"), system)
            .map_err(|why| format!("{}: {why}", system.name))?;
        println!("wrote {}", path.display());
    }
    link(&target).map_err(|error| format!("cannot make a link to these files: {error}"))
}

/// `cns` looks for the folder `systems` next to itself, and Cargo puts it in one of these.
fn link(target: &Path) -> io::Result<()> {
    for folder in ["debug", "release"] {
        let folder = target.join(folder);
        let link = folder.join("systems");
        if folder.is_dir() && link.symlink_metadata().is_err() {
            std::os::unix::fs::symlink("../systems", link)?;
        }
    }
    Ok(())
}

/// Parts of a file for Windows that must not stay. The first one has wishes for the linker: it would show some functions of the
/// package for TLS to other programs, and so keep them in every program. The second one numbers the names, which are others
/// afterwards. The rest is the same program in the form of LLVM, which Rust has for itself.
const NOT_FOR_WINDOWS: [&str; 4] = [".drectve", ".llvm_addrsig", ".llvmbc", ".llvmcmd"];

/// What all of it is made with.
struct Tools {
    zig: PathBuf,
    zig_version: String,
    /// The folder where Rust is.
    rust: PathBuf,
    /// What leaves out the names of lines and variables. This one comes with Rust and knows the processors of all systems, which
    /// the one of this computer may not.
    strip: PathBuf,
}

impl Tools {
    fn find() -> Result<Self, String> {
        let named = env::var_os("ZIG").unwrap_or("zig".into());
        let mut ask = Command::new(&named);
        let zig_version = said(ask.arg("version")).map_err(|error| {
            format!(
                "this needs Zig, and `{}` does not start: {error}. It was tried with version {ZIG} from \
                 https://ziglang.org/download; the variable ZIG can name it",
                named.display()
            )
        })?;
        // A script calls it later, from other folders.
        let zig = match Path::new(&named).components().count() {
            1 => PathBuf::from(named),
            _ => Path::new(&named)
                .canonicalize()
                .map_err(|error| error.to_string())?,
        };
        let version = said(Command::new("rustc").arg("-vV"))?;
        let host = version.lines().find_map(|line| line.strip_prefix("host: "));
        let host = host.ok_or("rustc does not say which system this is")?;
        let rust = said(Command::new("rustc").args(["--print", "sysroot"]))?;
        let rust = PathBuf::from(rust);
        let strip = rust.join("lib/rustlib").join(host).join("bin/rust-objcopy");
        Ok(Tools {
            zig,
            zig_version,
            rust,
            strip,
        })
    }

    /// Makes the library for this system, and gives its path in the folder.
    fn make(&self, root: &Path, folder: &Path, system: &System) -> Result<PathBuf, String> {
        let there = self.rust.join("lib/rustlib").join(system.rust);
        if !there.is_dir() {
            return Err(format!(
                "Rust cannot compile for it yet; run `rustup target add {}`",
                system.rust
            ));
        }
        let build = folder.join("build");
        let cannot = |error: io::Error| format!("cannot write to {}: {error}", folder.display());
        fs::create_dir_all(&build).map_err(cannot)?;
        let source = || cns_library::made_from(root).map_err(|error| error.to_string());
        let made_from = source()?;

        let cargo = env::var_os("CARGO").unwrap_or("cargo".into());
        let (mut command, library) = cns_library::compile(root, &cargo, &build, Some(system.rust));
        let android = system.is_android().then(|| folder.join(ANDROID));
        if let Some(android) = &android
            && !android.is_dir()
        {
            return Err(format!(
                "{} is not there; release/android.py loads it",
                android.display()
            ));
        }
        let (cc, ar) = self
            .scripts(&build, system, android.as_deref())
            .map_err(cannot)?;
        let name = system.rust.replace('-', "_");
        command.arg("--locked");
        command.env(format!("CC_{name}"), cc);
        command.env(format!("AR_{name}"), ar);
        if system.is_windows() {
            let (variable, value) = ASSEMBLED;
            command.env(variable, value);
        }
        // These would be for all systems.
        for other in ["CC", "AR", "CFLAGS", "RUSTFLAGS"] {
            command.env_remove(other);
        }
        run(command)?;
        if source()? != made_from {
            return Err("somebody has changed the source meanwhile; start this again".to_string());
        }

        // It stays a library, and is not put into one object file like the one in `cns`. The linker that comes with Rust would
        // lose the table for ending the calls of a task, or keep it in a form that other linkers do not understand.
        let small = build.join(system.name).with_added_extension("a");
        match system.is_windows() {
            true => self.strip_for_windows(&library, &small)?,
            false => self.strip(&library, &[], &small)?,
        }

        let mut content = fs::read(&small).map_err(cannot)?;
        content.extend(system.end(&made_from).bytes());
        let path = folder.join(system.file());
        // Nobody may find half of it.
        let part = path.with_added_extension("part");
        pack(&content, &part)?;
        fs::rename(&part, &path).map_err(cannot)?;
        fs::remove_file(small).map_err(cannot)?;
        Ok(path)
    }

    /// Leaves out the names of lines and variables, and these parts of all files.
    fn strip(&self, library: &Path, parts: &[&str], small: &Path) -> Result<(), String> {
        let mut strip = Command::new(&self.strip);
        strip.env("LD_LIBRARY_PATH", self.rust.join("lib"));
        strip.arg("--strip-debug");
        strip.args(parts.iter().map(|part| format!("--remove-section={part}")));
        strip.arg(library).arg(small);
        run(strip)
    }

    /// A library for Windows also has thousands of short files in it that only name something in a DLL. The program for `strip`
    /// does not know these, so they are put aside meanwhile.
    fn strip_for_windows(&self, library: &Path, small: &Path) -> Result<(), String> {
        let cannot = |error: io::Error| format!("{}: {error}", library.display());
        let all = fs::read(library).map_err(cannot)?;
        let parts = archive::take_apart(&all).ok_or("the library is damaged")?;
        let [compiled, names, stripped] =
            ["compiled", "names", "stripped"].map(|part| library.with_extension(part));
        fs::write(&compiled, parts.compiled).map_err(cannot)?;
        fs::write(&names, parts.names).map_err(cannot)?;
        self.strip(&compiled, &NOT_FOR_WINDOWS, &stripped)?;
        // Otherwise, it would add all of it to what is there.
        if small.exists() {
            fs::remove_file(small).map_err(cannot)?;
        }
        let mut put_together = Command::new(&self.zig);
        // `L` puts what is in these libraries into the new one, and not the libraries themselves.
        put_together.args(["ar", "qcLs"]);
        put_together.arg(small).args([&stripped, &names]);
        run(put_together)?;
        for part in [compiled, names, stripped] {
            fs::remove_file(part).map_err(cannot)?;
        }
        Ok(())
    }

    /// The C compiler and `ar`, as the packages with C in them call these. They always name the system as Rust does, which
    /// Zig does not understand. If one is compiled without optimization, Zig would add checks that need a library.
    fn scripts(
        &self,
        folder: &Path,
        system: &System,
        android: Option<&Path>,
    ) -> io::Result<(PathBuf, PathBuf)> {
        let zig = quoted(&self.zig);
        let mut before = String::new();
        if let Some(android) = android {
            let libc = folder.join("android.txt");
            fs::write(&libc, cns_library::android_for_zig(android))?;
            before = format!("ZIG_LIBC={}\nexport ZIG_LIBC\n", quoted(&libc));
        }
        let cc = format!(
            "#!/bin/sh\n# With Zig {}.\nfor arg; do\n    shift\n    \
             case $arg in --target=*) ;; *) set -- \"$@\" \"$arg\" ;; esac\ndone\n\
             {before}exec {zig} cc -target {} {} -fno-sanitize=undefined \"$@\"\n",
            self.zig_version,
            system.zig,
            system.processor()
        );
        let ar = format!("#!/bin/sh\nexec {zig} ar \"$@\"\n");
        Ok((
            write_script(folder, "zig-cc", &cc)?,
            write_script(folder, "zig-ar", &ar)?,
        ))
    }
}

/// Cargo only compiles again if the path has changed, and not if the script has. So its name says what is in it.
fn write_script(folder: &Path, name: &str, script: &str) -> io::Result<PathBuf> {
    let short = cns_library::short(script.as_bytes());
    let path = folder.join(format!("{name}-{short}"));
    fs::write(&path, script)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// What Rust calls to put a whole program for Windows together. Zig has the functions of the library `synchronization` under the name that
/// Windows itself has for them, and brings its own C library in the place of `msvcrt`. With `-nolibc`, Zig would also leave out small
/// functions that C needs, and it has to hear that errors of Rust need its `libunwind`.
fn linker(cc: &Path) -> String {
    format!(
        "#!/bin/sh\nfor arg; do\n    shift\n    \
         case $arg in\n    -lsynchronization) set -- \"$@\" -lapi-ms-win-core-synch-l1-2-0 ;;\n    \
         -lmsvcrt | -nolibc) ;;\n    *) set -- \"$@\" \"$arg\" ;;\n    esac\ndone\n\
         exec {} \"$@\" -lunwind\n",
        quoted(cc)
    )
}

/// What a command prints.
fn said(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|error| error.to_string())?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_string()),
        false => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

/// The same content always gives the same file.
fn pack(content: &[u8], path: &Path) -> Result<(), String> {
    let cannot = |error: io::Error| format!("cannot write {}: {error}", path.display());
    let mut gzip = Command::new("gzip")
        .args(["-9", "-n", "-c"])
        .stdin(Stdio::piped())
        .stdout(File::create(path).map_err(cannot)?)
        .spawn()
        .map_err(|error| format!("cannot start gzip: {error}"))?;
    let mut input = gzip.stdin.take().ok_or("gzip has no input")?;
    input.write_all(content).map_err(cannot)?;
    drop(input);
    match gzip.wait().map_err(cannot)?.success() {
        true => Ok(()),
        false => Err("gzip failed".to_string()),
    }
}
