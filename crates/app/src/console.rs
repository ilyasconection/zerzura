//! The program has no console of its own, so none flashes when it is started from the desktop. When it was started
//! from a terminal, it writes there.

use std::io::IsTerminal;

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, OPEN_EXISTING,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, FreeConsole, GetStdHandle, STD_OUTPUT_HANDLE, WriteConsoleW};
use windows::core::{Owned, w};

/// `false` when nobody would see it.
pub fn say(text: &str) -> bool {
    let is_redirected = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }
        .is_ok_and(|output: HANDLE| !output.is_invalid() && matches!(unsafe { GetFileType(output) }, FILE_TYPE_DISK | FILE_TYPE_PIPE));
    if is_redirected || std::io::stdout().is_terminal() {
        println!("{text}");
        return true;
    }
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return false;
        }
        let wrote = write(text);
        // Closing the terminal would end this program too, also in the middle of an installation.
        let _ = FreeConsole();
        wrote
    }
}

fn write(text: &str) -> bool {
    // The shell shows its prompt without waiting for programs like this one, so this starts on a line of its own.
    let text: Vec<u16> = format!("\n{text}\n").replace('\n', "\r\n").encode_utf16().collect();
    unsafe {
        let access = (GENERIC_READ | GENERIC_WRITE).0;
        let console = CreateFileW(w!("CONOUT$"), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None);
        let Ok(console) = console.map(|console| Owned::new(console)) else { return false };
        text.chunks(8000).all(|part| WriteConsoleW(*console, part, None, None).is_ok())
    }
}
