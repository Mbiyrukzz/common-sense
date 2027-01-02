//! Random structs with a `Layout`, which the C compiler gets as well: each has the same size and the same bytes there. This also
//! reads all of them back, from any position, in the VM and natively.

#[allow(dead_code)]
mod common;
#[path = "common/random_layouts.rs"]
mod random_layouts;

use std::fmt::Write;
use std::process::Command;

use common::{Random, cns, folder};
use random_layouts::{Ty, Writer};

#[test]
fn layouts_are_those_of_c() {
    const COUNT: usize = 40;
    // Any other number tries others.
    let seed = std::env::var("LAYOUTS").map_or(0, |seed| seed.parse().unwrap());
    let mut writer = Writer {
        random: Random(0x9E37_79B9_7F4A_7C15 ^ seed),
        structs: Vec::new(),
    };
    let mut here = String::from(
        "fn show(bytes: Bytes) {
    var line = \"${bytes.len()}:\"
    for byte in bytes { line = \"${line} ${byte}\" }
    print(line)
}\n",
    );
    let mut there = String::from(
        "#include <stdint.h>
#include <stdio.h>
static void show(const void *at, size_t size) {
    printf(\"%zu:\", size);
    for (size_t i = 0; i < size; i++) printf(\" %d\", ((const unsigned char *)at)[i]);
    puts(\"\");
}\n",
    );
    let (mut here_main, mut there_main) = (String::new(), String::new());
    for i in 0..COUNT {
        // Later ones have more of the others to choose from, and become large.
        if i % 10 == 0 {
            writer.structs.truncate(3);
        }
        writer.add();
        let id = writer.structs.len() - 1;
        let new = &writer.structs[id];
        let fields = |write: &dyn Fn(&str, &Ty) -> String, end: &str| -> String {
            let fields = new.fields.iter();
            fields
                .map(|(name, ty)| format!("    {}{end}\n", write(name, ty)))
                .collect()
        };
        let here_fields = fields(&|name, ty| format!("{name}: {}", writer.name(ty)), "");
        let there_fields = fields(&|name, ty| writer.in_c(ty, name), ";");
        let ty = Ty::Struct(id);
        let (one, one_c) = writer.value(&ty);
        let (other, other_c) = writer.value(&ty);
        // Each struct has a number of its own, although later ones take the place of others.
        let rename = |text: String| {
            let mut text = text;
            for known in (0..=id).rev() {
                let number = match known {
                    0..3 => known,
                    _ => i - (id - known),
                };
                text = text.replace(&format!("S{known}"), &format!("@{number}"));
            }
            text.replace('@', "T")
        };
        let name = rename(format!("S{id}"));
        here += &rename(format!(
            "struct S{id}: Layout {{\n{here_fields}}}
fn test{i}() {{
    let one = {one}
    print(S{id}.SIZE)
    let bytes = one.to_bytes()
    show(bytes)
    let both: Array<S{id}, 2> = [{other}, one]
    show(both.to_bytes())
    print(is_there(S{id}.from_bytes(both.to_bytes(), S{id}.SIZE), one))
    print(is_there(S{id}.from_bytes(\"a\".to_bytes() + bytes, 1), one))
    print(is_there(S{id}.from_bytes(bytes, 1), one))
}}\n"
        ));
        there += &rename(format!(
            "struct S{id} {{\n{there_fields}}};
static void test{i}(void) {{
    static struct S{id} one = {one_c}, both[2] = {{{other_c}, {one_c}}};
    printf(\"%zu\\n\", sizeof(struct S{id}));
    show(&one, sizeof one);
    show(both, sizeof both);
    puts(\"true\\ntrue\\nfalse\");
}}\n"
        ));
        assert!(name.starts_with('T'));
        writeln!(here_main, "    test{i}()").unwrap();
        writeln!(there_main, "    test{i}();").unwrap();
    }
    write!(
        here,
        "fn is_there<T: Plain>(found: Option<T>, wanted: T) -> Bool {{
    return match found {{
        Some(value) => value == wanted
        None => false
    }}
}}
fn main() {{\n{here_main}}}\n"
    )
    .unwrap();
    write!(there, "int main(void) {{\n{there_main}}}\n").unwrap();

    let dir = folder("layouts", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("here.cns"), here).unwrap();
    std::fs::write(dir.join("there.c"), there).unwrap();
    let usual = if cfg!(windows) { "zig cc" } else { "cc" };
    let compiler = std::env::var("CC").unwrap_or(usual.to_string());
    let mut words = compiler.split_whitespace();
    let made = Command::new(words.next().unwrap())
        .args(words)
        .args(["-o", "there", "there.c"])
        .current_dir(&dir)
        .output();
    let made = made.expect("there is a C compiler");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let run = |name: &str| {
        let output = Command::new(dir.join(name)).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    };
    let (_, wanted, _) = run("there");
    // On Windows, C ends a line with both.
    let wanted = wanted.replace("\r\n", "\n");
    assert_eq!(wanted.lines().count(), 6 * COUNT);

    let (code, _, err) = cns(&dir, &["build", "--native", "here.cns", "-o", "here"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = cns(&dir, &["run", "here.cns"]);
    for (how, (code, out, err)) in [("VM", (Some(code), out, err)), ("native", run("here"))] {
        assert_eq!((code, err.as_str()), (Some(0), ""), "{how}");
        for (i, (got, wanted)) in out.lines().zip(wanted.lines()).enumerate() {
            assert_eq!(got, wanted, "{how}: test{}, line {}", i / 6, i % 6);
        }
        assert_eq!(out, wanted, "{how}");
    }
}
