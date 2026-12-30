//! Files, by their path. All of these give a Result: 0 and the value, or 1 and the parts of a
//! `FileError`. The place of what is missing is empty. Environment variables and arguments are here as well.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{OnceLock, PoisonError, RwLock};

use cns_system::files::RealDisk;
use cns_vm::bytes::MakeBytes;
use cns_vm::text::{MakeList, MakeText};
use cns_vm::{Disk, FileError, read_bytes, read_text};

use crate::objects::{Blob, List, ListKind, New, NewList, Str, Text, for_c};
use crate::or_stop;

thread_local! {
    /// What a simulated run uses instead of the files of this computer. It has one thread for its tasks.
    static DISK: RefCell<Option<Rc<dyn Disk>>> = const { RefCell::new(None) };
}

/// Fails if the program must not use a file now. Missing if that cannot be.
type Check = fn(&str) -> Result<(), FileError>;
static CHECK: OnceLock<Check> = OnceLock::new();

/// Several threads can read files at the same time. But whoever changes one is alone, so that nobody finds half of it.
static CHANGES: RwLock<()> = RwLock::new(());

/// Lets the program use this instead.
pub fn use_disk(disk: Rc<dyn Disk>) {
    DISK.set(Some(disk));
}

/// Lets this decide about each file.
pub fn check_files(check: Check) {
    let _ = CHECK.set(check);
}

fn with_disk<T>(work: impl FnOnce(&dyn Disk) -> T) -> T {
    match DISK.with_borrow(Clone::clone) {
        Some(disk) => work(&*disk),
        None => {
            let check = CHECK.get().copied();
            work(&RealDisk::new(check.unwrap_or(|_| Ok(()))))
        }
    }
}

/// For whatever only reads.
fn reading<T>(work: impl FnOnce(&dyn Disk) -> T) -> T {
    let _others = CHANGES.read().unwrap_or_else(PoisonError::into_inner);
    with_disk(work)
}

fn changing<T>(work: impl FnOnce(&dyn Disk) -> T) -> T {
    let _alone = CHANGES.write().unwrap_or_else(PoisonError::into_inner);
    with_disk(work)
}

/// Writes whether something went wrong, and what. Gives the value otherwise.
fn give_error<T>(
    found: Result<T, FileError>,
    is_error: &mut i64,
    kind: &mut i64,
    why: &mut *mut Text,
) -> Option<T> {
    let error = found.as_ref().err();
    let (variant, text) = error.map_or((0, ""), FileError::parts);
    *is_error = error.is_some().into();
    *kind = variant;
    *why = or_stop(New.copy(text));
    found.ok()
}

/// The same for a Bool.
fn give_whether(
    found: Result<bool, FileError>,
    is_error: &mut i64,
    whether: &mut bool,
    kind: &mut i64,
    why: &mut *mut Text,
) {
    *whether = give_error(found, is_error, kind, why).unwrap_or(false);
}

/// The same for the size of a file, which has the place of the kind of error.
fn give_size(
    found: Result<u64, FileError>,
    is_error: &mut i64,
    size: &mut i64,
    why: &mut *mut Text,
) {
    if let Some(found) = give_error(found, is_error, size, why) {
        *size = i64::try_from(found).unwrap_or(i64::MAX);
    }
}

for_c! {
    fn cns_read_file(
        path: Str, is_error: &mut i64, kind: &mut i64, text: &mut *mut Text, why: &mut *mut Text,
    ) {
        let found = or_stop(reading(|disk| read_text(disk, path.str(), &New)));
        let found = give_error(found, is_error, kind, why);
        *text = found.unwrap_or_else(|| or_stop(New.copy("")));
    }

    fn cns_write_file(
        path: Str, text: Str, is_error: &mut i64, size: &mut i64, why: &mut *mut Text,
    ) {
        give_size(changing(|disk| disk.write(path.str(), text.str().as_bytes())), is_error, size, why);
    }

    fn cns_append_file(
        path: Str, text: Str, is_error: &mut i64, size: &mut i64, why: &mut *mut Text,
    ) {
        give_size(changing(|disk| disk.append(path.str(), text.str().as_bytes())), is_error, size, why);
    }

    fn cns_read_bytes(
        path: Str, is_error: &mut i64, kind: &mut i64, bytes: &mut *mut Text, why: &mut *mut Text,
    ) {
        let found = or_stop(reading(|disk| read_bytes(disk, path.str(), &New)));
        let found = give_error(found, is_error, kind, why);
        *bytes = found.unwrap_or_else(|| or_stop(New.bytes(&[])));
    }

    fn cns_write_bytes(
        path: Str, bytes: Blob, is_error: &mut i64, size: &mut i64, why: &mut *mut Text,
    ) {
        give_size(changing(|disk| disk.write(path.str(), bytes.bytes())), is_error, size, why);
    }

    fn cns_append_bytes(
        path: Str, bytes: Blob, is_error: &mut i64, size: &mut i64, why: &mut *mut Text,
    ) {
        give_size(changing(|disk| disk.append(path.str(), bytes.bytes())), is_error, size, why);
    }

    fn cns_list_folder(
        lists: *const ListKind, path: Str,
        is_error: &mut i64, kind: &mut i64, names: &mut *mut List, why: &mut *mut Text,
    ) {
        let found = give_error(reading(|disk| disk.list(path.str())), is_error, kind, why);
        let found = found.unwrap_or_default();
        *names = or_stop(NewList(lists).list(found.iter()));
    }

    fn cns_remove_file(
        path: Str, is_error: &mut i64, there: &mut bool, kind: &mut i64, why: &mut *mut Text,
    ) {
        give_whether(changing(|disk| disk.remove(path.str())), is_error, there, kind, why);
    }

    fn cns_make_folder(
        path: Str, is_error: &mut i64, is_new: &mut bool, kind: &mut i64, why: &mut *mut Text,
    ) {
        give_whether(changing(|disk| disk.make_folder(path.str())), is_error, is_new, kind, why);
    }

    fn cns_get_variable(name: Str, is_none: &mut i64, value: &mut *mut Text) {
        let found = cns_system::variable(name.str());
        *is_none = found.is_none().into();
        *value = or_stop(New.copy(&found.unwrap_or_default()));
    }

    fn cns_arguments(lists: *const ListKind,) -> *mut List {
        or_stop(NewList(lists).list(cns_system::arguments().iter()))
    }

    fn cns_file_error_to_string(kind: i64, why: Str) -> *mut Text {
        let error = FileError::from_parts(kind, why.str());
        or_stop(New.copy(&error.to_string()))
    }
}
