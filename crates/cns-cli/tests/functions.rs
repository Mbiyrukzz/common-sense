//! Calls through functions that are values do the same as calls by name, in the VM and in native programs.
//!
//! The programs are random ones where every call was changed, and so were not written with this in mind.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[path = "common/programs.rs"]
mod programs;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::Random;
use native::{Checked, Outcome, check, cns, in_parallel, outcome, scratch};
use programs::random_program;

/// A function that is not generic: its name, its parameters as they are written, and its result.
struct Func<'a> {
    name: &'a str,
    params: Vec<&'a str>,
    ret: &'a str,
}

fn functions(source: &str) -> Vec<Func<'_>> {
    let heads = source.lines().filter_map(|line| line.strip_prefix("fn "));
    let heads = heads.filter_map(|head| {
        let (name, rest) = head.split_once('(')?;
        let (params, rest) = rest.split_once(") -> ")?;
        let (ret, _) = rest.split_once(" {")?;
        // The commas between type arguments are none between parameters.
        let (mut depth, mut start, mut all) = (0, 0, Vec::new());
        for (i, char) in params.char_indices() {
            match char {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => {
                    all.push(params[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        all.push(params[start..].trim());
        let params = all.into_iter().filter(|param| !param.is_empty()).collect();
        (!name.contains('<')).then_some(Func { name, params, ret })
    });
    heads.collect()
}

/// How the changed program gets the function that it calls.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// From a constant. This leaves everything where it was, also for the report of an error.
    Constant,
    /// From a List that another function makes.
    List,
}

/// The same program, where all functions that are not generic are only called through values.
fn through_values(source: &str, way: Way, random: &mut Random) -> String {
    let (mut before, mut after) = (String::new(), String::new());
    let mut changed = source.to_string();
    for (i, Func { name, params, ret }) in functions(source).into_iter().enumerate() {
        let types = params.iter().map(|param| param.split_once(": ").unwrap().1);
        let ty = format!("fn({}) -> {ret}", types.collect::<Vec<_>>().join(", "));
        // Others of this type, so that there is something to choose from.
        let others = random.below(5);
        for other in 0..others {
            let params = params.join(", ");
            after += &format!("fn other{i}_{other}({params}) -> {ret} {{ while true {{ }} }}\n");
        }
        let place = random.below(others + 1);
        let mut names: Vec<String> = (0..others).map(|n| format!("other{i}_{n}")).collect();
        names.insert(place, name.to_string());
        let list = names.join(", ");
        let called = match way {
            Way::Constant => {
                before += &format!("fn list{i}() -> Int {{ return [{list}].len() }} ");
                after += &format!("const {} = {name}\n", name.to_uppercase());
                name.to_uppercase()
            }
            Way::List => {
                after += &format!("fn list{i}() -> List<{ty}> {{ return [{list}] }}\n");
                format!("list{i}()[{place}]")
            }
        };
        changed = with_calls(&changed, name, &called);
    }
    // What is on the first line does not move the others.
    before + &changed + &after
}

/// Replaces the name of a function wherever it is called.
fn with_calls(source: &str, name: &str, called: &str) -> String {
    let call = format!("{name}(");
    let mut out = String::new();
    let mut rest = source;
    while let Some(at) = rest.find(&call) {
        let (before, after) = rest.split_at(at);
        out += before;
        let is_part = before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.');
        match is_part || before.ends_with("fn ") {
            true => out += name,
            false => out += called,
        }
        rest = &after[name.len()..];
    }
    out + rest
}

/// Without the lines that say where it happened.
fn without_places((code, out, report): Outcome) -> Outcome {
    let first = report.lines().next().unwrap_or_default().to_string();
    (code, out, first)
}

/// `CNS_PROGRAMS` says how many, and `CNS_FIRST` which is the first.
#[test]
fn calls_through_values_do_the_same() {
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let count = number("CNS_PROGRAMS").unwrap_or(120);
    let first = number("CNS_FIRST").unwrap_or(1);
    let dir = scratch("functions");
    let [same, stopped, native, calls] = [const { AtomicUsize::new(0) }; 4];
    in_parallel(count, |i| {
        let seed = first + i;
        let folder = dir.join(seed.to_string());
        std::fs::create_dir(&folder).unwrap();
        let run = |name: &str, source: &str| {
            let path = folder.join(name);
            std::fs::write(&path, source).unwrap();
            let args = ["run", "--budget", "3000000", path.to_str().unwrap()];
            outcome(&cns(&args))
        };
        let source = random_program(seed as u64);
        // The report has the name of the file.
        let wanted = run("main.cns", &source);
        let is_checked = folder.join("main.cns");
        let is_checked = cns(&["check", is_checked.to_str().unwrap()]);
        if !is_checked.status.success() || wanted.2.starts_with("[R0006]") {
            // It has errors, as the ones that write them do not know all rules, or takes long.
            return Ok(());
        }
        let mut random = Random(seed as u64 * 0x9e37_79b9 + 1);
        for way in [Way::Constant, Way::List] {
            let changed = through_values(&source, way, &mut random);
            let found = run("main.cns", &changed);
            let is_same = match way {
                Way::Constant => found == wanted,
                Way::List => without_places(found.clone()) == without_places(wanted.clone()),
            };
            if !is_same {
                let what = format!("by name:\n{wanted:?}\nthrough values:\n{found:?}");
                return Err(format!("seed {seed}: {what}\n{changed}"));
            }
            let is_new = |line: &&str| line.contains("list") && line.contains(")[");
            calls.fetch_add(changed.lines().filter(is_new).count(), Ordering::Relaxed);
            // Building takes much longer, so only some are built.
            if i % 8 == usize::from(way == Way::List) * 4 {
                let program = folder.join("main.cns");
                let checked = check(&program, &folder, &["--budget", "3000000"]);
                let checked =
                    checked.map_err(|error| format!("seed {seed}: {error}\n{changed}"))?;
                native.fetch_add(usize::from(checked == Checked::Same), Ordering::Relaxed);
            }
        }
        same.fetch_add(1, Ordering::Relaxed);
        stopped.fetch_add(usize::from(wanted.0 != Some(0)), Ordering::Relaxed);
        std::fs::remove_dir_all(folder).unwrap();
        Ok(())
    });
    let [same, stopped, native, calls] =
        [same, stopped, native, calls].map(AtomicUsize::into_inner);
    println!(
        "{same} programs do the same, {stopped} are stopped, {native} are native, {calls} calls"
    );
    assert!(same * 2 >= count && native * 8 >= count, "too few");
    assert!(stopped > 0 && calls > count, "too little happens");
}
