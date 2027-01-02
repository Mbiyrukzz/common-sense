//! Finds the library for programs that are for another system. `cns` only has the one for its own inside. The others are in an
//! archive of their own, see `release/systems.sh`.

use std::borrow::Cow;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::{env, fs};

use cns_library::{ANDROID, SYSTEMS, System};
use flate2::read::GzDecoder;

/// The functions that are in Rust, as an object file or a library.
pub const RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cns_runtime.o"));

/// What this `cns` and its library were made from.
const MADE_FROM: &str = env!("CNS_MADE_FROM");

/// What comes after `--for`.
pub fn named(name: &str) -> Result<&'static System, String> {
    let known = SYSTEMS.map(|system| system.name).join(", ");
    System::named(name).ok_or(format!(
        "programs cannot be made for `{name}`, only for one of these: {known}"
    ))
}

/// The library for this system, or for the one that `cns` runs on.
pub fn library(system: Option<&System>) -> Result<Cow<'static, [u8]>, String> {
    match system {
        Some(system) => read(system, &folder()?).map(Cow::Owned),
        None => Ok(Cow::Borrowed(RUNTIME)),
    }
}

/// The folder with `cns`, also if somebody starts that by a link.
fn folder() -> Result<PathBuf, String> {
    let cns = env::current_exe().and_then(|cns| cns.canonicalize());
    let cns = cns.map_err(|error| format!("cannot find out where `cns` is: {error}"))?;
    Ok(cns.parent().unwrap_or(Path::new("/")).to_path_buf())
}

/// Where to get what is missing. `script` is for those who have built `cns` themselves.
fn again(folder: &Path, script: &str) -> String {
    let archive = concat!("cns-", env!("CARGO_PKG_VERSION"), "-systems.tar.gz");
    format!(
        "It is in {archive}, which is where `cns` comes from. To unpack that: \
         `tar -xzf {archive} -C \"{}\" --strip-components 1`. If you have built `cns` yourself, run `{script}`",
        folder.display()
    )
}

/// The folder with what Zig does not have for Android.
pub fn android() -> Result<PathBuf, String> {
    let folder = folder()?;
    let android = folder.join("systems").join(ANDROID);
    // This is what every program needs of it.
    match android.join("lib/libc.so").is_file() {
        true => Ok(android),
        false => Err(format!(
            "programs for Android need headers and more by Google, which are not there: {}. {}",
            android.display(),
            again(&folder, "release/android.py")
        )),
    }
}

/// The folder with SDL for Android: a library, and a part in Java that starts it. Both have to be from the same version, so nobody can
/// name others.
pub fn sdl() -> Result<PathBuf, String> {
    let folder = folder()?;
    let sdl = folder.join("systems").join(ANDROID).join("sdl");
    match sdl.join(SDL).is_file() {
        true => Ok(sdl),
        false => Err(format!(
            "an app for Android needs SDL, which is not there: {}. {}",
            sdl.display(),
            again(&folder, "release/sdl.py")
        )),
    }
}

/// The library in there.
pub const SDL: &str = "libSDL3.so";

/// SDL for Windows, which goes next to the program.
pub fn sdl_for_windows() -> Result<PathBuf, String> {
    let folder = folder()?;
    let sdl = folder.join("systems/windows/sdl/SDL3.dll");
    match sdl.is_file() {
        true => Ok(sdl),
        false => Err(format!(
            "SDL for Windows is not there: {}. {}",
            sdl.display(),
            again(&folder, "release/sdl.py")
        )),
    }
}

fn read(system: &System, folder: &Path) -> Result<Vec<u8>, String> {
    let (name, path) = (system.name, folder.join("systems").join(system.file()));
    let again = again(folder, &format!("release/system.sh {name}"));
    let packed = fs::read(&path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "programs for {name} need a library that is not there: {}. {again}",
            path.display()
        ),
        _ => format!("cannot read {}: {error}", path.display()),
    })?;
    let mut library = Vec::new();
    let unpacked = GzDecoder::new(&packed[..]).read_to_end(&mut library);
    unpacked.map_err(|error| format!("{} is damaged: {error}. {again}", path.display()))?;
    // They call each other without checking anything, so a program would do something wrong.
    let end = system.end(MADE_FROM);
    if !library.ends_with(end.as_bytes()) {
        return Err(format!(
            "{} is from another version of `cns`, or for another system. {again}",
            path.display()
        ));
    }
    library.truncate(library.len() - end.len());
    Ok(library)
}
