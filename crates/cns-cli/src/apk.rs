//! Makes an app for Android out of a program. That is a zip file with a description, the icon, the program as a library, SDL, and a
//! signature. Google has tools that write each of these. But whoever makes an app would first have to load almost 900 MB.
//!
//! The formats are described at <https://developer.android.com/guide/topics/manifest/manifest-intro>,
//! <https://source.android.com/docs/security/features/apksigning/v2>, and in `ResourceTypes.h` of Android.

use std::io::Write;

use aws_lc_rs::digest::{Context, SHA256, digest};
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

use crate::app::Pictures;
use crate::key::{Key, KeyError};
use crate::project::App;

/// Android 15. A phone with a newer version treats the app as that one did. The least it needs is in `cns_library::SYSTEMS`.
const TARGET: u32 = 35;
const LEAST: u32 = 29;

/// This many bytes of a library are in memory at once, at most. So it has to start at such a place in the file.
const PAGE: usize = 16 << 10;

/// The part of SDL in Java that Android starts. It looks for `libmain.so`, and for `SDL_main` in there.
const ACTIVITY: &str = "org.libsdl.app.SDLActivity";

/// All that can change around an app, such as how somebody holds the phone, how large the window is, or whether a keyboard or a
/// controller is there. SDL takes care of these, or nobody has to. For one that is missing here, Android would start the app again, and
/// SDL would end it then. Only those of the SIM card are, as Android does not do that for them.
const CHANGES: u32 = 0x5000_fffc;

/// One file in an app.
pub struct File {
    pub name: String,
    pub content: Vec<u8>,
}

impl File {
    pub fn new(name: &str, content: Vec<u8>) -> Self {
        File {
            name: name.to_string(),
            content,
        }
    }

    /// A library for the only kind of processor that there is.
    pub fn library(name: &str, content: Vec<u8>) -> Self {
        File::new(&format!("lib/arm64-v8a/{name}"), content)
    }
}

/// Puts an app together. `code` is what is in Java, and `libraries` come from `File::library`.
pub fn with(
    app: &App,
    pictures: Pictures,
    uses_network: bool,
    code: Vec<u8>,
    libraries: Vec<File>,
    key: &Key,
) -> Result<Vec<u8>, KeyError> {
    let shown = [
        ("icon", "res/icon.png", pictures.icon),
        ("banner", "res/banner.png", pictures.banner),
    ];
    let mut files = vec![
        File::new("AndroidManifest.xml", describe(app, uses_network)),
        File::new("classes.dex", code),
        File::new(
            "resources.arsc",
            table(
                &app.id,
                &shown.each_ref().map(|(name, path, _)| (*name, *path)),
            ),
        ),
    ];
    files.extend(shown.map(|(_, path, content)| File::new(path, content)));
    files.extend(libraries);
    sign(Zip::of(&files), key)
}

// The description is XML, but not as a text: all texts come first, and what follows only has their numbers.

/// What Android calls each of these attributes. Others have no number.
const NUMBERS: [(&str, u32); 18] = [
    ("theme", 0x0101_0000),
    ("label", 0x0101_0001),
    ("icon", 0x0101_0002),
    ("name", 0x0101_0003),
    ("exported", 0x0101_0010),
    ("launchMode", 0x0101_001d),
    ("configChanges", 0x0101_001f),
    ("alwaysRetainTaskState", 0x0101_0203),
    ("minSdkVersion", 0x0101_020c),
    ("versionCode", 0x0101_021b),
    ("versionName", 0x0101_021c),
    ("targetSdkVersion", 0x0101_0270),
    ("glEsVersion", 0x0101_0281),
    ("required", 0x0101_028e),
    ("banner", 0x0101_03f2),
    ("extractNativeLibs", 0x0101_04ea),
    ("usesCleartextTraffic", 0x0101_04ec),
    ("versionCodeMajor", 0x0101_0576),
];

/// Where these names are from.
const SPACE: (&str, &str) = ("android", "http://schemas.android.com/apk/res/android");

const NONE: u32 = u32::MAX;

fn number(name: &str) -> Option<u32> {
    let mut known = NUMBERS.iter();
    known
        .find(|(known, _)| *known == name)
        .map(|(_, number)| *number)
}

enum Value<'a> {
    Text(&'a str),
    Number(u32),
    Bits(u32),
    Bool(bool),
    /// Something with a number, by the app itself or by Android.
    Of(u32),
}

struct Element<'a> {
    name: &'a str,
    attributes: Vec<(&'a str, Value<'a>)>,
    inside: Vec<Element<'a>>,
}

fn element<'a>(
    name: &'a str,
    attributes: impl Into<Vec<(&'a str, Value<'a>)>>,
    inside: impl Into<Vec<Element<'a>>>,
) -> Element<'a> {
    Element {
        name,
        attributes: attributes.into(),
        inside: inside.into(),
    }
}

impl<'a> Element<'a> {
    /// All names of attributes that have a number.
    fn numbered(&self, all: &mut Vec<&'a str>) {
        for (name, _) in &self.attributes {
            if number(name).is_some() && !all.contains(name) {
                all.push(name);
            }
        }
        self.inside.iter().for_each(|inside| inside.numbered(all));
    }
}

/// The number of a picture of the app itself, see `table`.
fn picture(n: u32) -> Value<'static> {
    Value::Of(0x7f01_0000 + n)
}

/// What Android has to know about the app before it starts.
fn describe(app: &App, uses_network: bool) -> Vec<u8> {
    use Value::{Bits, Bool, Number, Of, Text};
    // `project.rs` has made sure that these are three small numbers. A newer version needs a higher one, and nobody else looks at it.
    let version: Vec<u32> = app
        .version
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    let [major, minor, patch] = version[..] else {
        unreachable!("a version has three numbers");
    };
    let named = |tag, name| element(tag, [("name", Text(name))], []);
    // An app for a TV must not need fingers.
    let not_needed = |name| {
        element(
            "uses-feature",
            [("name", Text(name)), ("required", Bool(false))],
            [],
        )
    };
    let start = element(
        "intent-filter",
        [],
        [
            named("action", "android.intent.action.MAIN"),
            named("category", "android.intent.category.LAUNCHER"),
            named("category", "android.intent.category.LEANBACK_LAUNCHER"),
        ],
    );
    let activity = element(
        "activity",
        [
            ("name", Text(ACTIVITY)),
            ("exported", Bool(true)),
            // If somebody starts it again, it is the same one.
            ("launchMode", Number(3)),
            ("alwaysRetainTaskState", Bool(true)),
            ("configChanges", Bits(CHANGES)),
        ],
        [start],
    );
    let mut inside = vec![
        element(
            "uses-sdk",
            [
                ("minSdkVersion", Number(LEAST)),
                ("targetSdkVersion", Number(TARGET)),
            ],
            [],
        ),
        element("uses-feature", [("glEsVersion", Bits(0x2_0000))], []),
        not_needed("android.hardware.touchscreen"),
        not_needed("android.software.leanback"),
    ];
    if uses_network {
        inside.push(named("uses-permission", "android.permission.INTERNET"));
    }
    inside.push(element(
        "application",
        [
            ("label", Text(&app.title)),
            ("icon", picture(0)),
            ("banner", picture(1)),
            // Black, without a title, and as large as the screen.
            ("theme", Of(0x0103_0007)),
            // A program can use HTTP without TLS as on other systems.
            ("usesCleartextTraffic", Bool(true)),
            // The libraries are used where they are in this file.
            ("extractNativeLibs", Bool(false)),
        ],
        [activity],
    ));
    let whole = element(
        "manifest",
        [
            ("package", Text(&app.id)),
            ("versionCodeMajor", Number(major)),
            ("versionCode", Number((minor << 16 | patch) + 1)),
            ("versionName", Text(&app.version)),
        ],
        inside,
    );
    to_binary(&whole)
}

/// All texts that a file has, each once.
#[derive(Default)]
struct Texts<'a> {
    all: Vec<&'a str>,
}

impl<'a> Texts<'a> {
    fn place(&mut self, text: &'a str) -> u32 {
        let known = self.all.iter().position(|known| *known == text);
        known.unwrap_or_else(|| {
            self.all.push(text);
            self.all.len() - 1
        }) as u32
    }

    fn part(&self) -> Vec<u8> {
        texts(&self.all)
    }
}

/// A part of such a file: its kind, how long what comes first is, and how long it is.
fn part(kind: u16, first: &[u8], rest: &[&[u8]]) -> Vec<u8> {
    let first_size = 8 + first.len();
    let size = first_size + rest.iter().map(|part| part.len()).sum::<usize>();
    let mut out = Vec::with_capacity(size);
    out.extend(kind.to_le_bytes());
    out.extend((first_size as u16).to_le_bytes());
    out.extend((size as u32).to_le_bytes());
    out.extend(first);
    rest.iter().for_each(|part| out.extend(*part));
    out
}

/// Numbers with 32 bits, one after the other.
fn numbers(all: impl IntoIterator<Item = u32>) -> Vec<u8> {
    all.into_iter().flat_map(u32::to_le_bytes).collect()
}

/// Texts in UTF-16, each with its length before it and a zero after it. All are short.
fn texts(all: &[&str]) -> Vec<u8> {
    let (mut places, mut content) = (Vec::new(), Vec::new());
    for text in all {
        places.push(content.len() as u32);
        let units: Vec<u16> = text.encode_utf16().collect();
        content.extend((units.len() as u16).to_le_bytes());
        content.extend(units.into_iter().chain([0]).flat_map(u16::to_le_bytes));
    }
    content.resize(content.len().next_multiple_of(4), 0);
    let count = all.len() as u32;
    let first = numbers([count, 0, 0, 28 + 4 * count, 0]);
    part(1, &first, &[&numbers(places), &content])
}

fn to_binary(whole: &Element) -> Vec<u8> {
    // Those with a number come first, in the order of these.
    let mut texts = Texts::default();
    whole.numbered(&mut texts.all);
    texts.all.sort_by_key(|name| number(name));
    let known = numbers(texts.all.iter().filter_map(|name| number(name)));
    let space = numbers([texts.place(SPACE.0), texts.place(SPACE.1)]);
    let mut body = node(0x100, &space);
    write_element(whole, &mut texts, &mut body);
    body.extend(node(0x101, &space));
    part(
        3,
        &[],
        &[&texts.part(), &part(0x180, &[], &[&known]), &body],
    )
}

/// Every part after the texts has a line of the source, and a comment, which there is not.
fn node(kind: u16, rest: &[u8]) -> Vec<u8> {
    part(kind, &numbers([1, NONE]), &[rest])
}

fn write_element<'a>(element: &Element<'a>, texts: &mut Texts<'a>, out: &mut Vec<u8>) {
    let mut attributes: Vec<_> = element.attributes.iter().collect();
    // Android looks for them in this order, and for those without a number after that.
    attributes.sort_by_key(|(name, _)| number(name).unwrap_or(NONE));
    let name = texts.place(element.name);
    let mut start = numbers([NONE, name]);
    // Where they start, how long each is, how many there are, and which are special.
    let count = attributes.len() as u16;
    start.extend(
        [20, 20, count, 0, 0, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes),
    );
    for (name, value) in attributes {
        let space = match number(name) {
            Some(_) => texts.place(SPACE.1),
            None => NONE,
        };
        let name = texts.place(name);
        let (text, kind, data) = match *value {
            Value::Text(text) => {
                let place = texts.place(text);
                (place, 0x03, place)
            }
            Value::Number(number) => (NONE, 0x10, number),
            Value::Bits(bits) => (NONE, 0x11, bits),
            Value::Bool(is_true) => (NONE, 0x12, if is_true { NONE } else { 0 }),
            Value::Of(number) => (NONE, 0x01, number),
        };
        start.extend(numbers([space, name, text]));
        start.extend([8, 0, 0, kind]);
        start.extend(data.to_le_bytes());
    }
    out.extend(node(0x102, &start));
    for inside in &element.inside {
        write_element(inside, texts, out);
    }
    out.extend(node(0x103, &numbers([NONE, name])));
}

/// The table of what has a number in the app: these pictures, each with a name and a path. The number of the first one is
/// 0x7f010000, see `picture`.
fn table(id: &str, pictures: &[(&str, &str)]) -> Vec<u8> {
    let (names, paths): (Vec<_>, Vec<_>) = pictures.iter().copied().unzip();
    let count = pictures.len() as u32;
    // Kind 1 is "mipmap". Such pictures are for any size, so nothing in them depends on the phone.
    let first = |more: &[u32]| {
        let mut first = numbers([1, count]);
        first.extend(numbers(more.iter().copied()));
        first
    };
    let same_for_all = part(0x202, &first(&[]), &[&numbers(vec![0; pictures.len()])]);
    // What follows is for all phones, which is a description of 64 bytes without anything in it.
    let mut for_which = vec![8 + 12 + 64 + 4 * count, 64];
    for_which.resize(1 + 16, 0);
    let places = numbers((0..count).map(|i| 16 * i));
    let mut entries = Vec::new();
    for i in 0..count {
        entries.extend(numbers([8, i]));
        entries.extend([8, 0, 0, 0x03]);
        entries.extend(i.to_le_bytes());
    }
    let all = part(0x201, &first(&for_which), &[&places, &entries]);

    let (kinds, names) = (texts(&["mipmap"]), texts(&names));
    // The name of the package has 256 bytes.
    let mut package = numbers([0x7f]);
    package.extend(id.encode_utf16().take(127).flat_map(u16::to_le_bytes));
    package.resize(4 + 256, 0);
    let start = 8 + package.len() as u32 + 20;
    package.extend(numbers([start, 1, start + kinds.len() as u32, count, 0]));
    let package = part(0x200, &package, &[&kinds, &names, &same_for_all, &all]);
    part(2, &numbers([1]), &[&texts(&paths), &package])
}

/// A zip file in its three parts. The signature comes after the first one.
struct Zip {
    files: Vec<u8>,
    list: Vec<u8>,
    count: usize,
}

impl Zip {
    fn of(files: &[File]) -> Self {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for File { name, content } in files {
            // Android uses a library, a picture or the table where they are, so these are not packed.
            let is_packed = name.ends_with(".xml") || name.ends_with(".dex");
            let packed = is_packed.then(|| {
                let mut packed = DeflateEncoder::new(Vec::new(), Compression::best());
                let written = packed.write_all(content).and_then(|()| packed.finish());
                written.expect("a Vec takes everything")
            });
            let data = packed.as_ref().unwrap_or(content);
            let mut crc = Crc::new();
            crc.update(content);
            // Both places have this: the version of the format, that the name is UTF-8, how it is packed, a time that is always
            // the same, and what is in there.
            let mut about = Vec::new();
            let day = 0x5c21; // The first one of 2026.
            about.extend(
                [20, 0x800, if is_packed { 8 } else { 0 }, 0, day]
                    .into_iter()
                    .flat_map(u16::to_le_bytes),
            );
            about.extend(numbers([
                crc.sum(),
                data.len() as u32,
                content.len() as u32,
            ]));
            about.extend((name.len() as u16).to_le_bytes());

            let start = out.len();
            out.extend(b"PK\x03\x04");
            out.extend(&about);
            // This moves the data to where it can be used.
            let align = if name.ends_with(".so") { PAGE } else { 4 };
            let before = start + 30 + name.len() + 6;
            let more = if is_packed {
                None
            } else {
                Some(before.next_multiple_of(align) - before)
            };
            out.extend((more.map_or(0, |more| 6 + more) as u16).to_le_bytes());
            out.extend(name.as_bytes());
            if let Some(more) = more {
                out.extend(
                    [0xd935, 2 + more as u16, align as u16]
                        .into_iter()
                        .flat_map(u16::to_le_bytes),
                );
                out.resize(out.len() + more, 0);
            }
            out.extend(data);

            list.extend(b"PK\x01\x02\x14\0");
            list.extend(&about);
            list.extend([0; 12]);
            list.extend(numbers([start as u32]));
            list.extend(name.as_bytes());
        }
        Zip {
            files: out,
            list,
            count: files.len(),
        }
    }

    /// Says where the list is.
    fn end(&self, list_at: usize) -> Vec<u8> {
        let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
        let count = self.count as u16;
        end.extend([count, count].into_iter().flat_map(u16::to_le_bytes));
        end.extend(numbers([self.list.len() as u32, list_at as u32]));
        end.extend([0, 0]);
        end
    }
}

/// How ECDSA with SHA-256 is called in a signature.
const ALGORITHM: u32 = 0x0201;

/// Adds the signature. It is for all bytes of the file but itself.
fn sign(zip: Zip, key: &Key) -> Result<Vec<u8>, KeyError> {
    let with_size = |parts: &[&[u8]]| {
        let size = parts.iter().map(|part| part.len()).sum::<usize>();
        let mut out = numbers([size as u32]);
        parts.iter().for_each(|part| out.extend(*part));
        out
    };
    // For the digest, the list starts where the signature does.
    let mut pieces = 0u32;
    let mut each = Vec::new();
    for part in [&zip.files, &zip.list, &zip.end(zip.files.len())] {
        for piece in part.chunks(1 << 20) {
            let mut digest = Context::new(&SHA256);
            digest.update(&[0xa5]);
            digest.update(&(piece.len() as u32).to_le_bytes());
            digest.update(piece);
            each.extend(digest.finish().as_ref());
            pieces += 1;
        }
    }
    let whole = [&[0x5a], &pieces.to_le_bytes()[..], &each].concat();
    let whole = digest(&SHA256, &whole);

    let algorithm = ALGORITHM.to_le_bytes();
    let digests = with_size(&[&with_size(&[&algorithm, &with_size(&[whole.as_ref()])])]);
    let certificates = with_size(&[&with_size(&[key.certificate()])]);
    let signed = [digests, certificates, with_size(&[])].concat();
    let signature = key.sign(&signed)?;
    let signatures = with_size(&[&with_size(&[&algorithm, &with_size(&[&signature])])]);
    let signer = with_size(&[
        &with_size(&[&signed]),
        &signatures,
        &with_size(&[&key.public()]),
    ]);
    let signers = with_size(&[&signer]);

    // A list with one pair of a number and a value, its size before and after it, and what Android looks for.
    let value = [&0x7109_871a_u32.to_le_bytes()[..], &signers].concat();
    let pair = [&(value.len() as u64).to_le_bytes()[..], &value].concat();
    let size = (pair.len() as u64 + 24).to_le_bytes();
    let block = [&size[..], &pair, &size, b"APK Sig Block 42"].concat();
    let end = zip.end(zip.files.len() + block.len());
    Ok([zip.files, block, zip.list, end].concat())
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
    use flate2::read::DeflateDecoder;

    use super::*;

    fn two(bytes: &[u8], at: usize) -> usize {
        usize::from(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()))
    }

    fn four(bytes: &[u8], at: usize) -> usize {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    }

    /// The parts in these bytes: the kind of each, all of it, and how long what comes first is.
    fn parts(mut bytes: &[u8]) -> Vec<(usize, &[u8], usize)> {
        let mut all = Vec::new();
        while !bytes.is_empty() {
            let (part, rest) = bytes.split_at(four(bytes, 4));
            assert_eq!(part.len() % 4, 0);
            all.push((two(part, 0), part, two(part, 2)));
            bytes = rest;
        }
        all
    }

    fn read_texts(part: &[u8]) -> Vec<String> {
        let start = four(part, 20);
        let text = |i: usize| {
            let at = start + four(part, 28 + 4 * i);
            let units = (0..two(part, at)).map(|i| two(part, at + 2 + 2 * i) as u16);
            String::from_utf16(&units.collect::<Vec<_>>()).unwrap()
        };
        (0..four(part, 8)).map(text).collect()
    }

    /// Writes the description as a text again.
    fn shown(xml: &[u8]) -> String {
        assert_eq!((two(xml, 0), two(xml, 2), four(xml, 4)), (3, 8, xml.len()));
        let parts = parts(&xml[8..]);
        let texts = read_texts(parts[0].1);
        let known: Vec<_> = parts[1].1[8..]
            .chunks(4)
            .map(|number| four(number, 0))
            .collect();
        assert!(known.is_sorted());
        let (mut out, mut depth) = (String::new(), 0);
        for (kind, part, _) in &parts[2..] {
            if *kind == 0x103 {
                depth -= 1;
            }
            if *kind != 0x102 {
                continue;
            }
            out += &format!("{}{}", "  ".repeat(depth), texts[four(part, 20)]);
            depth += 1;
            for attribute in part[36..].chunks(20) {
                let name = four(attribute, 4);
                let is_known = four(attribute, 0) != NONE as usize;
                assert_eq!(is_known, name < known.len());
                if is_known {
                    assert_eq!(number(&texts[name]), Some(known[name] as u32));
                }
                let data = four(attribute, 16);
                let value = match attribute[15] {
                    3 => texts[data].clone(),
                    16 => data.to_string(),
                    18 => (data != 0).to_string(),
                    _ => format!("{data:#x}"),
                };
                out += &format!(" {}={value}", texts[name]);
            }
            out.push('\n');
        }
        assert_eq!(depth, 0);
        out
    }

    fn app(uses_network: bool) -> (Vec<u8>, Key) {
        let key = Key::for_test();
        let about = App {
            title: "Up & \"down\" ↓".to_string(),
            id: "org.example.blocks".to_string(),
            version: "1.2.3".to_string(),
            icon: PathBuf::new(),
        };
        let pictures = Pictures {
            icon: b"icon".to_vec(),
            banner: b"wide".to_vec(),
        };
        let libraries = vec![
            File::library("libmain.so", b"program".to_vec()),
            // This has more than one piece for the signature.
            File::library("libSDL3.so", vec![7; 3 << 20]),
        ];
        let made = with(
            &about,
            pictures,
            uses_network,
            b"code".to_vec(),
            libraries,
            &key,
        );
        (made.unwrap(), key)
    }

    /// What the file with the app has at its end: how many files there are, how long their list is, and where that starts.
    fn end(app: &[u8]) -> (usize, usize, usize) {
        let end = &app[app.len() - 22..];
        assert!(end.starts_with(b"PK\x05\x06"));
        (two(end, 8), four(end, 12), four(end, 16))
    }

    #[test]
    fn everything_is_in_the_file() {
        let (app, _) = app(true);
        let (count, size, mut at) = end(&app);
        assert_eq!(at + size, app.len() - 22);
        let mut files = Vec::new();
        for _ in 0..count {
            assert!(app[at..].starts_with(b"PK\x01\x02"));
            let (packing, start, length) =
                (two(&app, at + 10), four(&app, at + 42), two(&app, at + 28));
            let name = String::from_utf8(app[at + 46..at + 46 + length].to_vec()).unwrap();
            at += 46 + length;
            assert!(app[start..].starts_with(b"PK\x03\x04"));
            assert_eq!(&app[start + 30..start + 30 + length], name.as_bytes());
            let data = start + 30 + length + two(&app, start + 28);
            let packed = &app[data..data + four(&app, start + 18)];
            let content = match packing {
                8 => {
                    let mut content = Vec::new();
                    io::copy(&mut DeflateDecoder::new(packed), &mut content).unwrap();
                    content
                }
                _ => {
                    let align = if name.starts_with("lib/") { 16384 } else { 4 };
                    assert_eq!((packing, data % align), (0, 0), "{name}");
                    packed.to_vec()
                }
            };
            let mut crc = Crc::new();
            crc.update(&content);
            assert_eq!(
                (crc.sum() as usize, content.len()),
                (four(&app, start + 14), four(&app, start + 22))
            );
            files.push((name, content));
        }
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "AndroidManifest.xml",
                "classes.dex",
                "resources.arsc",
                "res/icon.png",
                "res/banner.png",
                "lib/arm64-v8a/libmain.so",
                "lib/arm64-v8a/libSDL3.so"
            ]
        );
        assert_eq!(
            (&files[1].1[..], &files[5].1[..]),
            (&b"code"[..], &b"program"[..])
        );

        // The numbers in the description are those in the table.
        let table = &files[2].1;
        assert_eq!((two(table, 0), four(table, 4)), (2, table.len()));
        let inside = parts(&table[12..]);
        assert_eq!(read_texts(inside[0].1), ["res/icon.png", "res/banner.png"]);
        let (kind, package, first) = inside[1];
        assert_eq!((kind, four(package, 8)), (0x200, 0x7f));
        let inside = parts(&package[first..]);
        assert_eq!(four(package, 268), first);
        assert_eq!(four(package, 276), first + inside[0].1.len());
        assert_eq!(read_texts(inside[0].1), ["mipmap"]);
        assert_eq!(read_texts(inside[1].1), ["icon", "banner"]);
        assert_eq!(inside[3].1.len(), four(inside[3].1, 16) + 2 * 16);
    }

    #[test]
    fn what_android_knows() {
        let about = |uses_network| {
            let (app, _) = app(uses_network);
            let size = four(&app, 18);
            let start = 30 + "AndroidManifest.xml".len();
            let mut xml = Vec::new();
            io::copy(
                &mut DeflateDecoder::new(&app[start..start + size]),
                &mut xml,
            )
            .unwrap();
            shown(&xml)
        };
        let with = about(true);
        let version = "manifest versionCode=131076 versionName=1.2.3 versionCodeMajor=1 package=org.example.blocks\n";
        assert!(with.starts_with(version), "{with}");
        for line in [
            "  uses-sdk minSdkVersion=29 targetSdkVersion=35\n",
            "  uses-feature name=android.hardware.touchscreen required=false\n",
            "  application theme=0x1030007 label=Up & \"down\" ↓ icon=0x7f010000 ",
            " banner=0x7f010001 extractNativeLibs=false ",
            "    activity name=org.libsdl.app.SDLActivity exported=true launchMode=3 ",
            " configChanges=0x5000fffc ",
            "        category name=android.intent.category.LEANBACK_LAUNCHER\n",
        ] {
            assert!(with.contains(line), "{line}: {with}");
        }
        let network = "  uses-permission name=android.permission.INTERNET\n";
        assert!(with.contains(network));
        assert_eq!(about(false), with.replace(network, ""));
    }

    #[test]
    fn the_signature_is_for_all_of_it() {
        let (app, key) = app(false);
        let (_, _, list) = end(&app);
        assert_eq!(&app[list - 16..list], b"APK Sig Block 42");
        let size = four(&app, list - 24);
        let start = list - size - 8;
        assert_eq!(four(&app, start), size);
        // This is in a pair with a size and a number, and in two lists.
        let pair = &app[start + 8..list - 24];
        assert_eq!(
            (four(pair, 0) + 8, four(pair, 8)),
            (pair.len(), 0x7109_871a)
        );
        let next = |bytes: &mut &[u8]| {
            let (part, rest) = bytes[4..].split_at(four(bytes, 0));
            *bytes = rest;
            part.to_vec()
        };
        let signers = next(&mut &pair[12..]);
        let signer = next(&mut &signers[..]);
        let mut rest = &signer[..];
        let (signed, signatures, public) = (next(&mut rest), next(&mut rest), next(&mut rest));
        assert!(rest.is_empty());
        let signature = next(&mut &signatures[..]);
        assert_eq!(four(&signature, 0), 0x201);
        let point = &public[public.len() - 65..];
        let known = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point);
        known.verify(&signed, &signature[8..]).unwrap();

        // What is signed is the digest of the file as it would be without the signature.
        let mut rest = &signed[..];
        let (digests, certificates) = (next(&mut rest), next(&mut rest));
        assert_eq!(next(&mut &certificates[..]), key.certificate());
        let mut end = app[app.len() - 22..].to_vec();
        end[16..20].copy_from_slice(&(start as u32).to_le_bytes());
        let parts = [&app[..start], &app[list..app.len() - 22], &end];
        let mut each = Vec::new();
        for piece in parts.iter().flat_map(|part| part.chunks(1 << 20)) {
            let piece = [&[0xa5], &(piece.len() as u32).to_le_bytes()[..], piece].concat();
            each.extend(digest(&SHA256, &piece).as_ref());
        }
        let count = (each.len() / 32) as u32;
        assert_eq!(count, 6);
        let whole = digest(
            &SHA256,
            &[&[0x5a], &count.to_le_bytes()[..], &each].concat(),
        );
        assert_eq!(&next(&mut &digests[..])[8..], whole.as_ref());
    }
}
