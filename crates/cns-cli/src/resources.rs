//! What an app for Windows has in it for others to look at: its icon, its name and version, and what it wants from Windows. A file
//! with all of it goes to the linker, in the form that Microsoft's own tools write. See
//! <https://learn.microsoft.com/windows/win32/menurc/resource-file-formats>.

use std::iter::repeat_n;

use crate::app::Icon;
use crate::project::App;

/// The kinds of parts, as Windows numbers them.
const ICON: u16 = 3;
const ICONS: u16 = 14;
const VERSION: u16 = 16;
const MANIFEST: u16 = 24;

/// That the program works with Windows 10 and 11, needs no rights of an administrator, and that its windows by Windows itself look as
/// they do today.
const WANTED: &str = include_str!("windows/app.manifest");

/// Gives the file. Each icon is for another size on the screen.
pub fn with(app: &App, icons: &[Icon]) -> Vec<u8> {
    // The first part has nothing in it. It is how others know that the numbers are not half as long.
    let mut file = part(0, 0, &[]);
    // All of them together are one picture, and this says which there are.
    let mut all = numbers(&[0, 1, icons.len() as u16]);
    for (icon, number) in icons.iter().zip(1..) {
        // 256 is a 0 there.
        let width = icon.width as u8;
        all.extend([width, width, 0, 0]);
        all.extend(numbers(&[1, 32]));
        all.extend((icon.file.len() as u32).to_le_bytes());
        all.extend(numbers(&[number]));
        file.extend(part(ICON, number, &icon.file));
    }
    file.extend(part(ICONS, 1, &all));
    file.extend(part(VERSION, 1, &version(app)));
    file.extend(part(MANIFEST, 1, WANTED.as_bytes()));
    file
}

fn numbers(numbers: &[u16]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
}

/// Adds zeros, so that what comes next has the place of a longer number.
fn fill(bytes: &mut Vec<u8>) {
    bytes.extend(repeat_n(0, bytes.len().next_multiple_of(4) - bytes.len()));
}

fn part(kind: u16, number: u16, data: &[u8]) -> Vec<u8> {
    const START: u32 = 32;
    let mut part = (data.len() as u32).to_le_bytes().to_vec();
    part.extend(START.to_le_bytes());
    // Instead of a name, each has a number, which comes after this one.
    part.extend(numbers(&[0xffff, kind, 0xffff, number]));
    // The rest is about memory, languages and versions, and nobody looks at it today.
    part.resize(START as usize, 0);
    part.extend(data);
    fill(&mut part);
    part
}

/// What Windows shows about the file. Its name there is also the one that a list of running programs shows.
fn version(app: &App) -> Vec<u8> {
    // No language, and Unicode.
    const LANGUAGE: [u16; 2] = [0, 1200];
    let mut given = [0; 4];
    for (number, text) in given.iter_mut().zip(app.version.split('.')) {
        *number = text.parse().unwrap_or_default();
    }
    let [first, second, third, last]: [u16; 4] = given;
    // The version is there twice, as one of the file and one of what it belongs to. The rest says that this is a program for Windows.
    let version = numbers(&[second, first, last, third]);
    let start = numbers(&[0x04bd, 0xfeef, 0, 1]);
    let kind: [u32; 7] = [0x3f, 0, 0x40004, 1, 0, 0, 0];
    let kind = kind.iter().flat_map(|n| n.to_le_bytes()).collect();
    let fixed = [start, version.clone(), version, kind].concat();

    let text = |(name, text): (&str, &str)| {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        node(name, true, text.len(), &numbers(&text), &[])
    };
    let (title, version) = (app.title.as_str(), app.version.as_str());
    let texts = [
        ("FileDescription", title),
        ("FileVersion", version),
        ("ProductName", title),
        ("ProductVersion", version),
    ]
    .map(text);
    let [language, letters] = LANGUAGE;
    let texts = node(
        &format!("{language:04x}{letters:04x}"),
        true,
        0,
        &[],
        &texts,
    );
    let languages = node("Translation", false, 4, &numbers(&LANGUAGE), &[]);
    let others = [
        node("StringFileInfo", true, 0, &[], &[texts]),
        node("VarFileInfo", true, 0, &[], &[languages]),
    ];
    node("VS_VERSION_INFO", false, fixed.len(), &fixed, &others)
}

/// A part of it with a name, a value, and others inside. `size` is how long the value is, in letters if it is a text.
fn node(name: &str, is_text: bool, size: usize, value: &[u8], inside: &[Vec<u8>]) -> Vec<u8> {
    let mut all = numbers(&[0, size as u16, is_text.into()]);
    all.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    fill(&mut all);
    all.extend(value);
    for other in inside {
        fill(&mut all);
        all.extend(other);
    }
    let whole = (all.len() as u16).to_le_bytes();
    all[..2].copy_from_slice(&whole);
    all
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn number(bytes: &[u8], at: usize) -> usize {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    }

    #[test]
    fn windows_finds_all_parts() {
        let app = App {
            title: "Blöcke 🧱".to_string(),
            id: "org.example.blocks".to_string(),
            version: "1.20.300".to_string(),
            icon: PathBuf::new(),
        };
        let icon = |width, file: &[u8]| Icon {
            width,
            file: file.to_vec(),
        };
        let file = with(&app, &[icon(16, b"small"), icon(256, b"large one")]);
        // Each part: its kind, its number, and what is in it.
        let (mut parts, mut at) = (Vec::new(), 0);
        while at < file.len() {
            let (size, start) = (number(&file, at), number(&file, at + 4));
            assert_eq!(start, 32);
            let names = [number(&file, at + 8), number(&file, at + 12)];
            assert!(names.iter().all(|name| name & 0xffff == 0xffff));
            let [kind, name] = names.map(|name| name >> 16);
            parts.push((kind, name, &file[at + start..][..size]));
            at = (at + start + size).next_multiple_of(4);
        }
        assert_eq!(at, file.len());
        let found: Vec<_> = parts.iter().map(|(kind, name, _)| (*kind, *name)).collect();
        assert_eq!(found, [(0, 0), (3, 1), (3, 2), (14, 1), (16, 1), (24, 1)]);
        assert_eq!((parts[1].2, parts[2].2), (&b"small"[..], &b"large one"[..]));
        let wanted = [
            [0, 0, 1, 0, 2, 0].to_vec(),
            [16, 16, 0, 0, 1, 0, 32, 0, 5, 0, 0, 0, 1, 0].to_vec(),
            [0, 0, 0, 0, 1, 0, 32, 0, 9, 0, 0, 0, 2, 0].to_vec(),
        ];
        assert_eq!(parts[3].2, wanted.concat());
        assert!(parts[5].2.starts_with(b"<?xml "));

        // All of the version is in one, so its length is that of the whole.
        let version = parts[4].2;
        assert_eq!(number(version, 0), version.len() | 52 << 16);
        assert_eq!(number(version, 40), 0xfeef_04bd);
        for at in [48, 56] {
            assert_eq!(number(version, at), 1 << 16 | 20);
            assert_eq!(number(version, at + 4), 300 << 16);
        }
        let texts: Vec<u16> = version
            .as_chunks()
            .0
            .iter()
            .map(|two| u16::from_le_bytes(*two))
            .collect();
        let texts = String::from_utf16_lossy(&texts);
        for text in [
            // Each name comes after the kind of its value, which is 1 for a text. What comes after the name starts at every second
            // letter.
            "\u{1}FileDescription\0\0Blöcke 🧱\0",
            "\u{1}ProductVersion\u{0}1.20.300\0",
            "\u{1}000004b0\0",
        ] {
            assert!(texts.contains(text), "{text:?}: {texts:?}");
        }
    }
}
