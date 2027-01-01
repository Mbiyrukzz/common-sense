//! What a file for Windows says about itself: for which processor it is, what a library is called, and which others it needs.

use crate::made_for::number;

/// What each program and library for Windows starts with.
pub const START: &[u8] = b"MZ";

/// The number of processors by Intel and AMD with 64 bits.
pub const INTEL: usize = 0x8664;

/// Where the part is that Windows looks at. What comes before that is for systems from before.
fn start(file: &[u8]) -> Option<usize> {
    let start = number(file.strip_prefix(START)?, 0x3c - START.len(), 4)?;
    file.get(start..)?.starts_with(b"PE\0\0").then_some(start)
}

/// The number of the processor that it is for.
pub fn processor(file: &[u8]) -> Option<usize> {
    number(file, start(file)? + 4, 2)
}

/// A library with 64 bits.
pub struct Dll<'a> {
    file: &'a [u8],
    /// Where the list of its tables is. About each, there are an address and a size.
    tables: usize,
    /// Its parts: where each is in memory, how long it is, and where it is in the file.
    parts: Vec<(usize, usize, usize)>,
}

impl<'a> Dll<'a> {
    /// Gives nothing for anything else, such as a program.
    pub fn read(file: &'a [u8]) -> Option<Self> {
        let start = start(file)?;
        let is_library = number(file, start + 22, 2)? & 0x2000 != 0;
        let (count, size) = (number(file, start + 6, 2)?, number(file, start + 20, 2)?);
        let more = start + 24;
        let has_64_bits = number(file, more, 2)? == 0x20b;
        if !is_library || !has_64_bits {
            return None;
        }
        let part = |i: usize| {
            let at = more + size + i * 40;
            let field = |offset: usize| number(file, at + offset, 4);
            Some((field(12)?, field(16)?, field(20)?))
        };
        Some(Dll {
            file,
            tables: more + 112,
            parts: (0..count).map_while(part).collect(),
        })
    }

    /// What is there in memory.
    fn at(&self, address: usize) -> Option<&'a [u8]> {
        self.parts.iter().find_map(|(from, size, place)| {
            let inside = address.checked_sub(*from)?;
            let is_here = inside < *size;
            is_here.then(|| self.file.get(place.checked_add(inside)?..))?
        })
    }

    /// The name of a file that is there. It is used for one, so it must not lead anywhere else.
    fn name_at(&self, address: usize) -> Option<&'a str> {
        let name = self.at(address)?.split(|byte| *byte == 0).next()?;
        let name = std::str::from_utf8(name).ok()?;
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || "-_+. ".contains(c);
        let is_plain = name.chars().all(is_allowed) && !name.starts_with('.');
        (is_plain && !name.is_empty()).then_some(name)
    }

    /// The table with this number.
    fn table(&self, number_of: usize) -> Option<&'a [u8]> {
        match number(self.file, self.tables + 8 * number_of, 4)? {
            0 => None,
            address => self.at(address),
        }
    }

    /// What programs call it that were put together with it. The file can have another name.
    pub fn name(&self) -> Option<&'a str> {
        self.name_at(number(self.table(0)?, 12, 4)?)
    }

    /// The names of the others that it needs, also of those that every Windows has.
    pub fn needs(&self) -> Vec<&'a str> {
        let lines = self.table(1).unwrap_or_default().as_chunks::<20>().0;
        let names = lines.iter().map_while(|line| {
            let address = number(line, 12, 4).filter(|address| *address != 0)?;
            Some(self.name_at(address))
        });
        names.flatten().collect()
    }
}

/// Tests make them themselves.
#[cfg(test)]
#[path = "../tests/common/dll.rs"]
mod made;
#[cfg(test)]
pub use made::library;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_says_what_it_is_called_and_needs() {
        let file = library(INTEL as u16, "zlib1.dll", &["KERNEL32.dll", "libgcc-1.dll"]);
        assert_eq!(processor(&file), Some(INTEL));
        let dll = Dll::read(&file).unwrap();
        assert_eq!(dll.name(), Some("zlib1.dll"));
        assert_eq!(dll.needs(), ["KERNEL32.dll", "libgcc-1.dll"]);

        // These are no names of files next to the program.
        for name in ["", "..", "../a.dll", "..\\a.dll", "c:a.dll", "a\n.dll"] {
            let file = library(INTEL as u16, name, &[name, "b.dll"]);
            let dll = Dll::read(&file).unwrap();
            assert_eq!((dll.name(), dll.needs()), (None, vec!["b.dll"]), "{name:?}");
        }
    }

    #[test]
    fn damaged_files_do_no_harm() {
        let file = library(INTEL as u16, "a.dll", &["b.dll", "c.dll"]);
        let look = |file: &[u8]| {
            processor(file);
            if let Some(dll) = Dll::read(file) {
                dll.name();
                dll.needs();
            }
        };
        (0..file.len()).for_each(|end| look(&file[..end]));
        for at in 0..file.len() {
            for byte in [0, 1, 0x7f, 0x80, 0xff] {
                let mut damaged = file.clone();
                damaged[at] = byte;
                look(&damaged);
                let end = file.len().min(at + 8);
                damaged[at..end].fill(byte);
                look(&damaged);
            }
        }
    }
}
