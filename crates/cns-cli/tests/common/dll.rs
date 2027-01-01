//! Makes libraries for Windows that nobody can start, but that say all that `cns` looks at.

/// A library as small as possible, with this name, which needs these others.
pub fn library(processor: u16, name: &str, needs: &[&str]) -> Vec<u8> {
    // All of it is one part, which starts here in the file, and there in memory.
    const PLACE: usize = 0x200;
    const ADDRESS: usize = 0x1000;
    let four = |number: usize| (number as u32).to_le_bytes();
    let mut names = Vec::new();
    let lines = 40 + 20 * (needs.len() + 1);
    let mut name_at = |name: &str| {
        let at = ADDRESS + lines + names.len();
        names.extend(name.bytes().chain([0]));
        four(at)
    };
    let mut part = vec![0; 40];
    part[12..16].copy_from_slice(&name_at(name));
    for needed in needs {
        let mut line = [0; 20];
        line[12..16].copy_from_slice(&name_at(needed));
        part.extend(line);
    }
    part.extend([0; 20]);
    part.extend(names);

    let mut file = vec![0; PLACE];
    let start = 0x40;
    let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"MZ");
    put(0x3c, &four(start));
    put(start, b"PE\0\0");
    put(start + 4, &processor.to_le_bytes());
    put(start + 6, &[1]);
    put(start + 20, &[240]);
    put(start + 22, &0x2022u16.to_le_bytes());
    put(start + 24, &0x20bu16.to_le_bytes());
    put(start + 24 + 112, &four(ADDRESS));
    put(start + 24 + 120, &four(ADDRESS + 40));
    let about = start + 24 + 240;
    put(about + 12, &four(ADDRESS));
    put(about + 16, &four(part.len()));
    put(about + 20, &four(PLACE));
    [file, part].concat()
}
