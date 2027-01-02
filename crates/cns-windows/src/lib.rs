//! What only Windows has, and neither Rust nor a package that we use has a safe function for. On other systems, this is empty.

#![cfg(windows)]

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{STATUS_CONTROL_C_EXIT, TRUE};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
    GetStdHandle, STD_ERROR_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessAffinityMask, SetProcessAffinityMask,
};
use windows_sys::core::BOOL;

/// Who wants to know that the program should end.
type Listener = Box<dyn Fn(u32) + Send>;
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

fn listener() -> MutexGuard<'static, Option<Listener>> {
    LISTENER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Calls this from now on when somebody wants the program to end, and no one else any more. That can be with Ctrl-C or Ctrl-Break,
/// by closing the console, or by leaving Windows. Without this, each of them ends the program at once. It gets the number
/// that Windows has for that.
pub fn when_asked_to_end(tell: impl Fn(u32) + Send + 'static) -> io::Result<()> {
    if listener().replace(Box::new(tell)).is_some() {
        return Ok(());
    }
    // SAFETY: this function is there as long as the program is, and can be called at any time.
    match unsafe { SetConsoleCtrlHandler(Some(asked_to_end), TRUE) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Windows calls this in a new thread each time.
unsafe extern "system" fn asked_to_end(how: u32) -> BOOL {
    if let Some(tell) = &*listener() {
        tell(how);
    }
    if ![CTRL_C_EVENT, CTRL_BREAK_EVENT].contains(&how) {
        // Windows ends the program as soon as this returns, or after some seconds. Until then, the program can end in order.
        loop {
            thread::park();
        }
    }
    TRUE
}

/// What a program gives to whoever has started it if Ctrl-C has ended it.
pub const ENDED_FROM_OUTSIDE: i32 = STATUS_CONTROL_C_EXIT;

/// How many cores this program may use. Rust counts all that the computer has, also if whoever has started the program only gives it
/// some of them. If the program is in several groups of cores, which only very large computers have, nobody knows.
pub fn cores() -> Option<usize> {
    given_cores().map(|given| given.count_ones() as usize)
}

/// Each bit is a core that this program may use.
fn given_cores() -> Option<usize> {
    let (mut given, mut all) = (0, 0);
    // SAFETY: both numbers are there to write to, and what stands for this process needs no closing.
    let found =
        unsafe { GetProcessAffinityMask(GetCurrentProcess(), &raw mut given, &raw mut all) };
    (found != 0 && given != 0).then_some(given)
}

fn give_cores(cores: usize) -> io::Result<()> {
    // SAFETY: what stands for this process needs no closing, and Windows looks itself whether there are such cores.
    match unsafe { SetProcessAffinityMask(GetCurrentProcess(), cores) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// For tests: as long as `start` runs, this program only has one of its cores. What it starts in that time keeps this core, as with
/// `taskset` on Linux. After the last core, the first one is next.
pub fn on_one_core<T>(core: usize, start: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    // Two at the same time would take the one core of the other for all that there are.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let all = given_cores().ok_or_else(io::Error::last_os_error)?;
    let each = (0..usize::BITS).map(|bit| 1 << bit);
    let each = each.filter(|one| all & one != 0);
    let nth = core % all.count_ones() as usize;
    give_cores(each.clone().nth(nth).unwrap_or(all))?;
    let started = start();
    give_cores(all)?;
    started
}

/// As long as this is there, whoever waits for a time goes on a millisecond too late at most. Otherwise, it can be 16, as Windows
/// only looks that often whose time has come. That saves power, so this should never be there for long.
pub struct OnTime(());

impl OnTime {
    /// For a wait that takes so long. If that is much more than these 16, nothing has to change.
    pub fn for_wait(time: Duration) -> Option<Self> {
        let is_short = (1..100).contains(&time.as_micros().div_ceil(1_000));
        // SAFETY: this can be called at any time, and `drop` takes it back.
        (is_short && unsafe { timeBeginPeriod(1) } == 0).then_some(OnTime(()))
    }
}

impl Drop for OnTime {
    fn drop(&mut self) {
        // SAFETY: this belongs to the call in `for_wait`, which has worked.
        unsafe { timeEndPeriod(1) };
    }
}

/// Whether the console shows colors. Older ones only do that if a program asks for it. Others, such as the one that comes with Git, are no
/// console for Windows, and always do.
pub fn shows_colors() -> bool {
    let mut mode = 0;
    // SAFETY: this can be called at any time, and what it gives needs no closing.
    let output = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    // SAFETY: if there is no console, this only says so. The number is there to write to.
    if unsafe { GetConsoleMode(output, &raw mut mode) } == 0 {
        return true;
    }
    // SAFETY: as above, and the other settings stay as they are.
    unsafe { SetConsoleMode(output, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0 }
}

/// Which file this is, whatever its name is: the number of its disk and its own. Some disks have none.
pub fn file_id(file: &File) -> Option<(u64, u128)> {
    let mut id = FILE_ID_INFO::default();
    let size = size_of_val(&id) as u32;
    // SAFETY: the file is open, and `id` has the form and the size that belong to `FileIdInfo`.
    let found = unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo, (&raw mut id).cast(), size)
    };
    let number = u128::from_le_bytes(id.FileId.Identifier);
    (found != 0).then_some((id.VolumeSerialNumber, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_can_have_one_core() {
        let all = given_cores().unwrap();
        // The last one is the first one again.
        let count = all.count_ones() as usize;
        let given: Vec<usize> = (0..=count)
            .map(|core| on_one_core(core, || Ok(given_cores().unwrap())).unwrap())
            .collect();
        assert!(given.iter().all(|one| one.count_ones() == 1));
        assert_eq!(given[..count].iter().sum::<usize>(), all);
        assert_eq!(given[0], given[count]);
        // All are back, also if nothing could be started.
        let failed: io::Result<()> = on_one_core(0, || Err(io::ErrorKind::NotFound.into()));
        assert!(failed.is_err());
        assert_eq!(given_cores(), Some(all));
    }
}
