//! Finds out for which system a library is. Its name does not say so: `libSDL3.so.0` has the same one everywhere.

/// What a file for Linux starts with, and also one for Android.
const START: &[u8] = b"\x7fELF";

/// What a static library starts with, which is an archive of such files.
const ARCHIVE: &[u8] = b"!<arch>\n";

/// Gives the name of a system, such as `linux-arm64`, or says what else it is for. Gives nothing for a file that is no
/// library for Linux.
pub fn system(file: &[u8]) -> Option<&'static str> {
    match file.strip_prefix(ARCHIVE) {
        Some(files) => system_of_archive(files),
        None => system_of_one(file),
    }
}

/// All in it are for the same system. But the first can be a list of the names in it.
fn system_of_archive(mut rest: &[u8]) -> Option<&'static str> {
    loop {
        // 60 bytes in front of each file say what it is, and how long.
        let (about, files) = rest.split_at_checked(60)?;
        let size = std::str::from_utf8(&about[48..58]).ok()?;
        let (file, after) = files.split_at_checked(size.trim().parse().ok()?)?;
        if let Some(system) = system_of_one(file) {
            return Some(system);
        }
        // Each starts at an even place.
        rest = after.get(file.len() % 2..)?;
    }
}

fn system_of_one(file: &[u8]) -> Option<&'static str> {
    if !file.starts_with(START) {
        return None;
    }
    let system = match (file.get(4)?, number(file, 18, 2)?) {
        (1, _) => return Some("a system of 32 bits"),
        (2, 62) => "linux-x86_64",
        (2, 183) => "linux-arm64",
        _ => return Some("another processor"),
    };
    let needs = needs(file).unwrap_or_default();
    let is_other = |name: &&[u8]| name.starts_with(b"libc.") && *name != b"libc.so.6";
    match needs.iter().any(is_other) {
        true => Some("a system without the C library glibc, such as Android or Alpine"),
        false => Some(system),
    }
}

/// The names of the libraries that this one needs itself.
fn needs(file: &[u8]) -> Option<Vec<&[u8]>> {
    let (start, size, count) = (
        number(file, 32, 8)?,
        number(file, 54, 2)?,
        number(file, 56, 2)?,
    );
    // For each part of the file: what it is, where it is there and later in memory, and its size.
    let part = |i: usize| {
        let start = start.checked_add(i * size)?;
        let field = |at: usize| number(file, start.checked_add(at)?, 8);
        Some((number(file, start, 4)?, field(8)?, field(16)?, field(32)?))
    };
    let parts: Vec<_> = (0..count).map_while(part).collect();
    // One of them is a table for whoever starts the program. Each line is a kind and a value, and the last kind is 0.
    let (_, table, ..) = parts.iter().find(|(kind, ..)| *kind == 2)?;
    let table = file.get(*table..)?.as_chunks::<16>().0.iter();
    let table = table.map_while(|line| Some((number(line, 0, 8)?, number(line, 8, 8)?)));
    let table: Vec<_> = table.take_while(|(kind, _)| *kind != 0).collect();
    // This one says where all names are, as an address in memory.
    let (_, names) = table.iter().find(|(kind, _)| *kind == 5)?;
    let names = parts.iter().find_map(|&(kind, at, address, size)| {
        let inside = names.checked_sub(address)?;
        let is_here = kind == 1 && inside < size;
        file.get(at.checked_add(inside)?..).filter(|_| is_here)
    })?;
    let needed = table.iter().filter(|(kind, _)| *kind == 1);
    needed
        .map(|(_, at)| names.get(*at..)?.split(|byte| *byte == 0).next())
        .collect()
}

/// A number of several bytes, of which the smallest comes first.
fn number(file: &[u8], at: usize, bytes: usize) -> Option<usize> {
    let bytes = file.get(at..at.checked_add(bytes)?)?.iter().rev();
    Some(bytes.fold(0, |all, byte| all << 8 | usize::from(*byte)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eight(number: usize) -> [u8; 8] {
        (number as u64).to_le_bytes()
    }

    /// A library as small as possible, which needs these others.
    fn library(bits: u8, processor: u8, needs: &[&str]) -> Vec<u8> {
        let mut names = vec![0];
        let mut table = Vec::new();
        for name in needs {
            table.extend([eight(1), eight(names.len())].concat());
            names.extend(name.as_bytes());
            names.push(0);
        }
        // The names come behind the table, and are somewhere else in memory.
        let (table_at, address) = (64 + 2 * 56, 0x1_0000);
        let names_at = table_at + table.len() + 32;
        table.extend([eight(5), eight(address + names_at), eight(0), eight(0)].concat());
        let part = |kind: u8, at: usize, address: usize, size: usize| {
            let start = [kind, 0, 0, 0, 0, 0, 0, 0];
            [
                start,
                eight(at),
                eight(address),
                eight(0),
                eight(size),
                eight(size),
                eight(8),
            ]
            .concat()
        };
        let end = names_at + names.len();
        let mut file = [
            START,
            &[bits, 1, 1],
            &[0; 9],
            &[3, 0, processor, 0],
            &[0; 12],
        ]
        .concat();
        file.extend([eight(64), eight(0)].concat());
        file.extend([0, 0, 0, 0, 64, 0, 56, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
        file.extend(part(1, 0, address, end));
        file.extend(part(2, table_at, address + table_at, table.len()));
        [file, table, names].concat()
    }

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = ARCHIVE.to_vec();
        for (name, file) in files {
            let about = format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                0,
                0,
                0,
                644,
                file.len()
            );
            archive.extend(about.as_bytes());
            archive.extend(*file);
            archive.extend(&b"\n"[..file.len() % 2]);
        }
        archive
    }

    #[test]
    fn a_file_says_what_it_is_for() {
        let glibc = ["libm.so.6", "libc.so.6"];
        assert_eq!(system(&library(2, 62, &glibc)), Some("linux-x86_64"));
        assert_eq!(system(&library(2, 183, &glibc)), Some("linux-arm64"));
        // It may calculate something, and need nobody for that.
        assert_eq!(system(&library(2, 183, &[])), Some("linux-arm64"));
        assert_eq!(
            system(&library(2, 183, &["libcurl.so.4"])),
            Some("linux-arm64")
        );
        assert_eq!(system(&library(1, 40, &[])), Some("a system of 32 bits"));
        assert_eq!(system(&library(2, 243, &glibc)), Some("another processor"));
        let other = Some("a system without the C library glibc, such as Android or Alpine");
        assert_eq!(system(&library(2, 183, &["liblog.so", "libc.so"])), other);
        assert_eq!(system(&library(2, 62, &["libc.musl-x86_64.so.1"])), other);
        for text in ["", "INPUT(libSDL3.so.0)\n", "\x7fEL"] {
            assert_eq!(system(text.as_bytes()), None);
        }
    }

    #[test]
    fn a_static_library_says_it_too() {
        let object = library(2, 183, &[]);
        let names = ("//", &b"a_long_name_for_a_file.o/\n"[..]);
        for list in [&b"1234"[..], b"12345"] {
            let library = archive(&[("/", list), names, ("/0", &object), ("b.o/", &object)]);
            assert_eq!(system(&library), Some("linux-arm64"));
        }
        assert_eq!(system(&archive(&[])), None);
        assert_eq!(system(&archive(&[("a.txt/", b"a text")])), None);
    }

    /// Whatever is wrong with a file, there is an answer.
    #[test]
    fn damaged_files_do_no_harm() {
        let library = library(2, 62, &["libm.so.6", "libc.so.6"]);
        let archive = archive(&[("/", b"123"), ("a.o/", &library)]);
        for file in [library, archive] {
            for end in 0..file.len() {
                system(&file[..end]);
            }
            for at in 0..file.len() {
                for byte in [0, 1, 0x7f, 0x80, 0xff] {
                    let mut damaged = file.clone();
                    damaged[at] = byte;
                    system(&damaged);
                    // Numbers of 8 bytes that are far too large.
                    damaged[at..]
                        .iter_mut()
                        .take(8)
                        .for_each(|part| *part = byte);
                    system(&damaged);
                }
            }
        }
    }
}
