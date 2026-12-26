//! `cns fmt`. What it does to a text is tested in `cns-syntax`.

use std::fs;

use cns_syntax::format::format;

#[allow(dead_code)]
mod common;
#[path = "common/programs.rs"]
mod programs;

use common::{Random, cns, folder};

const MANIFEST: (&str, &str) = ("common.toml", "[package]\nname = \"shop\"\n");
const NICE: &str = "fn main() { print(1 + 2) }\n";
const UGLY: &str = "fn main( ){print( 1+2 )}";

#[test]
fn files_and_projects() {
    let broken = "fn broken( { }\n";
    let files = [
        MANIFEST,
        ("src/main.cns", UGLY),
        ("src/deep/one.cns", "pub fn one()->Int{return 1}\n"),
        ("src/nice.cns", NICE),
        ("other/away.cns", UGLY),
    ];
    let dir = folder("project", &files);
    let read = |path: &str| fs::read_to_string(dir.join(path)).unwrap();

    // Only looking changes nothing.
    let (code, out, err) = cns(&dir, &["fmt", "--check"]);
    let expected = "src/deep/one.cns is not formatted\nsrc/main.cns is not formatted\n";
    assert_eq!((code, out.as_str(), err.as_str()), (1, expected, ""));
    assert_eq!(read("src/main.cns"), UGLY);

    let (code, out, err) = cns(&dir, &["fmt"]);
    let expected = "formatted src/deep/one.cns\nformatted src/main.cns\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, expected, ""));
    assert_eq!(read("src/main.cns"), NICE);
    assert_eq!(
        read("src/deep/one.cns"),
        "pub fn one() -> Int { return 1 }\n"
    );
    assert_eq!(read("other/away.cns"), UGLY);
    for args in [&["fmt"][..], &["fmt", "--check"], &["fmt", "src/main.cns"]] {
        let (code, out, _) = cns(&dir, args);
        assert_eq!((code, out.as_str()), (0, "nothing to do\n"), "{args:?}");
    }
    assert_eq!(cns(&dir, &["run"]).1, "3\n");

    // One file, also from another folder.
    let (code, out, _) = cns(&dir.join("src"), &["fmt", "../other/away.cns"]);
    assert_eq!((code, out.as_str()), (0, "formatted ../other/away.cns\n"));
    assert_eq!(read("other/away.cns"), NICE);

    // One with a mistake stays, and the others do not wait for it.
    fs::write(dir.join("src/broken.cns"), broken).unwrap();
    fs::write(dir.join("src/main.cns"), UGLY).unwrap();
    let (code, out, err) = cns(&dir, &["fmt"]);
    assert_eq!((code, out.as_str()), (1, "formatted src/main.cns\n"));
    assert!(err.contains("src/broken.cns:1:12"), "{err}");
    assert_eq!(read("src/broken.cns"), broken);

    // Nothing else is left behind.
    let mut names: Vec<_> = fs::read_dir(dir.join("src"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["broken.cns", "deep", "main.cns", "nice.cns"]);

    for (args, why) in [
        (&["fmt", "no.cns"][..], "cannot read no.cns"),
        (&["fmt", "a.cns", "b.cns"], "only one file"),
        (&["fmt", "--wide"], "unknown option `--wide`"),
    ] {
        let (code, _, err) = cns(&dir, args);
        assert!(code == 2 && err.contains(why), "{args:?}: {err}");
    }
}

/// A file stays the same one, whatever leads to it.
#[cfg(unix)]
#[test]
fn links_and_permissions_stay() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = folder("links", &[("real.cns", UGLY)]);
    let real = dir.join("real.cns");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
    symlink("real.cns", dir.join("link.cns")).unwrap();
    let (code, out, err) = cns(&dir, &["fmt", "link.cns"]);
    assert_eq!((code, out.as_str()), (0, "formatted link.cns\n"), "{err}");
    assert!(
        fs::symlink_metadata(dir.join("link.cns"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&real).unwrap(), NICE);
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o640
    );

    // If it cannot be written, it is still there.
    fs::write(&real, UGLY).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let (code, _, err) = cns(&dir, &["fmt", "real.cns"]);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    // An administrator can write everywhere.
    if code != 0 {
        assert!(code == 2 && err.contains("cannot write real.cns"), "{err}");
        assert_eq!(fs::read_to_string(&real).unwrap(), UGLY);
    }
}

/// Random programs do the same with other spaces, and look the same afterwards.
#[test]
fn random_programs_stay_the_same() {
    let mut random = Random(0xf0);
    let mut tried = 0;
    for seed in 0..300 {
        let program = programs::random_program(seed);
        let result = format(&program, false).unwrap_or_else(|why| panic!("{why:?}:\n{program}"));
        assert_eq!(format(&result, false).unwrap(), result);
        // These are never in a String there.
        let messy: String = program
            .lines()
            .flat_map(|line| {
                let spaces = " ".repeat(random.below(9));
                let after = random.pick(&["", " ", "   \t"]);
                [
                    spaces,
                    line.trim().to_string(),
                    after.to_string(),
                    "\n".to_string(),
                ]
            })
            .collect();
        assert_eq!(format(&messy, false).unwrap(), result, "{program}");

        let compiled = |text: &str| {
            let text = ("main".to_string(), text.to_string());
            let nothing = &mut |_: cns_syntax::Wanted<'_>| unreachable!("they import nothing");
            let (source, diags) = cns_syntax::load("main", text, Vec::new(), &[], nothing);
            assert!(diags.is_empty());
            let checked = cns_sema::check(&source).ok()?;
            let module = cns_ir::compile(&checked, &source.sources).ok()?;
            let code = cns_bytecode::disassemble(&module);
            // Where something was written is allowed to be different.
            let lines = code
                .lines()
                .map(|line| line.split(';').next().unwrap_or("").trim_end());
            Some(lines.map(str::to_string).collect::<Vec<_>>())
        };
        let code = compiled(&program);
        assert_eq!(compiled(&result), code, "{program}");
        tried += usize::from(code.is_some());
    }
    assert!(tried > 100, "{tried}");
}
