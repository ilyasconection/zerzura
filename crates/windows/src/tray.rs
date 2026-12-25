//! The icon next to the clock. It shows the mode, and its menu changes it.
//!
//! For the mode, the menu only starts `zerzura mode safe` or `zerzura mode bypass`, because the server is off while it changes.
//! For Bypass that program asks the user first. Whether the user is asked while using the computer changes at once.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};
use zerzura_core::admin;
use zerzura_core::install::Setup;
use zerzura_core::mode::Mode;
use zerzura_core::session::Hub;
use zerzura_core::strings::Strings;

use crate::install::{is_the_installed_server, start_with_usual_rights};
use crate::sign::{safely, sent_by_us};

/// The space or enter key on the icon.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const CALLED: u32 = WM_APP;
const ICON: u32 = 1;
const AGAIN: usize = 1;
/// The taskbar can be too busy, for example right after the user signed in.
const PAUSE: u32 = 3000;
const PATIENCE: Duration = Duration::from_secs(1);

pub struct Tray {
    window: isize,
    ended: Receiver<()>,
}

impl Tray {
    /// Only for the server that is installed: the choice would not count for any other one. Without the icon everything
    /// else still works, so nothing is said when it cannot be shown.
    pub fn new(setup: &Setup, settings: &Path, mode: Mode, language: &str, hub: Weak<Hub>) -> Option<Self> {
        if !is_the_installed_server(setup, settings) {
            return None;
        }
        let (program, strings) = (setup.program(), Strings::of(language));
        let (ready, window) = channel();
        let (end, ended) = channel();
        thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                admin::usual_from_here_on();
                let _end = end;
                if let Ok(icon) = Icon::new(program, strings, mode, hub) {
                    let _ = ready.send(icon.window.0 as isize);
                    live(icon);
                }
            })
            .ok()?;
        Some(Self { window: window.recv().ok()?, ended })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = unsafe { PostMessageW(Some(HWND(self.window as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        let _ = self.ended.recv_timeout(PATIENCE);
    }
}

struct Icon {
    program: PathBuf,
    strings: &'static Strings,
    mode: Mode,
    hub: Weak<Hub>,
    window: HWND,
    taskbar_created: u32,
}

thread_local! {
    static SHOWN: Cell<Option<&'static Icon>> = const { Cell::new(None) };
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    safely(window, message, w, l, || SHOWN.get()?.message(message, w, l))
}

/// The menu takes its input from the queue itself, so what Zerzura clicked or typed is held back here.
unsafe extern "system" fn in_menu(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == MSGF_MENU as i32 && sent_by_us(unsafe { &*(l.0 as *const MSG) }) {
        return LRESULT(1);
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn live(icon: Icon) {
    // Windows can call the window until the thread ends, and there is one icon for as long as the server runs.
    let icon: &'static Icon = Box::leak(Box::new(icon));
    SHOWN.set(Some(icon));
    icon.show();
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if !sent_by_us(&message) {
            unsafe { DispatchMessageW(&message) };
        }
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon.data()) };
    SHOWN.set(None);
}

impl Icon {
    fn new(program: PathBuf, strings: &'static Strings, mode: Mode, hub: Weak<Hub>) -> windows::core::Result<Self> {
        let class = w!("ZerzuraTray");
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: class, ..Default::default() });
            // Never shown. The menu needs it in front, and a window only for messages would not hear of a new taskbar.
            let window = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Zerzura"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            // The taskbar has fewer rights than a server with administrator rights, and Windows would drop what it sends.
            for message in [CALLED, taskbar_created] {
                let _ = ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, None);
            }
            Ok(Self { program, strings, mode, hub, window, taskbar_created })
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ICON,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLED,
            hIcon: small_icon(),
            ..Default::default()
        };
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let tip = if self.mode == Mode::Bypass { "Zerzura: Bypass" } else { "Zerzura: Safe" };
        for (to, from) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *to = from;
        }
        data
    }

    fn show(&self) {
        let data = self.data();
        unsafe {
            let _ = KillTimer(Some(self.window), AGAIN);
            // One from before may still be there when Windows was only slow to answer.
            let there = Shell_NotifyIconW(NIM_ADD, &data).as_bool() || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
            if !there || !Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool() {
                SetTimer(Some(self.window), AGAIN, PAUSE, None);
            }
        }
    }

    fn message(&self, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match message {
            CALLED => {
                if matches!(l.0 as u32 & 0xffff, NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU) {
                    // Two signed halves: a screen to the left of the main one has places below zero.
                    self.choose(i32::from(w.0 as i16), i32::from((w.0 >> 16) as i16));
                }
            }
            WM_TIMER if w.0 == AGAIN => self.show(),
            WM_CLOSE => unsafe { PostQuitMessage(0) },
            other if other == self.taskbar_created => self.show(),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn choose(&self, x: i32, y: i32) {
        let picked = self.menu(x, y).unwrap_or_default();
        let (mode, name) = match picked {
            1 => (Mode::Safe, "safe"),
            2 => (Mode::Bypass, "bypass"),
            3 => return self.switch_question(),
            _ => return,
        };
        if mode != self.mode {
            let _ = start_with_usual_rights(&self.program, &["mode", name]);
        }
    }

    /// Whether the user is asked while using the computer.
    fn asks_first(&self) -> Option<bool> {
        self.hub.upgrade()?.asks_first()
    }

    fn switch_question(&self) {
        if let (Some(hub), Some(asks_first)) = (self.hub.upgrade(), self.asks_first()) {
            hub.ask_first(!asks_first);
        }
    }

    /// The number of what the user picked, 0 for nothing.
    fn menu(&self, x: i32, y: i32) -> windows::core::Result<i32> {
        unsafe {
            let menu = CreatePopupMenu()?;
            for (number, text, mode) in [(1, self.strings.safe, Mode::Safe), (2, self.strings.bypass, Mode::Bypass)] {
                let check = if mode == self.mode { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(menu, MF_STRING | check, number, &HSTRING::from(text));
            }
            if let Some(asks_first) = self.asks_first() {
                let check = if asks_first { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(menu, MF_STRING | check, 3, &HSTRING::from(self.strings.ask_first));
            }
            // Without the window in front, the menu stays open when the user clicks somewhere else.
            let _ = SetForegroundWindow(self.window);
            // Without this guard the menu does not open at all: the assistant could pick something in it.
            let picked = SetWindowsHookExW(WH_MSGFILTER, Some(in_menu), None, GetCurrentThreadId()).map(|guard| {
                let how = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
                let picked = TrackPopupMenuEx(menu, how.0, x, y, self.window, None);
                let _ = UnhookWindowsHookEx(guard);
                picked.0
            });
            let _ = DestroyMenu(menu);
            picked
        }
    }
}

fn small_icon() -> HICON {
    unsafe {
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        // The number that the build gives to the icon of the program.
        let name = PCWSTR(std::ptr::without_provenance(1));
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        let own = LoadImageW(instance, name, IMAGE_ICON, width, height, LR_SHARED);
        own.map(|own| HICON(own.0)).or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default()
    }
}
