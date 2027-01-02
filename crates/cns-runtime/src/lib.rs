//! What native programs need besides the C that the compiler makes. It is linked into each of
//! them, and `cns.h` declares it.
//!
//! This is the only crate with `unsafe`. The functions here trust the C to keep to what
//! `cns.h` says, as nothing can check that. The C comes from the compiler, and never from
//! somebody else.

// A program in a browser needs less of this.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

mod bare;
mod bytes;
mod calendar;
mod clock;
mod decimals;
mod floats;
mod input;
mod json;
mod objects;
mod tasks;
mod text;
mod urls;

// A program in a browser has none of these.
#[cfg(not(target_arch = "wasm32"))]
mod files;
#[cfg(not(target_arch = "wasm32"))]
mod guest;
#[cfg(not(target_arch = "wasm32"))]
mod http;
#[cfg(not(target_arch = "wasm32"))]
mod sql;
#[cfg(not(target_arch = "wasm32"))]
mod threads;

// And it has a page instead of a system.
#[cfg(not(target_arch = "wasm32"))]
use cns_system as system;
#[cfg(target_arch = "wasm32")]
#[path = "page.rs"]
mod system;

use std::any::Any;
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int};
use std::fmt::Display;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::mem::ManuallyDrop;
use std::panic::resume_unwind;
#[cfg(not(any(target_arch = "wasm32", windows)))]
use std::process::exit;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::thread::{self, ThreadId};

use cns_bytecode::whole::Wrong;
use cns_bytecode::{Decimal, Whole};
use cns_vm::bytes::MakeBytes;
use cns_vm::decimal::compare;
use cns_vm::text::MakeText;
use cns_vm::{Exit, Pos, TrapKind, answering, append_float, call_lines, float_order, place};

use crate::objects::{MAX_TEXT, New, Str, Text, for_c};
use crate::system::say;
#[cfg(target_arch = "wasm32")]
use crate::system::{_exit, exit};
use crate::tasks::WorksFor;

/// How much memory the calls of a program can take up. Only what is used counts.
#[cfg(not(target_arch = "wasm32"))]
const STACK: usize = 256 << 20;

/// How much comes after that for C which others have written, see `cns_call_for_java`. This is CNS_STACK_FOR_C.
#[cfg(not(target_arch = "wasm32"))]
const STACK_FOR_C: usize = 8 << 20;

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

/// What `cns.h` calls `cns_here`.
#[repr(C)]
pub struct Here {
    top: *const Frame,
    limit: *mut c_char,
    turn: i64,
    stopping: bool,
    _leaves_some: bool,
    _pauses: bool,
    _comes_back: bool,
    /// How many functions of others in C are active.
    in_c: c_int,
}

/// What belongs to the task that runs in this thread. It has to be one of the program.
fn here<'a>() -> &'a mut Here {
    // SAFETY: C has one for each task, and only the task that runs uses it. Nobody here keeps this while something else
    // of the program runs.
    unsafe { &mut *cns_mine() }
}

/// If this is in `at`, the calls before it are those of a task that was started there.
const STARTED: u32 = 1 << 31;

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

/// What a function of the language gives, unless it stops the program, or only a request.
fn or_stop<T>(result: Result<T, TrapKind>) -> T {
    result.unwrap_or_else(|kind| stop(kind))
}

/// Something to put into a String.
#[repr(C)]
pub struct Part {
    kind: Kind,
    value: Value,
}

unsafe extern "C-unwind" {
    fn cns_mine() -> *mut Here;
    /// The program begins in this thread, which has a stack down to this address.
    fn cns_begins(limit: *mut c_char, end: *mut c_char);
    static mut cns_secret: [u64; 2];
    /// Ends the program at once.
    #[cfg(not(target_arch = "wasm32"))]
    fn _exit(code: c_int) -> !;
}

/// What the hashes of Strings depend on, which is different in each run. So nobody can choose
/// Strings that all have the same one.
static HASHES: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// The active calls from this one on as lines of a report, innermost first. After those of a task
/// come the ones that led to it, if this is `whole`.
///
/// # Safety
/// This has to be a frame of a call that is still active, or nothing. If it is `whole`, nobody may have stopped the task.
unsafe fn trace(top: *const Frame, whole: bool) -> Vec<String> {
    // SAFETY: the compiler ends each name with a zero, and none is ever freed.
    let text = |chars: *const c_char| unsafe { CStr::from_ptr(chars) }.to_string_lossy();
    // SAFETY: a frame is on the stack as long as its function is active, and those further up are
    // active for even longer. So is the function that started a task, until that is stopped.
    let calls = unsafe {
        let above = |frame: &&Frame| match whole || frame.at & STARTED == 0 {
            true => frame.up.as_ref(),
            false => None,
        };
        let frames = std::iter::successors(top.as_ref(), above);
        frames.map(|frame| (&*frame.function, frame.at))
    };
    // Calls inside of the standard library are left out, but not that a task was started there.
    let mut started = false;
    let calls = calls.filter_map(|(function, at)| {
        started |= at & STARTED != 0;
        let is_shown = !function.source.is_null();
        is_shown.then(|| (function, at & !STARTED, std::mem::take(&mut started)))
    });
    call_lines(calls, |(function, at, started)| {
        // SAFETY: `at` is always one of the places of the function.
        let Place { line, column } = unsafe { *function.places.add(at as usize) };
        let pos = Pos { line, col: column };
        let source = text(function.source);
        let from = if started { "a task from " } else { "" };
        format!("{from}{}{}", text(function.name), place(&source, Some(pos)))
    })
}

/// What the calls of a task end with if only its request is over because of an error.
pub struct Failed;

impl Failed {
    pub fn is(why: &(dyn Any + Send)) -> bool {
        why.is::<Failed>()
    }
}

/// The program is about to end, or somebody else is already doing that. Then this never returns, as only the first error
/// counts, and nothing may be printed after it.
fn be_last() {
    static LAST: OnceLock<ThreadId> = OnceLock::new();
    if !tasks::are_shared() {
        return;
    }
    let me = thread::current().id();
    // This thread can come here again, if showing the error leads to another one.
    if *LAST.get_or_init(|| me) != me {
        tasks::leave_to_others();
        loop {
            thread::park();
        }
    }
    std::mem::forget(io::stdout().lock());
}

/// Stops the program because of an error, or only the request that the current task answers. Then
/// this unwinds the stack. No table of tasks or objects may be in use, as this needs it.
fn stop(kind: TrapKind) -> ! {
    // The other tasks would fail with the same.
    let is_for_all = matches!(
        kind,
        TrapKind::Stuck | TrapKind::BudgetSpent | TrapKind::Output(_)
    );
    // C does not know how to end its calls.
    let is_in_c = here().in_c != 0;
    // While this has the lock, no other thread can stop the task. So those that have led to it are still there.
    let lock = tasks::Lock::take();
    let works_for = tasks::works_for();
    let is_stopped = matches!(works_for, WorksFor::Nobody);
    if is_stopped && !is_in_c {
        // Whoever stopped it was first, so this has never happened.
        drop(lock);
        fail()
    }
    // SAFETY: C keeps this up to date.
    let mut lines = unsafe { trace(here().top, !is_stopped) };
    #[cfg(not(target_arch = "wasm32"))]
    if guest::is_guarded() && !is_in_c {
        drop(lock);
        // SAFETY: as for `trace`.
        unsafe { guest::show(&kind, &lines, here().top) };
        fail()
    }
    let request = match works_for {
        WorksFor::Request(request) => Some(request),
        WorksFor::Program | WorksFor::Nobody => None,
    };
    let goes_on = request.is_some() && !is_for_all && !is_in_c && clock::goes_on();
    // Of several that work for a request, only the first one is reported.
    let is_first = !goes_on || tasks::fails_first();
    drop(lock);
    if !is_first {
        fail()
    }
    if !goes_on {
        be_last();
    }
    lines.extend(request.map(|request| answering(&request, goes_on)));
    report(&kind, lines);
    if goes_on {
        fail()
    }
    leave(3)
}

/// Ends the calls of the current task. The rest is up to C, see `cns_fails`.
fn fail() -> ! {
    // C can have the lock, and does not go on where it has it.
    tasks::leave_to_others();
    resume_unwind(Box::new(Failed))
}

/// Says why something was stopped.
fn report(kind: &TrapKind, lines: Vec<String>) {
    let mut report = kind.headline();
    for line in lines {
        report += "\n";
        report += &line;
    }
    say(&report);
    bare::show(&report);
}

/// Ends the program in the way of C, so that is also written which C has not written yet. On other systems, the function of Rust
/// does that too.
#[cfg(windows)]
fn exit(code: c_int) -> ! {
    unsafe extern "C" {
        #[link_name = "exit"]
        safe fn exit_as_in_c(code: c_int) -> !;
    }
    exit_as_in_c(code)
}

/// Ends the program. The responses that it has already given still go out.
fn leave(code: i32) -> ! {
    tasks::close();
    #[cfg(not(target_arch = "wasm32"))]
    guest::end_host(code);
    exit(code)
}

/// What the program gives to whoever has started it, unless it is stopped.
static EXIT: AtomicU8 = AtomicU8::new(0);

for_c! {
    fn cns_exit(code: i64) {
        let (code, _) = or_stop(Exit::with(code)).parts();
        EXIT.store(code, Ordering::Relaxed);
    }

    fn cns_exit_with_error(why: Str) {
        let (code, line) = Exit::Error(why.str().to_string()).parts();
        let line = line.unwrap_or_default();
        say(&line);
        bare::show(&line);
        EXIT.store(code, Ordering::Relaxed);
    }
}

/// The program begins in this thread, whose stack goes on down to this address.
fn begin(end: *mut c_char) {
    // SAFETY: the program has not started yet, so nobody else uses these.
    unsafe {
        cns_begins(end.wrapping_add(RESERVE), end);
        // Every multiple of 2 would lose a bit.
        cns_secret = [HASHES.hash_one(1), HASHES.hash_one(2) | 1];
    }
}

/// Runs a program, and gives its exit code.
#[cfg(not(target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_start(program: extern "C-unwind" fn()) -> c_int {
    let run = move || {
        let here = 0u8;
        let top = (&raw const here).cast_mut().cast::<c_char>();
        begin(top.wrapping_sub(STACK));
        program();
    };
    let size = STACK + STACK_FOR_C;
    let thread = std::thread::Builder::new().stack_size(size).spawn(run);
    match thread.map(|thread| thread.join()) {
        Ok(Ok(())) => EXIT.load(Ordering::Relaxed).into(),
        Ok(Err(_)) => 3,
        Err(error) => {
            eprintln!("error: cannot start the program: {error}");
            2
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_overflow() -> ! {
    stop(TrapKind::IntegerOverflow)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_divided_by_zero() -> ! {
    stop(TrapKind::DivideByZero)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_too_deep() -> ! {
    stop(TrapKind::StackOverflow)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_not_an_int() -> ! {
    stop(TrapKind::NotAnInt)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_nothing_from_c() -> ! {
    stop(TrapKind::NothingFromC)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_zero_in_text() -> ! {
    stop(TrapKind::ZeroInText)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_waits_in_c() -> ! {
    stop(TrapKind::WaitsInC)
}

/// Stops the program while its own thread still runs. So nothing of it can be used here.
///
/// # Safety
/// `function` has to be a text with a zero at its end.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_other_thread(function: *const c_char) -> ! {
    // SAFETY: the caller promises this.
    let name = unsafe { CStr::from_ptr(function) };
    let name = name.to_string_lossy().into_owned();
    report(&TrapKind::OtherThread(name), Vec::new());
    // SAFETY: this can be called at any time.
    unsafe { _exit(3) }
}

/// A copy of a text that C has.
///
/// # Safety
/// It has to have a zero at its end.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_text_from_c(text: *const c_char) -> *mut Text {
    // SAFETY: the caller promises this.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    if text.len() > MAX_TEXT {
        stop(TrapKind::StringTooLong);
    }
    or_stop(New.copy(&text))
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_address(is_zero: bool) -> ! {
    stop(TrapKind::NoAddress { is_zero })
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_count(count: i64) -> ! {
    stop(TrapKind::NoSuchCount { count })
}

/// A copy of raw memory.
///
/// # Safety
/// The program promises with `unsafe` that this many bytes are there.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_load_bytes(from: i64, count: i64) -> *mut Text {
    let size = match usize::try_from(count) {
        Ok(size) if size > MAX_TEXT => stop(TrapKind::BytesTooLong),
        Ok(0) => return or_stop(New.bytes(&[])),
        Ok(size) => size,
        Err(_) => stop(TrapKind::NoSuchCount { count }),
    };
    let start = std::ptr::with_exposed_provenance::<u8>(from as usize);
    // SAFETY: the caller promises this.
    or_stop(New.bytes(&[unsafe { std::slice::from_raw_parts(start, size) }]))
}

/// The type with this number.
fn whole(id: i64) -> Whole {
    Whole::ALL[id as usize]
}

/// The result of a calculation does not fit into this type.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_does_not_fit(id: i64) -> ! {
    stop(Wrong::Result(whole(id)).into())
}

/// A number is none of this type.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_is_none(id: i64) -> ! {
    stop(Wrong::Number(whole(id)).into())
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_not_moved(by: i64, id: i64) -> ! {
    let of = whole(id);
    stop(Wrong::Moved { by, of }.into())
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_memory() -> ! {
    stop(TrapKind::OutOfMemory)
}

/// The system has no memory left, or gives none. That can be in the middle of a change.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_memory_at_all() -> ! {
    be_last();
    let lock = tasks::Lock::take();
    // SAFETY: as in `stop`.
    let lines = unsafe { trace(here().top, !tasks::is_stopped()) };
    drop(lock);
    report(&TrapKind::OutOfMemory, lines);
    leave(3)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_position(at: i64, size: i64) -> ! {
    let len = size as usize;
    stop(TrapKind::NoSuchPosition { at, len })
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_byte(at: i64, size: i64) -> ! {
    let len = size as usize;
    stop(TrapKind::NoSuchByte { at, len })
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_key() -> ! {
    stop(TrapKind::NoSuchKey)
}

/// # Safety
/// `condition` has to be a String.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_not_true(condition: *const Text) -> ! {
    // SAFETY: the caller promises this.
    let condition = unsafe { Str::new(condition) };
    stop(TrapKind::NotTrue(condition.str().to_string()))
}

#[cfg(target_arch = "wasm32")]
fn print(value: impl Display) {
    system::print(&value.to_string());
}

#[cfg(not(target_arch = "wasm32"))]
fn print(value: impl Display) {
    use std::io::Write;

    if guest::has_host() {
        return guest::say(&value.to_string());
    }
    match writeln!(io::stdout(), "{value}") {
        Ok(()) => {}
        // The reader went away, as in `./program | head`. Not an error.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
            be_last();
            leave(0)
        }
        Err(error) => stop(TrapKind::Output(error)),
    }
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_print_int(value: i64) {
    print(value);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_print_float(value: f64) {
    let mut text = String::new();
    append_float(value, &mut text);
    print(text);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_print_bool(value: bool) {
    print(value);
}

/// # Safety
/// `value` has to be a String.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_print_text(value: *const Text) {
    // SAFETY: the caller promises this.
    print(unsafe { Str::new(value) }.str());
}

/// Joins the text forms of these parts.
///
/// # Safety
/// There have to be `count` parts, and those that are Strings have to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_format(parts: *const Part, count: usize) -> *mut Text {
    thread_local! {
        /// Kept, so that not each String is allocated twice. While somebody uses it, there is an empty one here, as
        /// an error can call a function that shows it. Nobody frees it: a thread that still has to do so at its end would
        /// keep this library in memory, if it is one in another program.
        static TEXT: RefCell<ManuallyDrop<String>> =
            const { RefCell::new(ManuallyDrop::new(String::new())) };
    }
    // SAFETY: the caller promises this.
    let parts = unsafe { std::slice::from_raw_parts(parts, count) };
    let mut text = ManuallyDrop::into_inner(TEXT.take());
    text.clear();
    for part in parts {
        // SAFETY: `kind` says which of the values is there.
        unsafe {
            match part.kind {
                Kind::Int => text += &part.value.int.to_string(),
                Kind::Float => append_float(part.value.float, &mut text),
                Kind::Bool => text += if part.value.bool { "true" } else { "false" },
                Kind::Text => text += Str::new(part.value.text).str(),
            }
        }
        if text.len() > MAX_TEXT {
            stop(TrapKind::StringTooLong);
        }
    }
    let made = or_stop(New.copy(&text));
    TEXT.set(ManuallyDrop::new(text));
    made
}

/// What Maps have as the hash of a String.
fn hash(text: &str) -> u32 {
    HASHES.hash_one(text) as u32
}

/// # Safety
/// `text` has to be a String.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_hash_text(text: *const Text) -> u32 {
    // SAFETY: the caller promises this.
    hash(unsafe { Str::new(text) }.str())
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
pub unsafe extern "C-unwind" fn cns_sort_ints(list: *mut i64, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable();
}

/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_sort_uints(list: *mut u64, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable();
}

/// Small numbers take less memory in a List, so each type of them needs a function. `build.rs` of `cns-cli` looks for
/// `fn` and the name.
macro_rules! sort_small {
    ($(fn $name:ident($ty:ty);)*) => { $(
        /// # Safety
        /// As for `items`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C-unwind" fn $name(list: *mut $ty, count: usize) {
            // SAFETY: the caller promises this.
            unsafe { items(list, count) }.sort_unstable();
        }
    )* };
}

sort_small! {
    fn cns_sort_int8s(i8);
    fn cns_sort_int16s(i16);
    fn cns_sort_int32s(i32);
    fn cns_sort_uint8s(u8);
    fn cns_sort_uint16s(u16);
    fn cns_sort_uint32s(u32);
}

/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_sort_float32s(list: *mut f32, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable_by(|a, b| float_order((*a).into(), (*b).into()));
}

/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_sort_floats(list: *mut f64, count: usize) {
    // SAFETY: the caller promises this.
    unsafe { items(list, count) }.sort_unstable_by(|a, b| float_order(*a, *b));
}

/// # Safety
/// As for `items`, and all of them have to be Strings.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_sort_texts(list: *mut *const Text, count: usize) {
    // SAFETY: the caller promises this.
    unsafe {
        items(list, count).sort_unstable_by(|a, b| Str::new(*a).str().cmp(Str::new(*b).str()))
    };
}

/// Two Ints for each. Equal ones can be told apart, like 1.0 and 1.00, and keep their order.
///
/// # Safety
/// As for `items`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_sort_decimals(list: *mut [i64; 2], count: usize) {
    // SAFETY: the caller promises this.
    let decimals = unsafe { items(list, count) };
    decimals.sort_by(|a, b| compare(Decimal::from_words(*a), Decimal::from_words(*b)));
}
