//! What a program in a browser has instead of a system: the functions of its page, which are in `page.html` in `cns-cli`.
//! They have the same names here as those of `cns_system`.
//!
//! No number with 64 bits goes from one side to the other, as old browsers cannot pass these on.

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::Ordering;

use cns_vm::{Clock, TrapKind};

use crate::bare::found;
use crate::{EXIT, begin};

/// A program with one task at a time needs only one allocator, and C already has one.
#[global_allocator]
static MEMORY: OfC = OfC;

struct OfC;

/// What C gives is always aligned like this.
const ALIGNED: usize = 16;

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn realloc(memory: *mut c_void, size: usize) -> *mut c_void;
    fn aligned_alloc(align: usize, size: usize) -> *mut c_void;
    fn free(memory: *mut c_void);
}

// SAFETY: C promises the same for its functions. A size is never 0 here.
unsafe impl GlobalAlloc for OfC {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller promises the rest. C wants a size that fits to the alignment.
        unsafe {
            match layout.align() <= ALIGNED {
                true => malloc(layout.size()).cast(),
                false => aligned_alloc(layout.align(), layout.pad_to_align().size()).cast(),
            }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= ALIGNED {
            // SAFETY: as before.
            return unsafe { calloc(1, layout.size()) }.cast();
        }
        // SAFETY: as before, and there are this many bytes, unless there is no memory.
        unsafe {
            let memory = self.alloc(layout);
            if !memory.is_null() {
                memory.write_bytes(0, layout.size());
            }
            memory
        }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if layout.align() <= ALIGNED {
            // SAFETY: the memory is from C, and nobody uses it any more.
            return unsafe { realloc(memory.cast(), size) }.cast();
        }
        // SAFETY: the caller promises that this size is possible, and that there are the bytes to copy.
        unsafe {
            let new = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !new.is_null() {
                new.copy_from_nonoverlapping(memory, size.min(layout.size()));
                free(memory.cast());
            }
            new
        }
    }

    unsafe fn dealloc(&self, memory: *mut u8, _: Layout) {
        // SAFETY: the memory is from C, and nobody uses it any more.
        unsafe { free(memory.cast()) }
    }
}

#[link(wasm_import_module = "cns")]
unsafe extern "C" {
    #[link_name = "print"]
    fn page_print(text: *const u8, size: usize);
    #[link_name = "say"]
    fn page_say(text: *const u8, size: usize);
    /// How many bytes the value has, or less than 0 if there is none. After that, `page_take` writes them.
    #[link_name = "variable"]
    fn page_variable(name: *const u8, size: usize) -> c_int;
    /// The same for an argument, by its number.
    #[link_name = "argument"]
    safe fn page_argument(number: c_int) -> c_int;
    #[link_name = "take"]
    fn page_take(to: *mut u8);
    /// In milliseconds since the start of 1970.
    #[link_name = "now"]
    safe fn page_now() -> f64;
    /// In milliseconds since some moment before the program started.
    #[link_name = "elapsed"]
    safe fn page_elapsed() -> f64;
    /// Ends all calls of the program, and never calls it again.
    #[link_name = "end"]
    safe fn page_end(code: c_int) -> !;
}

/// Shows a line of the program.
pub fn print(line: &str) {
    // SAFETY: the page only reads these bytes.
    unsafe { page_print(line.as_ptr(), line.len()) }
}

/// Shows what is wrong.
pub fn say(text: &str) {
    // SAFETY: as in `print`.
    unsafe { page_say(text.as_ptr(), text.len()) }
}

/// The text that the page has said this size of.
fn take(size: c_int) -> Option<String> {
    let mut bytes = vec![0; usize::try_from(size).ok()?];
    // SAFETY: there are as many bytes as the page writes.
    unsafe { page_take(bytes.as_mut_ptr()) };
    String::from_utf8(bytes).ok()
}

/// There are none in a browser, but tests have some.
pub fn variable(name: &str) -> Option<String> {
    // SAFETY: as in `print`.
    take(unsafe { page_variable(name.as_ptr(), name.len()) })
}

pub fn arguments() -> Vec<String> {
    (0..)
        .map_while(|number| take(page_argument(number)))
        .collect()
}

pub fn exit(code: i32) -> ! {
    page_end(code)
}

/// # Safety
/// There is nothing to promise. The one of C needs this word.
pub unsafe fn _exit(code: c_int) -> ! {
    page_end(code)
}

/// The clock of the page. If all tasks wait, `cns_next_task` lets the page call the program again later.
pub struct RealClock;

impl RealClock {
    pub fn start() -> Self {
        RealClock
    }
}

impl Clock for RealClock {
    fn now(&self) -> i64 {
        (page_now() * 1000.0) as i64
    }

    fn elapsed(&self) -> i64 {
        (page_elapsed() * 1000.0) as i64
    }

    fn wait_until(&self, _: i64) {
        unreachable!("a program never waits in a page")
    }
}

/// How many microseconds have passed, see `cns_run_tasks`.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_page_time() -> i64 {
    RealClock.elapsed()
}

unsafe extern "C" {
    /// Where the stack of C ends. The linker knows that. The browser has the rest of the calls somewhere else.
    static __stack_low: c_char;
}

/// To be called before the program begins. What the page calls is in the C of the program.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_open_page() {
    // A mistake in here ends the program, and nobody would see which one it was.
    std::panic::set_hook(Box::new(|why| say(&why.to_string())));
    begin((&raw const __stack_low).cast_mut());
}

/// The program is over.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_close_page() -> ! {
    exit(EXIT.load(Ordering::Relaxed).into())
}

/// Only the browser knows how many calls there can be. If there were too many, it ends all of them, and the page calls this.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_had_too_many_calls() {
    found(&TrapKind::StackOverflow)
}
