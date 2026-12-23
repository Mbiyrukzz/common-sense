//! Hostile input must be rejected or run within its limits, never crash.

use std::path::Path;

use cns_vm::Limits;

/// A small deterministic random generator (xorshift), so failures reproduce.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn programs() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

fn compile(source: &str) -> Option<cns_bytecode::Module> {
    let (tree, diags) = cns_syntax::parse(source);
    if !diags.is_empty() {
        return None;
    }
    let program = cns_sema::check(&tree).ok()?;
    cns_ir::compile(&program, source, "test").ok()
}

fn tight_limits() -> Limits {
    Limits {
        max_calls: 100,
        max_registers: 10_000,
        max_string: 1_000,
        budget: Some(1_000),
    }
}

/// Runs `test` on every program, spread over the available cores, and returns
/// the sum of the results. Each program gets its own fixed random seed.
fn for_each_program(seed: u64, test: impl Fn(&str, Random) -> usize + Sync) -> usize {
    let programs: Vec<(u64, String)> = (1..).zip(programs()).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut sum = 0;
        while let Some((i, source)) =
            programs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        {
            sum += test(source, Random(seed * i));
        }
        sum
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    })
}

/// Damaged bytecode either fails to decode, fails to verify, or runs safely.
/// The VM panics if it ever meets a value the verifier should have ruled out.
#[test]
fn damaged_bytecode_never_crashes() {
    let ran = for_each_program(0x5eed, |source, mut random| {
        let Some(module) = compile(source) else {
            return 0;
        };
        let original = cns_bytecode::encode(&module);
        let mut ran = 0;
        for _ in 0..4_000 {
            let mut bytes = original.clone();
            for _ in 0..=random.below(3) {
                let at = random.below(bytes.len());
                bytes[at] = match random.below(3) {
                    0 => random.next() as u8,
                    1 => bytes[at].wrapping_add(1),
                    _ => bytes[at].wrapping_sub(1),
                };
            }
            if let Ok(module) = cns_bytecode::decode(&bytes)
                && let Ok(module) = cns_bytecode::verify(module)
            {
                ran += 1;
                let _ = cns_vm::run(&module, &tight_limits(), &mut std::io::sink());
            }
        }
        ran
    });
    // Guards against the test quietly checking nothing.
    assert!(
        ran > 1_000,
        "only {ran} damaged modules got as far as running"
    );
}

/// Whatever the compiler accepts, the verifier must accept as well.
#[test]
fn damaged_source_never_crashes() {
    let compiled = for_each_program(0xc0de, |source, mut random| {
        let original: Vec<char> = source.chars().collect();
        let mut compiled = 0;
        for _ in 0..1_500 {
            let mut chars = original.clone();
            for _ in 0..=random.below(3) {
                let from = random.below(chars.len());
                let to = random.below(chars.len());
                match random.below(3) {
                    0 => chars[to] = chars[from],
                    1 => drop(chars.remove(to)),
                    _ => {
                        let end = (from + random.below(20)).min(chars.len());
                        let piece = chars[from..end].to_vec();
                        chars.splice(to..to, piece);
                    }
                }
            }
            let source: String = chars.into_iter().collect();
            if let Some(module) = compile(&source) {
                compiled += 1;
                let module = cns_bytecode::verify(module)
                    .unwrap_or_else(|e| panic!("compiler produced bad code: {e}\n{source}"));
                let _ = cns_vm::run(&module, &tight_limits(), &mut std::io::sink());
            }
        }
        compiled
    });
    assert!(
        compiled > 1_000,
        "only {compiled} damaged programs compiled"
    );
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let n = 100_000;
    let wrap = |body: String| format!("fn main() {{\n{body}\n}}");
    for source in [
        wrap(format!("print({}1{})", "(".repeat(n), ")".repeat(n))),
        wrap(format!("print({}1)", "- ".repeat(n))),
        wrap(format!("print(1{})", " + 1".repeat(n))),
        wrap(format!("{}{}", "if true {".repeat(n), "}".repeat(n))),
        wrap(format!("print({}1{})", "\"${".repeat(n), "}\"".repeat(n))),
    ] {
        let (_, diags) = cns_syntax::parse(&source);
        assert!(!diags.is_empty());
    }
}

#[test]
fn code_at_the_nesting_limits_compiles() {
    let sum = format!("fn main() {{ print(1{}) }}", " + 1".repeat(248));
    assert!(compile(&sum).is_some());
    let nested = (0..45).fold("1".to_string(), |n, _| format!("to_int(to_float({n}))"));
    assert!(compile(&format!("fn main() {{ print({nested}) }}")).is_some());
    // Blocks inside expressions: each level holds the tallest allowed sum.
    let blocks = (0..24).fold("let y = 1".to_string(), |inner, _| {
        format!("let x = match E.A {{ A => {{ {inner}; return }}, B => 1 }}")
    });
    assert!(compile(&format!("enum E {{ A, B }} fn main() {{ {blocks} }}")).is_some());
    let arms = "else if false { }".repeat(5_000);
    assert!(compile(&format!("fn main() {{ if true {{ }} {arms} }}")).is_some());
}

#[test]
fn oversized_functions_are_an_error() {
    let vars: String = (0..5_000).map(|i| format!("let v{i} = {i}\n")).collect();
    let source = format!("fn main() {{\n{vars}\n}}");
    let (tree, _) = cns_syntax::parse(&source);
    let program = cns_sema::check(&tree).unwrap();
    let error = cns_ir::compile(&program, &source, "test").unwrap_err();
    assert_eq!(error[0].code, "E0401");
}

#[test]
fn oversized_structs_are_an_error() {
    // Doubling at every level: 2^40 values if it were ever laid out.
    let mut doubling = "struct S0 { a: Int }\n".to_string();
    let mut chain = doubling.clone();
    for i in 1..=40 {
        doubling += &format!("struct S{i} {{ a: S{0}, b: S{0} }}\n", i - 1);
    }
    // Outermost first, so that measuring one has to go through all the others.
    for i in (1..=5_000).rev() {
        chain = format!("struct S{i} {{ a: S{} }}\n", i - 1) + &chain;
    }
    // The last one closes a circle through all the others.
    let circle = chain.replace("struct S0 { a: Int }", "struct S0 { a: S5000 }");
    let mut options = "struct S0 { a: Int }\n".to_string();
    for i in 1..=5_000 {
        options += &format!("enum S{i} {{ A(Option<S{0}>), B(S{0}) }}\n", i - 1);
    }
    for source in [doubling, chain, circle, options] {
        let (tree, diags) = cns_syntax::parse(&(source + "fn main() { }"));
        assert!(diags.is_empty());
        let errors = cns_sema::check(&tree).unwrap_err();
        assert!(errors.iter().all(|e| e.code == "E0318"));
    }
}

#[test]
fn types_that_grow_in_code_are_an_error() {
    let lets: String = (1..5_000)
        .map(|i| format!("let v{i} = Some(v{})\n", i - 1))
        .collect();
    let source = format!("fn main() {{\nlet v0 = 1\n{lets}\n}}");
    let (tree, diags) = cns_syntax::parse(&source);
    assert!(diags.is_empty());
    let errors = cns_sema::check(&tree).unwrap_err();
    assert!(errors.iter().all(|e| e.code == "E0318"));
}

#[test]
fn deeply_nested_matches_are_an_error_not_a_crash() {
    let sum = " + 1".repeat(200);
    for depth in [30, 1_000, 50_000] {
        let open = format!("print(1{sum} + match E.A {{ A => {{ ").repeat(depth);
        let source = format!("enum E {{ A }} fn main() {{ {open}");
        let (_, diags) = cns_syntax::parse(&source);
        assert!(!diags.is_empty());
    }
}
