//! A program that is a library in another one, its host, such as Godot. That one has started before, calls it in its own thread, and
//! goes on if an error ends a call.

use std::any::Any;
use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null;
use std::sync::OnceLock;

use cns_vm::TrapKind;
use cns_vm::text::MakeText;

use crate::objects::{MAX_TEXT, New, Text};
use crate::{Failed, Frame, STARTED, begin, here, leave, or_stop, stop};

/// What the host does for the program.
#[derive(Clone, Copy)]
struct Host {
    /// Shows an error: why, all calls that led to it, and where the innermost one is.
    show: extern "C" fn(
        why: *const c_char,
        calls: *const c_char,
        function: *const c_char,
        source: *const c_char,
        line: u32,
    ),
    /// Shows a line of what the program prints.
    say: extern "C" fn(text: *const c_char, size: usize),
    /// Ends the host as well.
    leave: extern "C" fn(code: c_int) -> !,
}

static HOST: OnceLock<Host> = OnceLock::new();

thread_local! {
    /// Whether somebody who goes on has called what runs in this thread.
    static IS_GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// The host calls this once, in the thread from which all other calls come. The stack of that may grow down to `end`.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_begin_as_guest(
    end: *mut c_char,
    show: extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, u32),
    say: extern "C" fn(*const c_char, usize),
    leave: extern "C" fn(c_int) -> !,
) {
    if HOST.set(Host { show, say, leave }).is_ok() {
        begin(end);
    }
}

/// Calls a function of the program. Gives true if an error has ended it, which was shown then.
///
/// # Safety
/// This has to be in the thread where the program has begun, and `run` has to be right for `with`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_guards(
    run: extern "C-unwind" fn(*mut c_void),
    with: *mut c_void,
) -> bool {
    // A function that is already active can have called somebody who calls this. Its frames are not ours.
    let (top, in_c) = (here().top, here().in_c);
    here().top = null();
    here().in_c = 0;
    let before = IS_GUARDED.replace(true);
    let result = catch_unwind(AssertUnwindSafe(|| run(with)));
    IS_GUARDED.set(before);
    here().top = top;
    here().in_c = in_c;
    result.is_err_and(|why: Box<dyn Any + Send>| Failed::is(&*why) || leave(3))
}

pub fn is_guarded() -> bool {
    IS_GUARDED.get()
}

/// Shows an error in a call by the host.
///
/// # Safety
/// `top` has to be a frame of a call that is still active, or nothing.
pub unsafe fn show(kind: &TrapKind, lines: &[String], top: *const Frame) {
    let text = |text: String| CString::new(text.replace('\0', " ")).expect("there is no zero left");
    let (why, calls) = (text(kind.headline()), text(lines.join("\n")));
    // SAFETY: the caller promises that this one is active, and so are those further up. All of them belong to this task.
    let mut frames = unsafe { std::iter::successors(top.as_ref(), |frame| frame.up.as_ref()) };
    // SAFETY: a frame always has a function, and `at` is one of its places.
    let place = frames.find_map(|frame| unsafe {
        let function = &*frame.function;
        let place = || function.places.add((frame.at & !STARTED) as usize).read();
        (!function.source.is_null()).then(|| (function.name, function.source, place().line))
    });
    let nowhere: &CStr = c"";
    let (name, source, line) = place.unwrap_or((nowhere.as_ptr(), nowhere.as_ptr(), 0));
    let host = HOST
        .get()
        .expect("a guarded call comes after the beginning");
    (host.show)(why.as_ptr(), calls.as_ptr(), name, source, line);
}

/// Whether the program is a guest.
pub fn has_host() -> bool {
    HOST.get().is_some()
}

/// Ends the host as well, if there is one. This is for errors that no call can end.
pub fn end_host(code: i32) {
    if let Some(host) = HOST.get() {
        (host.leave)(code);
    }
}

/// Shows a line that the program prints.
pub fn say(line: &str) {
    let host = HOST
        .get()
        .expect("the caller has looked whether there is one");
    (host.say)(line.as_ptr().cast(), line.len());
}

/// A String out of what the host has. It may have characters that are no right UTF-8.
///
/// # Safety
/// There have to be this many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_text_of_host(bytes: *const u8, size: usize) -> *mut Text {
    if size > MAX_TEXT {
        stop(TrapKind::StringTooLong);
    }
    // SAFETY: the caller promises this.
    let text = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes, size) });
    or_stop(New.copy(&text))
}

/// An object of Godot is not there any more. This gets the name of its class.
///
/// # Safety
/// That has to be a text with a zero at its end.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_gone(class: *const c_char) -> ! {
    // SAFETY: the caller promises this.
    let class = unsafe { CStr::from_ptr(class) };
    stop(TrapKind::Gone(class.to_string_lossy().into_owned()))
}

/// Godot does not have a class, or a function in it if that is not 0.
///
/// # Safety
/// As for `cns_gone`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_not_in_godot(class: *const c_char, name: *const c_char) -> ! {
    // SAFETY: the caller promises this.
    let text = |text| unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let name = match name.is_null() {
        true => text(class).into_owned(),
        false => format!("{}.{}", text(class), text(name)),
    };
    stop(TrapKind::NotInGodot(name))
}

/// Godot could not call a function by its name. This gets the function that should do that, and the reason.
///
/// # Safety
/// As for `cns_gone`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_not_called(
    class: *const c_char,
    name: *const c_char,
    why: *const c_char,
) -> ! {
    // SAFETY: the caller promises this.
    let text = |text| unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let (class, name, why) = (text(class), text(name), text(why));
    stop(TrapKind::NotCalled(format!(
        "`{class}.{name}` could not do this, as {why}"
    )))
}
