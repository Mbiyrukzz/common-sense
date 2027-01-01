//! Finds out for which system a library is. Its name does not say so: `libSDL3.so.0` has the same one everywhere.

use crate::dll;

/// What a file for Linux starts with, and also one for Android.
const START: &[u8] = b"\x7fELF";

/// What a file for a Mac starts with, and also one for a phone by Apple.
const START_OF_APPLE: &[u8] = b"\xcf\xfa\xed\xfe";

/// What several of these in one file start with, for different processors.
const START_OF_SEVERAL: &[u8] = b"\xca\xfe\xba\xbe";

/// What a static library starts with, which is an archive of such files.
const ARCHIVE: &[u8] = b"!<arch>\n";

/// Gives the name of the system that this file is for, or says what else it is for. If it is for several, the wanted one counts.
/// Gives nothing for a file that is no library.
pub fn system(file: &[u8], wanted: &str) -> Option<&'static str> {
    let all: Vec<_> = parts(file).into_iter().filter_map(system_of_part).collect();
    // What is only compiled, and not put together, looks the same for Linux and for Android.
    if file.starts_with(ARCHIVE) && wanted == "android-arm64" && all == ["linux-arm64"] {
        return Some("android-arm64");
    }
    let is_wanted = all.iter().find(|system| **system == wanted);
    is_wanted.or(all.first()).copied()
}

/// A library for Macs can have a part for each processor. All others are only one.
fn parts(file: &[u8]) -> Vec<&[u8]> {
    if !file.starts_with(START_OF_SEVERAL) {
        return vec![file];
    }
    // Here, the largest byte of a number comes first.
    let number = |at: usize| {
        let bytes = file.get(at..at + 4)?.iter();
        Some(bytes.fold(0, |all, byte| all << 8 | usize::from(*byte)))
    };
    // About each part, there are 20 bytes. After the kind of processor, they say where it starts, and how long it is.
    let part = |i: usize| {
        let (start, size) = (number(i * 20 + 16)?, number(i * 20 + 20)?);
        file.get(start..start + size)
    };
    let count = number(4).unwrap_or(0);
    (0..count).map_while(part).collect()
}

/// What is compiled for Windows starts with the number of the processor. Two bytes can also be the start of something else, but
/// nothing else is in such an archive. If there only is a name of a DLL, its number comes after these.
const START_OF_NAME: [u8; 4] = [0, 0, 0xff, 0xff];

fn system_of_compiled(file: &[u8]) -> Option<&'static str> {
    let processor = match file.strip_prefix(&START_OF_NAME) {
        Some(rest) => number(rest, 2, 2)?,
        None => number(file, 0, 2)?,
    };
    (processor == dll::INTEL).then_some("windows-x86_64")
}

fn system_of_part(file: &[u8]) -> Option<&'static str> {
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
        let number = |bytes| std::str::from_utf8(bytes).ok()?.trim().parse().ok();
        let (file, after) = files.split_at_checked(number(&about[48..58])?)?;
        // On a Mac, a long name is a part of the file, and this is how long it is.
        let name = about
            .strip_prefix(b"#1/")
            .map_or(Some(0), |rest| number(&rest[..13]));
        let file_itself = file.get(name?..)?;
        if let Some(system) = system_of_one(file_itself).or_else(|| system_of_compiled(file_itself))
        {
            return Some(system);
        }
        // Each starts at an even place.
        rest = after.get(file.len() % 2..)?;
    }
}

fn system_of_one(file: &[u8]) -> Option<&'static str> {
    if file.starts_with(START_OF_APPLE) {
        return system_of_apple(file);
    }
    if file.starts_with(dll::START) {
        return Some(match dll::processor(file)? {
            dll::INTEL => "windows-x86_64",
            0xaa64 => "Windows with a processor for ARM",
            _ => "a system of 32 bits",
        });
    }
    if !file.starts_with(START) {
        return None;
    }
    let system = match (file.get(4)?, number(file, 18, 2)?) {
        (1, _) => return Some("a system of 32 bits"),
        (2, 62) => "linux-x86_64",
        (2, 183) => "linux-arm64",
        _ => return Some("another processor"),
    };
    if is_for_android(file).unwrap_or(false) {
        return Some(match system {
            "linux-arm64" => "android-arm64",
            _ => "Android with a processor by Intel or AMD",
        });
    }
    let needs = needs(file).unwrap_or_default();
    let is_other = |name: &&[u8]| name.starts_with(b"libc.") && *name != b"libc.so.6";
    match needs.iter().any(is_other) {
        true => Some("a system without the C library glibc, such as Android or Alpine"),
        false => Some(system),
    }
}

fn system_of_apple(file: &[u8]) -> Option<&'static str> {
    let mac = match number(file, 4, 4)? {
        0x100_000c => "macos-arm64",
        0x100_0007 => "a Mac with a processor by Intel",
        _ => return Some("another processor"),
    };
    // Behind the first 32 bytes, there are parts that each say what they are, and how long.
    let mut at = 32;
    for _ in 0..number(file, 16, 4)? {
        // Each system by Apple has a number, and Macs have 1. Before, there was a kind of part for each of them.
        let is_other = match number(file, at, 4)? {
            0x32 => number(file, at + 8, 4)? != 1,
            kind => [0x25, 0x2f, 0x30].contains(&kind),
        };
        if is_other {
            return Some("another system by Apple, such as iOS");
        }
        at += number(file, at + 4, 4)?.max(8);
    }
    Some(mac)
}

/// Whether there is a note that says so. Everything that is put together with the parts by Google has one.
fn is_for_android(file: &[u8]) -> Option<bool> {
    let name = b"Android\0";
    let mut notes = parts_of_one(file)?.into_iter().filter(|part| part.0 == 4);
    Some(notes.any(|(_, at, _, size)| {
        let note = at.checked_add(size).and_then(|end| file.get(at..end));
        note.is_some_and(|note| note.windows(name.len()).any(|part| part == name))
    }))
}

/// The parts of a file for Linux. About each: what it is, where it is there and later in memory, and its size.
fn parts_of_one(file: &[u8]) -> Option<Vec<(usize, usize, usize, usize)>> {
    let (start, size, count) = (
        number(file, 32, 8)?,
        number(file, 54, 2)?,
        number(file, 56, 2)?,
    );
    let part = |i: usize| {
        let start = start.checked_add(i * size)?;
        let field = |at: usize| number(file, start.checked_add(at)?, 8);
        Some((number(file, start, 4)?, field(8)?, field(16)?, field(32)?))
    };
    Some((0..count).map_while(part).collect())
}

/// The names of the libraries that this one needs itself.
fn needs(file: &[u8]) -> Option<Vec<&[u8]>> {
    let parts = parts_of_one(file)?;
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
pub fn number(file: &[u8], at: usize, bytes: usize) -> Option<usize> {
    let bytes = file.get(at..at.checked_add(bytes)?)?.iter().rev();
    Some(bytes.fold(0, |all, byte| all << 8 | usize::from(*byte)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn what(file: &[u8]) -> Option<&'static str> {
        system(file, "linux-arm64")
    }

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

    /// The same with a note by Google in the place of its first part.
    fn android(processor: u8) -> Vec<u8> {
        let mut file = library(2, processor, &["libc.so", "libdl.so"]);
        let at = file.len();
        let note = [
            &[8, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0][..],
            b"Android\0",
            &[29, 0, 0, 0],
        ]
        .concat();
        file.extend(&note);
        file[64] = 4;
        file[72..80].copy_from_slice(&eight(at));
        file[96..104].copy_from_slice(&eight(note.len()));
        file
    }

    /// One for a system by Apple as small as possible. Each of the parts is a kind and what stands in it.
    fn apple(processor: u32, parts: &[(u32, u32)]) -> Vec<u8> {
        let count = parts.len() as u32;
        let head = [0xfeed_facf, processor, 0, 6, count, count * 16, 0, 0];
        let parts = parts
            .iter()
            .flat_map(|(kind, inside)| [*kind, 16, *inside, 0]);
        head.into_iter()
            .chain(parts)
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    fn several(files: &[&[u8]]) -> Vec<u8> {
        let start = 8 + files.len() * 20;
        let mut places = Vec::new();
        for (i, file) in files.iter().enumerate() {
            let before: usize = files[..i].iter().map(|file| file.len()).sum();
            places.extend([0, 0, (start + before) as u32, file.len() as u32, 0]);
        }
        let head = [0xcafe_babe, files.len() as u32].into_iter().chain(places);
        let head: Vec<u8> = head.flat_map(u32::to_be_bytes).collect();
        [&head, &files.concat()[..]].concat()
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
        assert_eq!(what(&library(2, 62, &glibc)), Some("linux-x86_64"));
        assert_eq!(what(&library(2, 183, &glibc)), Some("linux-arm64"));
        // It may calculate something, and need nobody for that.
        assert_eq!(what(&library(2, 183, &[])), Some("linux-arm64"));
        assert_eq!(
            what(&library(2, 183, &["libcurl.so.4"])),
            Some("linux-arm64")
        );
        assert_eq!(what(&library(1, 40, &[])), Some("a system of 32 bits"));
        assert_eq!(what(&library(2, 243, &glibc)), Some("another processor"));
        let other = Some("a system without the C library glibc, such as Android or Alpine");
        assert_eq!(what(&library(2, 183, &["liblog.so", "libc.so"])), other);
        assert_eq!(what(&library(2, 62, &["libc.musl-x86_64.so.1"])), other);
        for text in ["", "INPUT(libSDL3.so.0)\n", "\x7fEL"] {
            assert_eq!(what(text.as_bytes()), None);
        }
    }

    #[test]
    fn one_for_android_has_a_note() {
        assert_eq!(what(&android(183)), Some("android-arm64"));
        let intel = Some("Android with a processor by Intel or AMD");
        assert_eq!(what(&android(62)), intel);
        // A static library has none, so only the processor counts.
        let library = archive(&[("a.o/", &library(2, 183, &[]))]);
        assert_eq!(system(&library, "android-arm64"), Some("android-arm64"));
        assert_eq!(system(&library, "linux-x86_64"), Some("linux-arm64"));
        let mut cut = android(183);
        cut.truncate(cut.len() - 5);
        assert_ne!(what(&cut), Some("android-arm64"));
    }

    #[test]
    fn a_static_library_says_it_too() {
        let object = library(2, 183, &[]);
        let names = ("//", &b"a_long_name_for_a_file.o/\n"[..]);
        for list in [&b"1234"[..], b"12345"] {
            let library = archive(&[("/", list), names, ("/0", &object), ("b.o/", &object)]);
            assert_eq!(what(&library), Some("linux-arm64"));
        }
        assert_eq!(what(&archive(&[])), None);
        assert_eq!(what(&archive(&[("a.txt/", b"a text")])), None);
    }

    #[test]
    fn one_for_a_mac_says_it_in_its_own_way() {
        const ARM: u32 = 0x100_000c;
        const INTEL: u32 = 0x100_0007;
        let mac = apple(ARM, &[(0x19, 0), (0x32, 1), (0x0c, 0)]);
        assert_eq!(what(&mac), Some("macos-arm64"));
        assert_eq!(what(&apple(ARM, &[(0x24, 0xb0000)])), Some("macos-arm64"));
        assert_eq!(what(&apple(ARM, &[])), Some("macos-arm64"));
        let intel = apple(INTEL, &[(0x32, 1)]);
        assert_eq!(what(&intel), Some("a Mac with a processor by Intel"));
        let other = Some("another system by Apple, such as iOS");
        for part in [(0x32, 2), (0x32, 7), (0x25, 0)] {
            assert_eq!(what(&apple(ARM, &[(0x19, 0), part])), other);
        }
        assert_eq!(what(&apple(7, &[])), Some("another processor"));

        // Many have a part for each processor, and the one that is wanted counts.
        let both = several(&[&intel, &mac]);
        assert_eq!(system(&both, "macos-arm64"), Some("macos-arm64"));
        assert_eq!(what(&both), Some("a Mac with a processor by Intel"));
        let archives = [&intel, &mac].map(|file| archive(&[("__.SYMDEF", b"12"), ("a.o", file)]));
        let both = several(&[&archives[0], &archives[1]]);
        assert_eq!(system(&both, "macos-arm64"), Some("macos-arm64"));
        // A class of Java starts with the same bytes.
        assert_eq!(what(b"\xca\xfe\xba\xbe\0\0\0\x41\0\x1d\x0a\0\x02\0\x03\x07\0\x04\x0c\0\x05\0\x06\x01\0\x10java"), None);

        // Its archives have the names in the files.
        let named = [b"a_long_name.o\0\0\0\0\0\0\0", &mac[..]].concat();
        assert_eq!(what(&archive(&[("#1/20", &named)])), Some("macos-arm64"));
    }

    #[test]
    fn one_for_windows_says_its_processor() {
        use crate::dll::library;
        let intel = library(0x8664, "a.dll", &["b.dll"]);
        assert_eq!(what(&intel), Some("windows-x86_64"));
        let arm = Some("Windows with a processor for ARM");
        assert_eq!(what(&library(0xaa64, "a.dll", &[])), arm);
        assert_eq!(
            what(&library(0x14c, "a.dll", &[])),
            Some("a system of 32 bits")
        );
        assert_eq!(what(b"MZ, as in the name of somebody"), None);

        // What is compiled has no such start, and a list of names in front of it. There can also only be the name of a DLL.
        let compiled = [&[0x64, 0x86, 3, 0][..], &[0; 40]].concat();
        let named = [
            &START_OF_NAME,
            &[0, 0, 0x64, 0x86][..],
            b"\0\0\0\0puts\0a.dll\0",
        ]
        .concat();
        for file in [compiled, named] {
            let library = archive(&[
                ("/", b"\0\0\0\x01\0\0\0\x64"),
                ("//", b"a_long_name.o/\n"),
                ("a.o/", &file),
            ]);
            assert_eq!(what(&library), Some("windows-x86_64"));
        }
        let other = archive(&[("a.o/", &[0x4c, 0x01, 3, 0])]);
        assert_eq!(what(&other), None);
    }

    /// Whatever is wrong with a file, there is an answer.
    #[test]
    fn damaged_files_do_no_harm() {
        let library = library(2, 62, &["libm.so.6", "libc.so.6"]);
        let mac = apple(0x100_000c, &[(0x19, 0), (0x32, 1)]);
        let archives = [
            archive(&[("/", b"123"), ("a.o/", &library)]),
            archive(&[("#1/4", &[b"a.o\0", &mac[..]].concat())]),
        ];
        let several = several(&[&mac, &archives[1]]);
        for file in [library, mac, several].iter().chain(&archives) {
            for end in 0..file.len() {
                what(&file[..end]);
            }
            for at in 0..file.len() {
                for byte in [0, 1, 0x7f, 0x80, 0xff] {
                    let mut damaged = file.clone();
                    damaged[at] = byte;
                    what(&damaged);
                    // Numbers of 8 bytes that are far too large.
                    damaged[at..]
                        .iter_mut()
                        .take(8)
                        .for_each(|part| *part = byte);
                    what(&damaged);
                }
            }
        }
    }
}
