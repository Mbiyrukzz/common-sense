//! Looks into a library for Windows. It is the same kind of file as on Linux, which `ar` makes: one file after the other, each with
//! its name and size before it.

const START: &[u8] = b"!<arch>\n";

/// What comes before each file: the name has 16 bytes, and the size 10 digits after 48 bytes.
const HEAD: usize = 60;

/// A short file begins with this. It only says that something with a name is in a DLL.
const ONLY_NAMES: [u8; 4] = [0, 0, 0xff, 0xff];

/// Two libraries, each with a part of the files.
#[derive(Debug, PartialEq)]
pub struct Parts {
    pub compiled: Vec<u8>,
    /// The short files.
    pub names: Vec<u8>,
}

/// Gives nothing if it is no library. The table that says what is in which file is left out, as it would be wrong.
pub fn take_apart(library: &[u8]) -> Option<Parts> {
    let mut rest = library.strip_prefix(START)?;
    let mut parts = Parts {
        compiled: START.to_vec(),
        names: START.to_vec(),
    };
    while !rest.is_empty() {
        let (head, after) = rest.split_at_checked(HEAD)?;
        let size = str::from_utf8(&head[48..58]).ok()?.trim().parse().ok()?;
        let content = after.get(..size)?;
        // The next one always starts at an even place.
        let whole = (HEAD + size).next_multiple_of(2).min(rest.len());
        let (file, others) = rest.split_at(whole);
        rest = others;
        match &head[..3] {
            b"/  " => {}
            // Names with more than 16 bytes are in a table of their own.
            b"// " => {
                parts.compiled.extend(file);
                parts.names.extend(file);
            }
            _ if content.starts_with(&ONLY_NAMES) => parts.names.extend(file),
            _ => parts.compiled.extend(file),
        }
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, content: &[u8]) -> Vec<u8> {
        let size = content.len();
        let head = format!(
            "{name:<16}{:<32}{size:<10}`\n",
            "0           0     0     644"
        );
        assert_eq!(head.len(), HEAD);
        let mut file = [head.as_bytes(), content].concat();
        file.resize(file.len().next_multiple_of(2), b'\n');
        file
    }

    fn library(files: &[&[u8]]) -> Vec<u8> {
        [&[START], files].concat().concat()
    }

    #[test]
    fn a_library_is_taken_apart() {
        let table = file("/", b"what is where");
        let long = file("//", b"a name with more than 16 bytes.o/\n");
        let (one, two) = (
            file("one.o/", b"\x64\x86 odd"),
            file("/0", b"\x64\x86 even"),
        );
        let name = file(
            "ntdll.dll/",
            b"\0\0\xff\xff\0\0\x64\x86NtClose\0ntdll.dll\0",
        );
        let all = library(&[&table, &long, &one, &name, &two, &name]);
        let parts = Parts {
            compiled: library(&[&long, &one, &two]),
            names: library(&[&long, &name, &name]),
        };
        assert_eq!(take_apart(&all), Some(parts));
        let empty = library(&[]);
        assert!(take_apart(&empty).is_some_and(|parts| parts.compiled == empty));
    }

    #[test]
    fn what_is_no_library_is_not_taken_apart() {
        let all = library(&[&file("one.o/", b"12345678")]);
        for end in (0..START.len()).chain(START.len() + 1..all.len()) {
            assert_eq!(take_apart(&all[..end]), None, "{end}");
        }
        assert_eq!(take_apart(b"\x7fELF and more"), None);
        let size = all.iter().position(|byte| *byte == b'8').unwrap();
        for wrong in *b"x9-" {
            let mut all = all.clone();
            all[size] = wrong;
            assert_eq!(take_apart(&all), None);
        }
    }
}
