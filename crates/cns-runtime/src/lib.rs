//! What native programs need besides the C that the compiler makes. It is linked into each of
//! them, and `cns.h` declares it.
//!
//! This is the only crate with `unsafe`. The functions here trust the C to keep to what
//! `cns.h` says, as nothing can check that. The C comes from the compiler, and never from
//! somebody else.

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int};
use std::fmt::Display;
use std::io::{self, ErrorKind, Write};
use std::process::exit;

use cns_vm::{Limits, Pos, TrapKind, append_float, call_lines, float_order, place};

/// How much memory the calls of a program can take up. Only what is used counts.
const STACK: usize = 256 << 20;

/// What has to be left of it for the functions here, and those of the system.
const RESERVE: usize = 256 << 10;

#[repr(C)]
#[derive(Clone, Copy)]
struct Place {
    line: u32,
    column: u32,
}

#[repr(C)]
struct Function {
    name: *const c_char,
    source: *const c_char,
    places: *const Place,
}

#[repr(C)]
struct Frame {
    up: *const Frame,
    function: *const Function,
    at: u32,
}

/// A String. The bytes come right after it.
#[repr(C)]
pub struct Text {
    refs: i64,
    size: i64,
    bytes: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
#[expect(dead_code, reason = "made in C")]
enum Kind {
    Int,
    Float,
    Bool,
    Text,
}

#[repr(C)]
union Value {
    int: i64,
    float: f64,
    bool: bool,
    text: *const Text,
}

/// Something to put into a String.
#[repr(C)]
pub struct Part {
    kind: Kind,
    value: Value,
}

unsafe extern "C" {
    static cns_top: *const Frame;
    static mut cns_limit: *mut c_char;
    fn cns_new_text(size: usize) -> *mut Text;
}

/// The bytes of a String.
///
/// # Safety
/// `text` has to be a String that nobody frees or changes as long as the result is used.
unsafe fn str<'a>(text: *const Text) -> &'a str {
    // SAFETY: the bytes of a String come right after it, and `size` says how many there are.
    // They are UTF-8, as they are from the source, which is, or from `make_text`.
    unsafe {
        let bytes = (&raw const (*text).bytes).cast::<u8>();
        str::from_utf8_unchecked(std::slice::from_raw_parts(bytes, (*text).size as usize))
    }
}

fn make_text(text: &str) -> *mut Text {
    // SAFETY: C makes room for this many bytes, and nobody else knows of them yet.
    unsafe {
        let made = cns_new_text(text.len());
        let bytes = (&raw mut (*made).bytes).cast::<u8>();
        std::ptr::copy_nonoverlapping(text.as_ptr(), bytes, text.len());
        made
    }
}

/// The active calls as lines of a report, innermost first.
fn trace() -> Vec<String> {
    // SAFETY: the compiler ends each name with a zero, and none is ever freed.
    let text = |chars: *const c_char| unsafe { CStr::from_ptr(chars) }.to_string_lossy();
    // SAFETY: only one thread runs the program, and it is here. A frame is on the stack as long
    // as its function is active, and those further up are active for even longer.
    let calls = unsafe {
        let frames = std::iter::successors(cns_top.as_ref(), |frame| frame.up.as_ref());
        frames.map(|frame| (&*frame.function, frame.at as usize))
    };
    let calls = calls.filter(|(function, _)| !function.source.is_null());
    call_lines(calls, |(function, at)| {
        // SAFETY: `at` is always one of the places of the function.
        let Place { line, column } = unsafe { *function.places.add(at) };
        let pos = Pos { line, col: column };
        let source = text(function.source);
        format!("{}{}", text(function.name), place(&source, Some(pos)))
    })
}

fn stop(kind: TrapKind) -> ! {
    let mut report = kind.headline();
    for line in trace() {
        report += "\n";
        report += &line;
    }
    report.push('\n');
    // There is nowhere left to report a failure to write to stderr.
    let _ = io::stderr().write_all(report.as_bytes());
    exit(3);
}

/// Runs a program, and gives its exit code.
#[unsafe(no_mangle)]
pub extern "C" fn cns_start(program: extern "C" fn()) -> c_int {
    let run = move || {
        let here = 0u8;
        let top = (&raw const here).cast_mut().cast::<c_char>();
        // SAFETY: the program has not started yet, so nobody else uses this.
        unsafe { cns_limit = top.wrapping_sub(STACK - RESERVE) };
        program();
    };
    let thread = std::thread::Builder::new().stack_size(STACK).spawn(run);
    match thread.map(|thread| thread.join()) {
        Ok(Ok(())) => 0,
        Ok(Err(_)) => 3,
        Err(error) => {
            eprintln!("error: cannot start the program: {error}");
            2
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_overflow() -> ! {
    stop(TrapKind::IntegerOverflow)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_divided_by_zero() -> ! {
    stop(TrapKind::DivideByZero)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_too_deep() -> ! {
    stop(TrapKind::StackOverflow)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_not_an_int() -> ! {
    stop(TrapKind::NotAnInt)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_no_memory() -> ! {
    stop(TrapKind::OutOfMemory)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_no_position(at: i64, size: i64) -> ! {
    let len = size as usize;
    stop(TrapKind::NoSuchPosition { at, len })
}

/// # Safety
/// `condition` has to be a String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_not_true(condition: *const Text) -> ! {
    // SAFETY: the caller promises this.
    let condition = unsafe { str(condition) };
    stop(TrapKind::NotTrue(condition.to_string()))
}

fn print(value: impl Display) {
    match writeln!(io::stdout(), "{value}") {
        Ok(()) => {}
        // The reader went away, as in `./program | head`. Not an error.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => exit(0),
        Err(error) => stop(TrapKind::Output(error)),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_print_int(value: i64) {
    print(value);
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_print_float(value: f64) {
    let mut text = String::new();
    append_float(value, &mut text);
    print(text);
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_print_bool(value: bool) {
    print(value);
}

/// # Safety
/// `value` has to be a String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_print_text(value: *const Text) {
    // SAFETY: the caller promises this.
    print(unsafe { str(value) });
}

/// Joins the text forms of these parts.
///
/// # Safety
/// There have to be `count` parts, and those that are Strings have to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_format(parts: *const Part, count: usize) -> *mut Text {
    thread_local! {
        /// Kept, so that not each String is allocated twice.
        static TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    }
    // SAFETY: the caller promises this.
    let parts = unsafe { std::slice::from_raw_parts(parts, count) };
    let max = Limits::default().max_string;
    TEXT.with_borrow_mut(|text| {
        text.clear();
        for part in parts {
            // SAFETY: `kind` says which of the values is there.
            unsafe {
                match part.kind {
                    Kind::Int => *text += &part.value.int.to_string(),
                    Kind::Float => append_float(part.value.float, text),
                    Kind::Bool => *text += if part.value.bool { "true" } else { "false" },
                    Kind::Text => *text += str(part.value.text),
                }
            }
            if text.len() > max {
                stop(TrapKind::StringTooLong);
            }
        }
        make_text(text)
    })
}

/// The elements of a List.
///
/// # Safety
/// There have to be this many, and nobody else may use them as long as the result is used.
unsafe fn items<'a, T>(items: *mut T, count: usize) -> &'a mut [T] {
    // SAFETY: the caller promises this. Even an empty List has a place for its elements.
    unsafe { std::slice::from_raw_parts_mut(items, count) }
}

/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_sort_ints(list: *mut i64, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable();
}

/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_sort_floats(list: *mut f64, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable_by(|a, b| float_order(*a, *b));
}

/// # Safety
/// As for `items`, and all of them have to be Strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_sort_texts(list: *mut *const Text, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count).sort_unstable_by(|a, b| str(*a).cmp(str(*b))) };
}
