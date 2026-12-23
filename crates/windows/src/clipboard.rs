use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY};
use windows::Win32::UI::Shell::CFSTR_PREFERREDDROPEFFECT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Owned, w};
use zerzura_core::platform::Clipboard;
use zerzura_core::{Error, ErrorKind, Result};

use crate::{Desktop, refused, rules};

const TEXT: u32 = CF_UNICODETEXT.0 as u32;
const FILES: u32 = CF_HDROP.0 as u32;

impl Clipboard for Desktop {
    fn clipboard_text(&self) -> Result<Option<String>> {
        let _open = Open::new()?;
        unsafe {
            if IsClipboardFormatAvailable(TEXT).is_err() {
                return Ok(None);
            }
            // Belongs to the clipboard, so it is not freed here.
            let memory = HGLOBAL(GetClipboardData(TEXT).map_err(|error| refused("The clipboard text could not be read.", error))?.0);
            let start = GlobalLock(memory).cast::<u16>();
            if start.is_null() {
                return Err(refused("The clipboard text could not be read.", windows::core::Error::from_thread()));
            }
            let text = crate::apps::text(std::slice::from_raw_parts(start, GlobalSize(memory) / 2));
            let _ = GlobalUnlock(memory);
            Ok(Some(rules::plain_lines(&text)))
        }
    }

    fn set_clipboard_text(&self, text: &str) -> Result<()> {
        if text.contains('\0') {
            let message = "The text has a zero character, and everything after it would be lost. The clipboard was not changed.";
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        let units: Vec<u8> = rules::windows_lines(text).encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        replace(vec![(TEXT, memory(&units)?)])
    }

    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()> {
        if files.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "No files were given. The clipboard was not changed."));
        }
        let mut paths = Vec::with_capacity(files.len());
        for file in files {
            let known = file.is_absolute() && file.symlink_metadata().is_ok();
            // Also turns forward slashes around. A path that is not valid Unicode cannot be passed on.
            let path = known.then(|| std::path::absolute(file).ok()).flatten().and_then(|path| path.to_str().map(rules::everyday_path));
            let Some(path) = path else {
                let message = format!("{} does not exist or is not a full path. The clipboard was not changed.", file.display());
                return Err(Error::new(ErrorKind::NotFound, message));
            };
            paths.push(path);
        }
        // Without this, some apps move the files away when pasting.
        let copy = unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) };
        if copy == 0 {
            return Err(refused("The clipboard was not changed.", windows::core::Error::from_thread()));
        }
        replace(vec![(FILES, memory(&rules::file_list(&paths))?), (copy, memory(&DROPEFFECT_COPY.0.to_le_bytes())?)])
    }

    fn clear_clipboard(&self) -> Result<()> {
        replace(Vec::new())
    }
}

/// The clipboard, closed again when dropped.
struct Open {
    owner: HWND,
}

impl Open {
    /// Clipboard managers and remote desktops keep it open for a moment after every change.
    fn new() -> Result<Self> {
        let failed = |error| refused("The clipboard was not touched.", error);
        // Windows wants an owner for what is put on the clipboard. This kind of window is never shown.
        let owner = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)
        }
        .map_err(failed)?;
        let started = Instant::now();
        loop {
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self { owner }),
                Err(_) if started.elapsed() < Duration::from_secs(1) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => {
                    let _ = unsafe { DestroyWindow(owner) };
                    let message = "Another program keeps the clipboard busy. It was not read or changed. Try again in a moment.";
                    return Err(Error::new(ErrorKind::Timeout, message));
                }
            }
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
            let _ = DestroyWindow(self.owner);
        }
    }
}

fn memory(bytes: &[u8]) -> Result<Owned<HGLOBAL>> {
    let failed = |error| refused("There is not enough memory. The clipboard was not changed.", error);
    unsafe {
        let memory = Owned::new(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(failed)?);
        let start = GlobalLock(*memory).cast::<u8>();
        if start.is_null() {
            return Err(failed(windows::core::Error::from_thread()));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
        let _ = GlobalUnlock(*memory);
        Ok(memory)
    }
}

fn replace(contents: Vec<(u32, Owned<HGLOBAL>)>) -> Result<()> {
    let _open = Open::new()?;
    unsafe { EmptyClipboard() }.map_err(|error| refused("The clipboard was not changed.", error))?;
    for (format, memory) in contents {
        unsafe { SetClipboardData(format, Some(HANDLE(memory.0))) }
            .map_err(|error| refused("The clipboard was emptied, but the new content did not get in.", error))?;
        // From here on it belongs to the clipboard.
        std::mem::forget(memory);
    }
    Ok(())
}
