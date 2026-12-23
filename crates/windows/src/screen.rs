use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Owned, w};
use zerzura_core::platform::*;
use zerzura_core::{Error, ErrorKind, Result};

use crate::{Desktop, apps, input, refused, rules};

/// Without this, Windows gives scaled positions on screens that are not at 100%, and every click would miss.
pub fn use_real_pixels() {
    static ONCE: OnceLock<()> = OnceLock::new();
    // Fails when the program file already asks for the same, which is just as good.
    ONCE.get_or_init(|| drop(unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }));
}

impl Screen for Desktop {
    fn displays(&self) -> Result<Vec<Display>> {
        let mut monitors: Vec<HMONITOR> = Vec::new();
        let list = LPARAM(&raw mut monitors as isize);
        if !unsafe { EnumDisplayMonitors(None, None, Some(add_monitor), list) }.as_bool() {
            return Err(refused("The screens cannot be read.", windows::core::Error::from_thread()));
        }
        let mut displays: Vec<Display> = monitors.into_iter().filter_map(display).collect();
        // The order Windows gives them in can change, so number them by where they are.
        displays.sort_by_key(|display| (!display.primary, display.bounds.left, display.bounds.top));
        for (index, display) in displays.iter_mut().enumerate() {
            display.index = index;
        }
        Ok(displays)
    }

    fn windows(&self) -> Result<Vec<Window>> {
        let all = top_windows()?;
        let front = in_front();
        Ok(all.iter().filter_map(|window| describe(*window, front, &all)).collect())
    }

    fn window_at(&self, at: Point) -> Result<Option<WindowId>> {
        Ok(window_under(at).map(id))
    }

    fn foreground(&self) -> Result<Option<WindowId>> {
        Ok(in_front().map(id))
    }

    fn is_own(&self, window: WindowId) -> bool {
        ours(handle(window))
    }

    fn focus_window(&self, window: WindowId) -> Result<()> {
        let window = existing(window)?;
        if !unsafe { IsWindowVisible(window) }.as_bool() {
            let message = "The app has hidden this window, so it cannot come to the front. Nothing was changed. List the windows again.";
            return Err(Error::new(ErrorKind::Unsupported, message));
        }
        if let Some(dialog) = blocking_dialog(window) {
            return Err(blocked_by(dialog));
        }
        if unsafe { IsIconic(window) }.as_bool() {
            let _ = unsafe { ShowWindowAsync(window, SW_RESTORE) };
            wait_until(Duration::from_secs(1), || !unsafe { IsIconic(window) }.as_bool());
        }
        for attempt in 0..3 {
            if in_front() == Some(window) {
                return Ok(());
            }
            input::claim_last_input();
            if attempt == 0 {
                let _ = unsafe { SetForegroundWindow(window) };
            } else {
                // What Alt+Tab does.
                unsafe { SwitchToThisWindow(window, true) };
            }
            if wait_until(Duration::from_millis(250), || in_front() == Some(window)) {
                return Ok(());
            }
        }
        if let Some(dialog) = blocking_dialog(window) {
            return Err(blocked_by(dialog));
        }
        if unsafe { IsHungAppWindow(window) }.as_bool() {
            return Err(not_responding());
        }
        let front = in_front().map(title).unwrap_or_default();
        let message = format!(
            "Windows kept \"{front}\" in front. Nothing was clicked or typed. A menu may be open there: press escape and try again, \
             or ask the user to click the window."
        );
        Err(Error::new(ErrorKind::Denied, message))
    }

    fn change_window(&self, window: WindowId, change: WindowChange) -> Result<()> {
        let window = existing(window)?;
        if apps::outranks_us(process_of(window)) {
            let message =
                "This window runs as administrator, and Windows does not let Zerzura change it. Nothing was done. Ask the user to do this.";
            return Err(Error::new(ErrorKind::Denied, message));
        }
        let iconic = || unsafe { IsIconic(window) }.as_bool();
        let zoomed = || unsafe { IsZoomed(window) }.as_bool();
        match change {
            WindowChange::Minimize => show(window, SW_MINIMIZE, || iconic() || !unsafe { IsWindowVisible(window) }.as_bool()),
            WindowChange::Maximize => show(window, SW_MAXIMIZE, || zoomed() && !iconic()),
            // A window that was maximized before it was minimized comes back maximized.
            WindowChange::Restore if iconic() => show(window, SW_RESTORE, || !iconic()),
            WindowChange::Restore if zoomed() => show(window, SW_RESTORE, || !zoomed()),
            WindowChange::Restore => Ok(()),
            WindowChange::Close => {
                if let Some(dialog) = blocking_dialog(window) {
                    return Err(blocked_by(dialog));
                }
                unsafe { PostMessageW(Some(window), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0)) }
                    .map_err(|error| refused("The window was not asked to close.", error))
            }
            WindowChange::Move { x, y } => place(
                window,
                |now| Rect { left: x, top: y, right: x.saturating_add(now.width()), bottom: y.saturating_add(now.height()) },
                SWP_NOSIZE,
            ),
            WindowChange::Resize { width, height } if width < 1 || height < 1 => {
                Err(Error::new(ErrorKind::Invalid, "A window needs a width and a height above zero. Nothing was changed."))
            }
            WindowChange::Resize { width, height } => place(
                window,
                |now| Rect { right: now.left.saturating_add(width), bottom: now.top.saturating_add(height), ..now },
                SWP_NOMOVE,
            ),
        }
    }

    fn capture(&self, area: Rect) -> Result<Image> {
        if unsafe { MonitorFromRect(&rect(area), MONITOR_DEFAULTTONULL) }.is_invalid() {
            return Err(Error::new(ErrorKind::Invalid, "This area is empty or not on any screen. No picture was taken."));
        }
        let screen = ScreenContext::new()?;
        let canvas = Canvas::new(&screen, area.width(), area.height())?;
        unsafe { BitBlt(canvas.context, 0, 0, area.width(), area.height(), Some(screen.0), area.left, area.top, SRCCOPY) }
            .map_err(|error| refused("No picture was taken. The screen may be locked.", error))?;
        Ok(canvas.image(Rect { left: 0, top: 0, right: area.width(), bottom: area.height() }))
    }

    fn capture_window(&self, window: WindowId) -> Result<Image> {
        let window = existing(window)?;
        if unsafe { IsIconic(window) }.as_bool() {
            let message = "The window is minimized, so it has no picture. No picture was taken. Bring it to the front first.";
            return Err(Error::new(ErrorKind::Unsupported, message));
        }
        // The app draws the picture itself, so a frozen one would keep us waiting forever.
        let flags = SMTO_ABORTIFHUNG | SMTO_BLOCK;
        let answered = unsafe { SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), flags, 1000, None) }.0 != 0;
        if !answered && windows::core::Error::from_thread().code() != ERROR_ACCESS_DENIED.to_hresult() {
            return Err(not_responding());
        }
        let (whole, visible) = (whole(window)?, bounds(window)?);
        let screen = ScreenContext::new()?;
        let canvas = Canvas::new(&screen, whole.width(), whole.height())?;
        if !unsafe { PrintWindow(window, canvas.context, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)) }.as_bool() {
            return Err(refused("The app did not give a picture of this window.", windows::core::Error::from_thread()));
        }
        // Cut off the unseen border, so a place in the picture is the same place in the window's bounds.
        let inside = visible.intersect(&whole);
        let image = canvas.image(Rect {
            left: inside.left - whole.left,
            top: inside.top - whole.top,
            right: inside.right - whole.left,
            bottom: inside.bottom - whole.top,
        });
        if image.bgrx.as_chunks::<4>().0.iter().all(|pixel| pixel[..3] == [0, 0, 0]) {
            let message = "This app only gives a black picture of its window. Bring the window to the front and take a picture of the screen instead.";
            return Err(Error::new(ErrorKind::Unsupported, message));
        }
        Ok(image)
    }
}

fn id(window: HWND) -> WindowId {
    WindowId(window.0 as usize as u64)
}

fn handle(window: WindowId) -> HWND {
    HWND(window.0 as usize as *mut _)
}

pub fn existing(window: WindowId) -> Result<HWND> {
    let window = handle(window);
    if !unsafe { IsWindow(Some(window)) }.as_bool() {
        return Err(Error::new(ErrorKind::NotFound, "This window is closed. Nothing was done. List the windows again."));
    }
    if ours(window) { Err(only_for_the_user()) } else { Ok(window) }
}

pub fn ours(window: HWND) -> bool {
    // Windows may not tell about a program with more rights. Then the title has to do, which all questions of Zerzura have.
    apps::runs_zerzura(process_of(window)).unwrap_or_else(|| title(window) == "Zerzura")
}

/// The stop button and the questions are there for the user. Whoever asks a question must not be able to answer it.
pub fn only_for_the_user() -> Error {
    let message = "This is a window of Zerzura itself, such as the stop button or a question. Only the user can use it. Nothing was done.";
    Error::new(ErrorKind::Denied, message)
}

fn not_responding() -> Error {
    Error::new(ErrorKind::Timeout, "The app is not responding. Nothing was done. Wait a moment and try again, or tell the user.")
}

fn blocked_by(dialog: HWND) -> Error {
    let message = format!(
        "This window waits for its own dialog \"{}\" (window {}). Nothing was changed. Answer or close that dialog first.",
        title(dialog),
        id(dialog).0
    );
    Error::new(ErrorKind::Covered, message)
}

/// An open dialog makes the window behind it deaf to clicks and keys.
fn blocking_dialog(window: HWND) -> Option<HWND> {
    unsafe {
        if IsWindowEnabled(window).as_bool() {
            return None;
        }
        GetWindow(window, GW_ENABLEDPOPUP).ok().filter(|dialog| *dialog != window && IsWindowVisible(*dialog).as_bool())
    }
}

/// The window that gets what is typed.
pub fn in_front() -> Option<HWND> {
    outermost(unsafe { GetForegroundWindow() })
}

pub fn window_under(at: Point) -> Option<HWND> {
    outermost(unsafe { WindowFromPoint(POINT { x: at.x, y: at.y }) })
}

/// The content of a Store app is a window of its own inside a frame. The frame is what [`Screen::windows`] lists.
fn outermost(window: HWND) -> Option<HWND> {
    if window.is_invalid() {
        return None;
    }
    let outer = unsafe { GetAncestor(window, GA_ROOT) };
    Some(if outer.is_invalid() { window } else { outer })
}

pub fn process_of(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

pub fn title(window: HWND) -> String {
    let mut text = [0u16; 1024];
    let length = unsafe { GetWindowTextW(window, &mut text) };
    String::from_utf16_lossy(&text[..length.max(0) as usize])
}

fn class(window: HWND) -> String {
    let mut text = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut text) };
    String::from_utf16_lossy(&text[..length.max(0) as usize])
}

pub fn top_windows() -> Result<Vec<HWND>> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(add_window), LPARAM(&raw mut all as isize)) }
        .map_err(|error| refused("The windows cannot be listed.", error))?;
    Ok(all)
}

unsafe extern "system" fn add_window(window: HWND, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
    TRUE
}

unsafe extern "system" fn add_monitor(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
    TRUE
}

/// `None` when it was unplugged a moment ago.
fn display(monitor: HMONITOR) -> Option<Display> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut across, mut down) = (96, 96);
    unsafe {
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut across, &mut down);
    }
    Some(Display {
        index: 0,
        bounds: area(info.rcMonitor),
        work_area: area(info.rcWork),
        scale: (across * 100 + 48) / 96,
        primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

fn area(rect: RECT) -> Rect {
    Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
}

fn rect(area: Rect) -> RECT {
    RECT { left: area.left, top: area.top, right: area.right, bottom: area.bottom }
}

/// The part of the window that can be seen.
pub fn bounds(window: HWND) -> Result<Rect> {
    let mut found = RECT::default();
    let size = size_of::<RECT>() as u32;
    match unsafe { DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut found).cast(), size) } {
        Ok(()) => Ok(area(found)),
        Err(_) => whole(window),
    }
}

/// With the unseen border around it that is there to grab.
fn whole(window: HWND) -> Result<Rect> {
    let mut found = RECT::default();
    unsafe { GetWindowRect(window, &mut found) }.map_err(|error| refused("The window cannot be measured.", error))?;
    Ok(area(found))
}

/// The first window that a person could go on in. Never one of our own.
pub fn next_in_line() -> Option<HWND> {
    let all = top_windows().ok()?;
    all.iter().filter_map(|window| describe(*window, None, &all)).find(|window| !window.minimized).map(|window| handle(window.id))
}

/// `None` when a person would not call it a window.
fn describe(window: HWND, front: Option<HWND>, all: &[HWND]) -> Option<Window> {
    if !unsafe { IsWindowVisible(window) }.as_bool() || cloaked(window) || window == unsafe { GetShellWindow() } {
        return None;
    }
    let extended = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32);
    let style = WINDOW_STYLE(unsafe { GetWindowLongPtrW(window, GWL_STYLE) } as u32);
    let on_taskbar = extended.contains(WS_EX_APPWINDOW);
    let helper = extended.contains(WS_EX_TOOLWINDOW) || extended.contains(WS_EX_NOACTIVATE);
    // An overlay that lets every click through.
    let overlay = extended.contains(WS_EX_TRANSPARENT | WS_EX_LAYERED);
    if (helper && !on_taskbar) || overlay {
        return None;
    }
    let owner = process_of(window);
    if ours(window) {
        return None;
    }
    let title = title(window);
    if title.is_empty() && !on_taskbar && !style.contains(WS_CAPTION) {
        return None;
    }
    let minimized = unsafe { IsIconic(window) }.as_bool();
    // Windows parks minimized windows far off the screen. That place means nothing.
    let bounds = if minimized { Rect::default() } else { bounds(window).ok()? };
    if bounds.is_empty() && !minimized {
        return None;
    }
    let pid = if class(window) == "ApplicationFrameWindow" { store_app(window, &title, all).unwrap_or(owner) } else { owner };
    Some(Window {
        id: id(window),
        app: apps::program_name(pid).unwrap_or_default(),
        pid,
        title,
        bounds,
        focused: front == Some(window),
        minimized,
        elevated: apps::outranks_us(owner),
        is_dialog: class(window) == "#32770" || apps::program_name(owner).is_some_and(|name| name.eq_ignore_ascii_case("PickerHost.exe")),
    })
}

/// Hidden by Windows itself: on another virtual desktop, or a Store app that is asleep.
pub fn cloaked(window: HWND) -> bool {
    let mut reason = 0u32;
    let size = size_of::<u32>() as u32;
    unsafe { DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut reason).cast(), size) }.is_ok() && reason != 0
}

/// The process of the Store app inside a frame. The frame itself always belongs to the same Windows program.
fn store_app(frame: HWND, frame_title: &str, all: &[HWND]) -> Option<u32> {
    let content = w!("Windows.UI.Core.CoreWindow");
    if let Ok(inside) = unsafe { FindWindowExW(Some(frame), None, content, None) }
        && !inside.is_invalid()
    {
        return Some(process_of(inside));
    }
    // While minimized, the content is taken out of its frame. Only the title still connects the two.
    all.iter()
        .find(|window| !frame_title.is_empty() && class(**window) == "Windows.UI.Core.CoreWindow" && title(**window) == frame_title)
        .map(|window| process_of(*window))
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if done() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Asks the window and waits until it is so. Asking directly would hang together with a frozen app.
fn show(window: HWND, how: SHOW_WINDOW_CMD, done: impl FnMut() -> bool) -> Result<()> {
    let _ = unsafe { ShowWindowAsync(window, how) };
    if wait_until(Duration::from_secs(1), done) {
        return Ok(());
    }
    if unsafe { IsHungAppWindow(window) }.as_bool() {
        return Err(not_responding());
    }
    let message = "The window did not follow within a second. It may not allow this. Take a screenshot to see how it is now.";
    Err(Error::new(ErrorKind::Unsupported, message))
}

fn place(window: HWND, wanted: impl Fn(Rect) -> Rect, keep: SET_WINDOW_POS_FLAGS) -> Result<()> {
    if keep == SWP_NOSIZE && unsafe { MonitorFromRect(&rect(wanted(bounds(window)?)), MONITOR_DEFAULTTONULL) }.is_invalid() {
        return Err(Error::new(ErrorKind::Invalid, "There the window would be off every screen. Nothing was changed."));
    }
    if unsafe { IsIconic(window) }.as_bool() {
        show(window, SW_RESTORE, || !unsafe { IsIconic(window) }.as_bool())?;
    }
    if unsafe { IsZoomed(window) }.as_bool() {
        show(window, SW_RESTORE, || !unsafe { IsZoomed(window) }.as_bool())?;
    }
    let wanted = wanted(bounds(window)?);
    // Consoles only take whole lines and columns, so a size can end up a little smaller.
    let near = |a: i32, b: i32| (a - b).abs() <= 40;
    let exact = |now: Rect| {
        if keep == SWP_NOSIZE {
            (now.left, now.top) == (wanted.left, wanted.top)
        } else {
            (now.width(), now.height()) == (wanted.width(), wanted.height())
        }
    };
    // On a screen with another scale the unseen border changes, so the first try can be a few pixels off.
    for _ in 0..2 {
        let now = bounds(window)?;
        if exact(now) {
            return Ok(());
        }
        let target = rules::with_border(wanted, now, whole(window)?);
        let flags = keep | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        unsafe { SetWindowPos(window, None, target.left, target.top, target.width(), target.height(), flags) }
            .map_err(|error| refused("The window was not changed.", error))?;
        if wait_until(Duration::from_millis(400), || bounds(window).is_ok_and(exact)) {
            return Ok(());
        }
    }
    let now = bounds(window)?;
    if keep == SWP_NOMOVE && near(now.width(), wanted.width()) && near(now.height(), wanted.height()) {
        return Ok(());
    }
    let message =
        format!("The app did not accept this. The window is now at {},{} and {}x{} in size.", now.left, now.top, now.width(), now.height());
    Err(Error::new(ErrorKind::Unsupported, message))
}

/// The whole virtual screen, given back when dropped.
struct ScreenContext(HDC);

impl ScreenContext {
    fn new() -> Result<Self> {
        let context = unsafe { GetDC(None) };
        if context.is_invalid() {
            return Err(refused("No picture was taken.", windows::core::Error::from_thread()));
        }
        Ok(Self(context))
    }
}

impl Drop for ScreenContext {
    fn drop(&mut self) {
        unsafe { ReleaseDC(None, self.0) };
    }
}

/// A picture in memory that Windows can draw on.
struct Canvas {
    context: HDC,
    before: HGDIOBJ,
    _bitmap: Owned<HBITMAP>,
    pixels: *const u8,
    width: i32,
    height: i32,
}

impl Canvas {
    fn new(screen: &ScreenContext, width: i32, height: i32) -> Result<Self> {
        const MOST_PIXELS: i64 = 128 * 1024 * 1024;
        if width < 1 || height < 1 || i64::from(width) * i64::from(height) > MOST_PIXELS {
            let message = format!("A picture of {width}x{height} cannot be made. No picture was taken. Give a smaller area.");
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative means the first row is the top one.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(Some(screen.0), &info, DIB_RGB_COLORS, &mut pixels, None, 0)
                .map_err(|error| refused("There is not enough memory for the picture. No picture was taken.", error))?;
            let bitmap = Owned::new(bitmap);
            let context = CreateCompatibleDC(Some(screen.0));
            if context.is_invalid() {
                return Err(refused("No picture was taken.", windows::core::Error::from_thread()));
            }
            let before = SelectObject(context, HGDIOBJ(bitmap.0));
            Ok(Self { context, before, _bitmap: bitmap, pixels: pixels.cast(), width, height })
        }
    }

    /// `part` must lie within the canvas.
    fn image(&self, part: Rect) -> Image {
        // Windows may still be drawing.
        let _ = unsafe { GdiFlush() };
        let all = unsafe { std::slice::from_raw_parts(self.pixels, self.width as usize * self.height as usize * 4) };
        let (width, height) = (part.width().max(0) as usize, part.height().max(0) as usize);
        let bgrx = if part.width() == self.width {
            let start = part.top as usize * width * 4;
            all[start..start + width * height * 4].to_vec()
        } else {
            let mut cut = Vec::with_capacity(width * height * 4);
            for row in all.chunks_exact(self.width as usize * 4).skip(part.top as usize).take(height) {
                cut.extend_from_slice(&row[part.left as usize * 4..part.right as usize * 4]);
            }
            cut
        };
        Image { width: width as u32, height: height as u32, bgrx }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            // A bitmap that is still selected cannot be deleted.
            SelectObject(self.context, self.before);
            let _ = DeleteDC(self.context);
        }
    }
}
