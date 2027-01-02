//! What is different about paths on Windows.

use std::io;
use std::path::{Path, PathBuf};

/// How messages show a path.
pub trait Shown {
    /// With `/` between folders on each system, as in an `import` and in `common.toml`. Windows also takes that from others.
    fn shown(&self) -> String;
}

impl Shown for Path {
    fn shown(&self) -> String {
        let shown = self.display().to_string();
        match cfg!(windows) {
            true => shown.replace('\\', "/"),
            false => shown,
        }
    }
}

/// The whole path of something that is there, without links and `..`.
pub fn whole(path: &Path) -> io::Result<PathBuf> {
    let whole = path.canonicalize()?;
    Ok(match cfg!(windows) {
        true => usual(whole),
        false => whole,
    })
}

/// Windows says `\\?\C:\games` for `C:\games`, and `\\?\UNC\server\games` for `\\server\games`. Other programs do not know these, and
/// neither does whoever reads them. Only very long paths need them.
fn usual(path: PathBuf) -> PathBuf {
    const LONGEST: usize = 259;
    let Some(rest) = path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) else {
        return path;
    };
    let usual = match rest.strip_prefix(r"UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        None => return path,
    };
    match usual.encode_utf16().count() <= LONGEST {
        true => usual.into(),
        false => path,
    }
}

/// Whether the folder really has a file with this name. On Windows and macOS, `Orders.cns` also opens `orders.cns`. But then the program
/// would not work on Linux, and the same file could be there twice, with two names. `file` has `/` between folders.
pub fn has_exactly(folder: &Path, file: &str) -> bool {
    if !folder.join(file).is_file() {
        return false;
    }
    if !cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    let mut folder = folder.to_path_buf();
    file.split('/').all(|name| {
        let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let is_there = entries
            .map(|entry| entry.file_name())
            .any(|own| own == name);
        folder.push(name);
        is_there
    })
}

#[cfg(test)]
mod tests {
    use cns_system::databases::TemporaryFolder;

    use super::*;

    #[test]
    fn windows_has_two_forms_of_paths() {
        let long = format!(r"\\?\C:\{}", "a".repeat(257));
        for (path, wanted) in [
            (r"\\?\C:\a b\c.cns", r"C:\a b\c.cns"),
            (r"\\?\UNC\server\games\a", r"\\server\games\a"),
            (r"\\?\Volume{1}\a", r"\\?\Volume{1}\a"),
            ("/home/me", "/home/me"),
            (long.as_str(), long.as_str()),
            (&long[..long.len() - 1], &long[4..long.len() - 1]),
        ] {
            assert_eq!(usual(path.into()), Path::new(wanted));
        }
    }

    #[test]
    fn capital_letters_are_others() {
        let temporary = TemporaryFolder::new(false);
        let folder = temporary.new_path().unwrap();
        std::fs::create_dir_all(folder.join("parts")).unwrap();
        std::fs::write(folder.join("parts/orders.cns"), "").unwrap();
        for (file, is_there) in [
            ("parts/orders.cns", true),
            ("parts/Orders.cns", false),
            ("Parts/orders.cns", false),
            ("parts", false),
        ] {
            assert_eq!(has_exactly(&folder, file), is_there, "{file}");
        }
        assert_eq!(
            whole(&folder.join("parts/..")).unwrap(),
            whole(&folder).unwrap()
        );
    }
}
