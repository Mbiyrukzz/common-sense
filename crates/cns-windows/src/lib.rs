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
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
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
    let (mut given, mut all) = (0, 0);
    // SAFETY: both numbers are there to write to, and what stands for this process needs no closing.
    let found =
        unsafe { GetProcessAffinityMask(GetCurrentProcess(), &raw mut given, &raw mut all) };
    (found != 0 && given != 0).then_some(given.count_ones() as usize)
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
