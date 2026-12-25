//! The files that programs use: those of this computer, or a copy of them that is
//! gone after the run.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf, is_separator};
use std::rc::Rc;

use cns_vm::{Disk, FileError};

use crate::real_databases::{OpenFiles, belongs_to, is_database};

/// The files of this computer.
pub struct RealDisk {
    pub databases: Rc<OpenFiles>,
}

impl RealDisk {
    fn check(&self, path: &str) -> Result<(), FileError> {
        match self.databases.has(path) {
            true => Err(is_database()),
            false => Ok(()),
        }
    }
}

/// Gives the full path for a database at `path`, with a file there, which can be empty. The
/// program must not have it open yet.
pub fn database_file(path: &str) -> Result<PathBuf, FileError> {
    writable(look(path)?, path)?;
    // Opening it like this changes nothing, but says if that is allowed.
    let file = OpenOptions::new().append(true).create(true).open(path);
    file.map_err(problem)?;
    Path::new(path).canonicalize().map_err(problem)
}

/// What is at a path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    File,
    Folder,
    Nothing,
}

impl Disk for RealDisk {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        self.check(path)?;
        existing(look(path)?)?;
        read(Path::new(path), max)
    }

    fn write(&self, path: &str, text: &str) -> Result<u64, FileError> {
        self.check(path)?;
        writable(look(path)?, path)?;
        fs::write(path, text).map_err(problem)?;
        Ok(text.len() as u64)
    }

    fn append(&self, path: &str, text: &str) -> Result<u64, FileError> {
        self.check(path)?;
        writable(look(path)?, path)?;
        let file = OpenOptions::new().append(true).create(true).open(path);
        let mut file = file.map_err(problem)?;
        file.write_all(text.as_bytes()).map_err(problem)?;
        Ok(file.metadata().map_err(problem)?.len())
    }

    fn list(&self, folder: &str) -> Result<Vec<String>, FileError> {
        is_folder(look(folder)?)?;
        Ok(names(Path::new(folder))?.into_iter().collect())
    }

    fn remove(&self, path: &str) -> Result<bool, FileError> {
        self.check(path)?;
        match look(path)? {
            Found::File => fs::remove_file(path).map_err(problem).map(|()| true),
            Found::Folder => Err(failed("this is a folder")),
            Found::Nothing => Ok(false),
        }
    }
}

fn failed(why: &str) -> FileError {
    FileError::Failed(why.to_string())
}

fn problem(error: io::Error) -> FileError {
    match error.kind() {
        // The second one is for `notes.txt/more`.
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FileError::NotFound,
        io::ErrorKind::PermissionDenied => FileError::NotAllowed,
        _ => FileError::Failed(error.to_string()),
    }
}

/// Opening a pipe can take forever, so this has to be known before.
fn look(path: impl AsRef<Path>) -> Result<Found, FileError> {
    match fs::metadata(path) {
        Ok(about) => kind(about.file_type()),
        Err(error) => match problem(error) {
            FileError::NotFound => Ok(Found::Nothing),
            other => Err(other),
        },
    }
}

fn kind(of: fs::FileType) -> Result<Found, FileError> {
    if of.is_file() {
        Ok(Found::File)
    } else if of.is_dir() {
        Ok(Found::Folder)
    } else {
        Err(failed("this is not a normal file"))
    }
}

/// Fails unless there is a file to read.
fn existing(found: Found) -> Result<(), FileError> {
    match found {
        Found::File => Ok(()),
        Found::Folder => Err(failed("this is a folder")),
        Found::Nothing => Err(FileError::NotFound),
    }
}

/// Fails if there can be no file at `path`.
fn writable(found: Found, path: &str) -> Result<(), FileError> {
    match found {
        Found::Nothing if ends_with_name(Path::new(path)) => Ok(()),
        _ => existing(found),
    }
}

fn is_folder(found: Found) -> Result<(), FileError> {
    match found {
        Found::File => Err(failed("this is not a folder")),
        Found::Folder => Ok(()),
        Found::Nothing => Err(FileError::NotFound),
    }
}

/// False for paths such as `notes/` or `..`, which can only be folders.
fn ends_with_name(path: &Path) -> bool {
    // What is not text does not matter for this.
    let path = path.to_string_lossy();
    let name = path.rsplit(is_separator).next().unwrap_or_default();
    !["", ".", ".."].contains(&name)
}

/// The first `max + 1` bytes of a file.
fn read(path: &Path, max: usize) -> Result<Vec<u8>, FileError> {
    let file = fs::File::open(path).map_err(problem)?;
    let size = file.metadata().map_err(problem)?.len();
    let size = usize::try_from(size).unwrap_or(usize::MAX);
    let mut bytes = Vec::with_capacity(size.min(max).saturating_add(1));
    // The size can be wrong, as for the files in `/proc`.
    let mut start = file.take((max as u64).saturating_add(1));
    start.read_to_end(&mut bytes).map_err(problem)?;
    Ok(bytes)
}

fn names(folder: &Path) -> Result<BTreeSet<String>, FileError> {
    let entries = fs::read_dir(folder).map_err(problem)?;
    let names = entries.map(|entry| {
        let name = entry.map_err(problem)?.file_name();
        name.into_string().map_err(|_| FileError::NotText)
    });
    names.collect()
}

/// How many bytes a `SimulatedDisk` can hold.
const ROOM: usize = 1 << 30;

/// How many links can lead from one to the next. Linux has the same limit.
const LINKS: usize = 40;

/// Starts with the files of this computer, and keeps every change to itself. So
/// each run finds the same files, whatever the one before it did.
///
/// It does not know whether the system would allow a new file in a folder, or
/// removing one.
#[derive(Default)]
pub struct SimulatedDisk {
    /// By the full path, without links.
    changes: RefCell<BTreeMap<PathBuf, Change>>,
    held: Cell<usize>,
}

struct Change {
    /// As the program calls it.
    path: String,
    now: Now,
}

enum Now {
    Gone,
    /// It has only this in it.
    Only(Vec<u8>),
    /// It has more in it than on the disk: this, at the end. Files that programs
    /// append to are often large.
    With(Vec<u8>),
    /// The program has opened it as a database.
    Database(Rc<Copied>),
}

/// A copy that stands for a database.
pub struct Copied {
    pub at: PathBuf,
    /// Whether the program has changed it.
    pub is_changed: Cell<bool>,
}

/// What there is to copy for a database.
pub enum Original<'a> {
    Missing,
    File(&'a Path),
    /// The program has written it itself.
    Bytes(Vec<u8>),
}

impl Now {
    fn held(&self) -> usize {
        match self {
            Now::Gone | Now::Database(_) => 0,
            Now::Only(bytes) | Now::With(bytes) => bytes.len(),
        }
    }
}

/// Where a path leads.
struct Spot {
    found: Found,
    /// The full path, also of a file that could be made. Missing if there is no such
    /// folder, or if it is one.
    at: Option<PathBuf>,
    /// The same for the first link on the way there.
    link: Option<PathBuf>,
}

impl SimulatedDisk {
    fn find(&self, path: &str) -> Result<Spot, FileError> {
        let mut next = PathBuf::from(path);
        let mut link = None;
        for _ in 0..=LINKS {
            let only = |found| Spot {
                found,
                at: None,
                link: None,
            };
            if !ends_with_name(&next) {
                // Programs cannot make or remove folders.
                return look(&next).map(only);
            }
            let folder = match next.parent() {
                Some(folder) if !folder.as_os_str().is_empty() => folder,
                _ => Path::new("."),
            };
            let folder = match folder.canonicalize().map_err(problem) {
                Ok(folder) if folder.is_dir() => folder,
                Ok(_) | Err(FileError::NotFound) => return Ok(only(Found::Nothing)),
                Err(error) => return Err(error),
            };
            let at = folder.join(next.file_name().unwrap_or_default());
            let spot = |found| {
                let (at, link) = (Some(at.clone()), link.clone());
                Spot { found, at, link }
            };
            if let Some(change) = self.changes.borrow().get(&at) {
                return Ok(spot(match change.now {
                    Now::Gone => Found::Nothing,
                    _ => Found::File,
                }));
            }
            match fs::symlink_metadata(&at).map_err(problem) {
                Ok(about) if about.is_symlink() => {
                    next = folder.join(fs::read_link(&at).map_err(problem)?);
                    link.get_or_insert(at);
                }
                Ok(about) => return kind(about.file_type()).map(spot),
                Err(FileError::NotFound) => return Ok(spot(Found::Nothing)),
                Err(error) => return Err(error),
            }
        }
        look(path)?;
        Err(failed("too many links"))
    }

    /// Fails if the program has this file open as a database, as in a real run.
    fn check(&self, at: &Path) -> Result<(), FileError> {
        let changes = self.changes.borrow();
        let is_open = |change: &Change| match &change.now {
            // Those who have it open have it too.
            Now::Database(copied) => Rc::strong_count(copied) > 1,
            _ => false,
        };
        let mut open = changes.iter().filter(|(_, change)| is_open(change));
        match open.any(|(database, _)| belongs_to(at, database)) {
            true => Err(is_database()),
            false => Ok(()),
        }
    }

    /// Finds a file that the program is about to change.
    fn own_target(&self, path: &str) -> Result<PathBuf, FileError> {
        let at = self.target(path)?;
        self.check(&at)?;
        Ok(at)
    }

    /// Finds a file that is about to change.
    fn target(&self, path: &str) -> Result<PathBuf, FileError> {
        let Spot { found, at, .. } = self.find(path)?;
        writable(found, path)?;
        let at = at.ok_or(FileError::NotFound)?;
        if found == Found::File && !self.changes.borrow().contains_key(&at) {
            // Opening it like this changes nothing, but says if that is allowed.
            let file = OpenOptions::new().append(true).open(&at);
            file.map_err(problem)?;
        }
        Ok(at)
    }

    /// Fails if this is more than there is room for.
    fn hold(&self, bytes: usize) -> Result<(), FileError> {
        if bytes > ROOM {
            return Err(failed("no space left on the simulated disk"));
        }
        self.held.set(bytes);
        Ok(())
    }

    fn change(&self, at: PathBuf, path: &str, now: Now) -> Result<(), FileError> {
        let mut changes = self.changes.borrow_mut();
        let before = changes.get(&at).map_or(0, |change| change.now.held());
        self.hold(self.held.get() - before + now.held())?;
        let path = path.to_string();
        changes.insert(at, Change { path, now });
        Ok(())
    }

    /// The files that would be different now, as the program called them.
    pub fn changes(&self) -> Vec<String> {
        let changes = self.changes.borrow();
        let changes = changes.iter().filter_map(|(at, change)| match &change.now {
            // It was made and removed in the same run.
            Now::Gone if fs::symlink_metadata(at).is_err() => None,
            Now::Gone => Some(format!("{} (removed)", change.path)),
            Now::Database(copied) if !copied.is_changed.get() => None,
            _ => Some(change.path.clone()),
        });
        changes.collect()
    }

    /// Gives what stands for the database in this file. `copy` makes it when the program opens
    /// it for the first time.
    pub fn database(
        &self,
        path: &str,
        copy: impl FnOnce(Original) -> io::Result<PathBuf>,
    ) -> Result<Rc<Copied>, FileError> {
        let at = self.target(path)?;
        let mut is_changed = true;
        let bytes = match self.changes.borrow().get(&at).map(|change| &change.now) {
            Some(Now::Database(copied)) => return Ok(Rc::clone(copied)),
            // It would destroy what belongs to another one.
            _ if self.check(&at).is_err() => return Err(is_database()),
            Some(Now::Gone) => None,
            Some(Now::Only(bytes)) => Some(bytes.clone()),
            Some(Now::With(more)) => {
                let mut bytes = fs::read(&at).map_err(problem)?;
                bytes.extend(more);
                Some(bytes)
            }
            None => {
                is_changed = !at.exists();
                None
            }
        };
        let original = match bytes {
            Some(bytes) => Original::Bytes(bytes),
            None if is_changed => Original::Missing,
            None => Original::File(&at),
        };
        let copied = Rc::new(Copied {
            at: copy(original).map_err(|error| failed(&error.to_string()))?,
            is_changed: Cell::new(is_changed),
        });
        self.change(at, path, Now::Database(Rc::clone(&copied)))?;
        Ok(copied)
    }
}

impl Disk for SimulatedDisk {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        let Spot { found, at, .. } = self.find(path)?;
        if let Some(at) = &at {
            self.check(at)?;
        }
        existing(found)?;
        let at = at.ok_or(FileError::NotFound)?;
        let changes = self.changes.borrow();
        let (mut bytes, more) = match changes.get(&at).map(|change| &change.now) {
            Some(Now::Only(bytes)) => (Vec::new(), bytes.as_slice()),
            Some(Now::With(bytes)) => (read(&at, max)?, bytes.as_slice()),
            Some(Now::Database(copied)) => (read(&copied.at, max)?, &[][..]),
            _ => (read(&at, max)?, &[][..]),
        };
        let left = max.saturating_add(1) - bytes.len();
        bytes.extend_from_slice(&more[..more.len().min(left)]);
        Ok(bytes)
    }

    fn write(&self, path: &str, text: &str) -> Result<u64, FileError> {
        let at = self.own_target(path)?;
        self.change(at, path, Now::Only(text.as_bytes().to_vec()))?;
        Ok(text.len() as u64)
    }

    fn append(&self, path: &str, text: &str) -> Result<u64, FileError> {
        let at = self.own_target(path)?;
        let database = match self.changes.borrow().get(&at).map(|change| &change.now) {
            Some(Now::Database(copied)) => Some(Rc::clone(copied)),
            _ => None,
        };
        if let Some(copied) = database {
            let mut bytes = fs::read(&copied.at).map_err(problem)?;
            bytes.extend_from_slice(text.as_bytes());
            let size = bytes.len() as u64;
            self.change(at, path, Now::Only(bytes))?;
            return Ok(size);
        }
        self.hold(self.held.get() + text.len())?;
        let size = fs::metadata(&at).ok().map(|about| about.len());
        let mut changes = self.changes.borrow_mut();
        let change = changes.entry(at).or_insert_with(|| Change {
            path: path.to_string(),
            now: match size {
                Some(_) => Now::With(Vec::new()),
                None => Now::Only(Vec::new()),
            },
        });
        // Copying everything for each line would make a long log slow.
        let (before, bytes) = match &mut change.now {
            Now::With(bytes) => (size.unwrap_or(0), bytes),
            Now::Only(bytes) => (0, bytes),
            now @ Now::Gone => {
                *now = Now::Only(text.as_bytes().to_vec());
                return Ok(text.len() as u64);
            }
            Now::Database(_) => unreachable!("they were handled before"),
        };
        bytes.extend_from_slice(text.as_bytes());
        Ok(before + bytes.len() as u64)
    }

    fn list(&self, folder: &str) -> Result<Vec<String>, FileError> {
        is_folder(self.find(folder)?.found)?;
        let folder = Path::new(folder).canonicalize().map_err(problem)?;
        let mut names = names(&folder)?;
        for (at, change) in self.changes.borrow().iter() {
            let Some(name) = at.file_name().filter(|_| at.parent() == Some(&folder)) else {
                continue;
            };
            let name = name.to_str().ok_or(FileError::NotText)?;
            match change.now {
                Now::Gone => names.remove(name),
                _ => names.insert(name.to_string()),
            };
        }
        Ok(names.into_iter().collect())
    }

    fn remove(&self, path: &str) -> Result<bool, FileError> {
        let Spot { found, at, link } = self.find(path)?;
        if let Some(at) = &at {
            self.check(at)?;
        }
        match (found, link.or(at)) {
            (Found::File, Some(at)) => self.change(at, path, Now::Gone).map(|()| true),
            (Found::Folder, _) => Err(failed("this is a folder")),
            _ => Ok(false),
        }
    }
}

// The tests make links, which works differently on other systems.
#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A folder with a bit of everything in it.
    fn folder(name: &str) -> PathBuf {
        let name = format!("cns-disk-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        fs::write(dir.join("sub/c.txt"), "three\n").unwrap();
        fs::write(dir.join("bytes"), [0xff, 0xfe]).unwrap();
        fs::write(dir.join("locked"), "no").unwrap();
        let mut locked = fs::metadata(dir.join("locked")).unwrap().permissions();
        locked.set_readonly(true);
        fs::set_permissions(dir.join("locked"), locked).unwrap();
        for (link, to) in [
            ("link", "a.txt"),
            ("link2", "sub/../link"),
            ("dangling", "sub/new.txt"),
            ("nowhere", "none/new.txt"),
            ("loop", "loop"),
            ("up", "sub"),
            ("back", "sub/.."),
        ] {
            symlink(to, dir.join(link)).unwrap();
        }
        dir
    }

    /// Everything in a folder: what the files contain, and where links lead.
    fn everything(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut found = BTreeMap::new();
        for folder in ["", "sub/"] {
            for name in names(&dir.join(folder)).unwrap() {
                let path = dir.join(folder).join(&name);
                let content = match fs::read_link(&path) {
                    Ok(to) => format!("-> {}", to.display()).into_bytes(),
                    Err(_) => fs::read(&path).unwrap_or_default(),
                };
                found.insert(format!("{folder}{name}"), content);
            }
        }
        found
    }

    const PATHS: [&str; 24] = [
        "a.txt",
        "./a.txt",
        "sub/../a.txt",
        "b.txt",
        "sub/b.txt",
        "sub/new.txt",
        "sub/c.txt",
        "up/c.txt",
        "up/new.txt",
        "back/b.txt",
        "link",
        "link2",
        "dangling",
        "nowhere",
        "loop",
        "bytes",
        "locked",
        "sub",
        "up",
        "sub/",
        "a.txt/",
        "a.txt/x",
        "none/x",
        "",
    ];

    /// Does the same to a real folder and to a simulated one.
    #[test]
    fn both_disks_do_the_same() {
        let mut random = 0x5eed_u64;
        let mut next = |n: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % n as u64) as usize
        };
        let (mut worked, mut failed) = (0, 0);
        for run in 0..300 {
            let (real, simulated) = (folder("real"), folder("simulated"));
            let before = everything(&simulated);
            let disk = SimulatedDisk::default();
            let databases = Rc::default();
            let real_disk = RealDisk { databases };
            let mut done = Vec::new();
            for step in 0..30 {
                let path = PATHS[next(PATHS.len())];
                let text = "ab".repeat(next(4));
                let max = [3, 1000][next(2)];
                let what = next(5);
                let act = |disk: &dyn Disk, dir: &Path| {
                    let path = format!("{}/{path}", dir.display());
                    match what {
                        0 => disk.read(&path, max).map(|bytes| format!("{bytes:?}")),
                        1 => disk.write(&path, &text).map(|size| size.to_string()),
                        2 => disk.append(&path, &text).map(|size| size.to_string()),
                        3 => disk.list(&path).map(|names| names.join(" ")),
                        _ => disk.remove(&path).map(|there| there.to_string()),
                    }
                };
                let expected = act(&real_disk, &real);
                done.push(format!("{what} {path} {text}: {expected:?}"));
                let found = act(&disk, &simulated);
                assert_eq!(found, expected, "run {run}, step {step}: {done:#?}");
                match found {
                    Ok(_) => worked += 1,
                    Err(_) => failed += 1,
                }
            }
            assert_eq!(everything(&simulated), before, "{done:#?}");
            // What is different now is what the simulated disk says.
            let after = everything(&real);
            let all = before.keys().chain(after.keys());
            let different: BTreeSet<&String> = all
                .filter(|name| before.get(*name) != after.get(*name))
                .collect();
            let changes = disk.changes.borrow();
            let changed = changes.keys().filter_map(|at| {
                let name = at.strip_prefix(simulated.canonicalize().unwrap()).unwrap();
                Some(name.to_str()?.to_string())
            });
            let changed: BTreeSet<String> = changed.collect();
            assert!(
                different.iter().all(|name| changed.contains(*name)),
                "{different:?} {changed:?}"
            );
            let held: usize = changes.values().map(|change| change.now.held()).sum();
            assert_eq!(disk.held.get(), held);
            drop(changes);
            let removed = |name: &&&String| !after.contains_key(**name);
            let shown = disk.changes();
            let shown = shown.iter().filter(|path| path.ends_with(" (removed)"));
            assert_eq!(
                shown.count(),
                different.iter().filter(removed).count(),
                "{done:#?}"
            );
            fs::remove_dir_all(real).unwrap();
            fs::remove_dir_all(simulated).unwrap();
        }
        // Guards against the test quietly checking nothing.
        assert!(worked > 2_000 && failed > 2_000, "{worked} {failed}");
    }

    #[test]
    fn a_simulated_disk_can_be_full() {
        let disk = SimulatedDisk::default();
        disk.held.set(ROOM - 3);
        let path = std::env::temp_dir().join("cns-disk-full");
        let path = path.to_str().unwrap();
        let full = Err(failed("no space left on the simulated disk"));
        assert_eq!(disk.write(path, "four"), full);
        assert_eq!(disk.write(path, "two"), Ok(3));
        assert_eq!(disk.append(path, "!"), full);
        assert_eq!(disk.write(path, "1"), Ok(1));
        assert_eq!(disk.append(path, "23"), Ok(3));
        assert_eq!(disk.remove(path), Ok(true));
        assert_eq!(disk.held.get(), ROOM - 3);
    }
}
