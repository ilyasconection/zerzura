//! Takes pictures of one window and makes an mp4 of them. What is recorded, and when it ends, is decided in
//! `zerzura_core::record`.
//!
//! Windows hands out the pictures of a window without anything that lies on it. The menus and dialogs of the same app
//! are windows of their own, so they are taken one by one and put where they belong. Whatever else covers the window
//! is never looked at, and so it cannot get into the video.

use std::thread;

use zerzura_core::platform::{MouseButton, Point, Press, Rect};
use zerzura_core::record::fit;

/// Rows of pixels from the top down, without gaps. Each has blue, green, red and how much it covers.
#[derive(Debug, Clone, Default, PartialEq)]
struct Picture {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

impl Picture {
    /// `row` is how many bytes lie between the starts of two rows.
    fn take(&mut self, width: usize, height: usize, row: usize, bytes: &[u8]) {
        (self.width, self.height) = (width, height);
        self.bytes.clear();
        for line in bytes.chunks(row.max(1)).take(height) {
            self.bytes.extend_from_slice(&line[..width * 4]);
        }
        self.bytes.resize(width * height * 4, 0);
    }

    /// Puts another picture on top. What sticks out is cut off.
    fn lay(&mut self, top: &Picture, at: Point) {
        let size = |picture: &Picture| Rect { left: 0, top: 0, right: picture.width as i32, bottom: picture.height as i32 };
        let there = size(top);
        let there = Rect { left: at.x, top: at.y, right: at.x.saturating_add(there.right), bottom: at.y.saturating_add(there.bottom) };
        let both = size(self).intersect(&there);
        if both.is_empty() {
            return;
        }
        let row = |picture: &Picture, x: i32, y: i32| (y as usize * picture.width + x as usize) * 4;
        let length = both.width() as usize * 4;
        for y in both.top..both.bottom {
            let from = row(top, both.left - at.x, y - at.y);
            let to = row(self, both.left, y);
            let (below, above) = (&mut self.bytes[to..to + length], &top.bytes[from..from + length]);
            for (below, above) in below.as_chunks_mut::<4>().0.iter_mut().zip(above.as_chunks::<4>().0) {
                let through = 255 - u32::from(above[3]);
                if through == 0 {
                    *below = *above;
                } else {
                    // The colors were already multiplied by how much they cover.
                    for (below, above) in below.iter_mut().zip(above) {
                        *below = (u32::from(*above) + (u32::from(*below) * through + 127) / 255).min(255) as u8;
                    }
                }
            }
        }
    }

    /// For a picture that an app drew by itself. What it says about covering cannot be trusted, except that nothing at
    /// all was drawn in the round corners of a menu, and in most of a window that is `layered` over another one.
    fn make_solid(&mut self, layered: bool) {
        const CORNER: usize = 12;
        let (width, height) = (self.width, self.height);
        let pixels = self.bytes.as_chunks_mut::<4>().0;
        let hollow = layered && pixels.iter().filter(|pixel| **pixel == [0; 4]).count() * 2 > pixels.len();
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let (x, y) = (index % width, index / width);
            let corner = (x < CORNER || x + CORNER >= width) && (y < CORNER || y + CORNER >= height);
            if hollow && pixel[3] != 0 || (hollow || corner) && *pixel == [0; 4] {
                continue;
            }
            pixel[3] = 255;
        }
    }

    /// The same picture at another size, in the middle of a black one. A smaller one is averaged, so that thin lines
    /// do not come and go.
    fn resized(&self, film: (u32, u32), shown: Rect) -> Picture {
        let (width, height) = (film.0 as usize, film.1 as usize);
        let mut result = Picture { width, height, bytes: vec![0; width * height * 4] };
        if self.bytes.is_empty() || shown.is_empty() {
            return result;
        }
        let across = Shares::new(self.width, shown.width() as usize);
        let down = Shares::new(self.height, shown.height() as usize);
        let rows = &mut result.bytes[shown.top as usize * width * 4..shown.bottom as usize * width * 4];
        // One thread alone could not do this thirty times a second for a large window.
        let band = (shown.height() as usize).div_ceil(4);
        thread::scope(|scope| {
            for (number, rows) in rows.chunks_mut(band * width * 4).enumerate() {
                let (across, down) = (&across, &down);
                scope.spawn(move || {
                    let mut line = Line::new(self.width);
                    for (y, row) in rows.chunks_exact_mut(width * 4).enumerate() {
                        line.mix(self, down.of(number * band + y));
                        line.spread(across, &mut row[shown.left as usize * 4..shown.right as usize * 4]);
                    }
                });
            }
        });
        result
    }
}

/// One new row, still as wide as the old picture.
struct Line {
    sums: Vec<i32>,
    bytes: Vec<u8>,
}

impl Line {
    fn new(width: usize) -> Self {
        Self { sums: vec![0; width * 4], bytes: vec![0; width * 4] }
    }

    fn mix(&mut self, picture: &Picture, (first, shares): (usize, &[i32])) {
        self.sums.fill(HALF_SHARE);
        let rows = picture.bytes.chunks_exact(picture.width * 4).skip(first).zip(shares);
        for (row, share) in rows.filter(|(_, share)| **share != 0) {
            self.sums.iter_mut().zip(row).for_each(|(sum, byte)| *sum += share * i32::from(*byte));
        }
        self.bytes.iter_mut().zip(&self.sums).for_each(|(byte, sum)| *byte = (sum >> SHARE_BITS) as u8);
    }

    fn spread(&self, across: &Shares, row: &mut [u8]) {
        let old = self.bytes.as_chunks::<4>().0;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut sums = [HALF_SHARE; 4];
            let (first, shares) = across.of(x);
            for (from, share) in old[first..].iter().zip(shares) {
                sums.iter_mut().zip(from).for_each(|(sum, byte)| *sum += share * i32::from(*byte));
            }
            *pixel = sums.map(|sum| (sum >> SHARE_BITS) as u8);
            pixel[3] = 255;
        }
    }
}

const SHARE_BITS: u32 = 14;
const HALF_SHARE: i32 = 1 << (SHARE_BITS - 1);

/// How much each old row or column counts in a new one.
struct Shares {
    first: Vec<usize>,
    each: usize,
    shares: Vec<i32>,
}

impl Shares {
    fn new(from: usize, to: usize) -> Self {
        let ratio = from as f64 / to as f64;
        let reach = ratio.max(1.0);
        let each = (2 * reach.ceil() as usize + 1).min(from);
        let (mut first, mut shares) = (Vec::with_capacity(to), Vec::with_capacity(to * each));
        for index in 0..to {
            let middle = ((index as f64 + 0.5) * ratio - 0.5).clamp(0.0, (from - 1) as f64);
            let start = ((middle - reach).ceil().max(0.0) as usize).min(from - each);
            let weight = |old: usize| (1.0 - (old as f64 - middle).abs() / reach).max(0.0);
            let total: f64 = (start..start + each).map(weight).sum();
            let mut left = 1 << SHARE_BITS;
            let mut most = (0, shares.len());
            for old in start..start + each {
                let share = (weight(old) / total * f64::from(1 << SHARE_BITS)).round() as i32;
                left -= share;
                most = most.max((share, shares.len()));
                shares.push(share);
            }
            // So that white stays white.
            shares[most.1] += left;
            first.push(start);
        }
        Self { first, each, shares }
    }

    /// The first old one, and the shares from there on.
    fn of(&self, index: usize) -> (usize, &[i32]) {
        (self.first[index], &self.shares[index * self.each..(index + 1) * self.each])
    }
}

/// Makes one picture of the video out of the window and what lies on it, the lowest first. `film` has to hold
/// [`film_bytes`].
fn draw(window: &Picture, on_it: &[(Point, &Picture)], size: (u32, u32), film: &mut [u8]) {
    let (together, resized);
    let mut whole = window;
    if !on_it.is_empty() {
        let mut picture = window.clone();
        for (at, part) in on_it {
            picture.lay(part, *at);
        }
        together = picture;
        whole = &together;
    }
    let shown = fit(size, (window.width as i32, window.height as i32));
    let unchanged = Rect { left: 0, top: 0, right: window.width as i32, bottom: window.height as i32 };
    let covers = window.width >= size.0 as usize && window.height >= size.1 as usize;
    if shown != unchanged || !covers {
        resized = whole.resized(size, shown);
        whole = &resized;
    }
    to_video_colors(whole, size, film);
}

fn film_bytes((width, height): (u32, u32)) -> usize {
    width as usize * height as usize * 3 / 2
}

/// To NV12 with the colors of BT.709: the brightness of every pixel, then the color of every four. `picture` may be a
/// row or a column larger, which is left out.
fn to_video_colors(picture: &Picture, (width, height): (u32, u32), film: &mut [u8]) {
    let (width, height) = (width as usize, height as usize);
    let (bright, color) = film.split_at_mut(width * height);
    let row = |y: usize| picture.bytes[y * picture.width * 4..][..width * 4].as_chunks::<4>().0;
    for (y, line) in bright.chunks_exact_mut(width).enumerate() {
        for (bright, [blue, green, red, _]) in line.iter_mut().zip(row(y)) {
            *bright = ((47 * u32::from(*red) + 157 * u32::from(*green) + 16 * u32::from(*blue) + 128) >> 8) as u8 + 16;
        }
    }
    for (y, line) in color.chunks_exact_mut(width).enumerate() {
        let (upper, lower) = (row(2 * y).as_chunks::<2>().0, row(2 * y + 1).as_chunks::<2>().0);
        for ((pair, upper), lower) in line.as_chunks_mut::<2>().0.iter_mut().zip(upper).zip(lower) {
            let sum =
                |part: usize| i32::from(upper[0][part]) + i32::from(upper[1][part]) + i32::from(lower[0][part]) + i32::from(lower[1][part]);
            let (blue, green, red) = (sum(0), sum(1), sum(2));
            let near = |value: i32| (((value + 512) >> 10) + 128) as u8;
            *pair = [near(112 * blue - 86 * green - 26 * red), near(112 * red - 102 * green - 10 * blue)];
        }
    }
}

/// Bits per second. Enough for small letters.
fn bitrate((width, height): (u32, u32)) -> u32 {
    let full = u64::from(width) * u64::from(height) * 8_000_000 / (1920 * 1080);
    full.clamp(3_000_000, 24_000_000) as u32
}

/// In the 100 nanoseconds that videos count in.
fn time_of(picture: u64) -> i64 {
    (picture * 10_000_000 / zerzura_core::record::PICTURES_PER_SECOND) as i64
}

/// A window that lies on the recorded one.
#[derive(Debug, Clone, Copy)]
struct Above {
    window: u64,
    /// The window at the end of the chain of owners. For a menu, which has none, the one it was opened from. A window
    /// that belongs to no other is its own.
    owner: u64,
    process: u32,
    thread: u32,
    /// A menu, a list or a tip: not on the taskbar, and without a title bar.
    helper: bool,
    bounds: Rect,
}

/// The recorded window and who draws it. The content of a Store app is drawn by another program than its frame.
#[derive(Debug, Clone, Default)]
struct Home {
    window: u64,
    processes: Vec<u32>,
    threads: Vec<u32>,
}

const MOST_PARTS: usize = 12;

/// Which windows are part of the recorded one, the lowest first. `above` begins with the topmost.
/// Another window of the same app is not, and neither is what was opened from there: its content was never asked for.
fn parts(home: &Home, bounds: Rect, above: &[Above]) -> Vec<Above> {
    let belongs = |window: &&Above| {
        let nobodys = window.owner == window.window && window.helper && home.threads.contains(&window.thread);
        home.processes.contains(&window.process) && (window.owner == home.window || nobodys) && !window.bounds.intersect(&bounds).is_empty()
    };
    let mut found: Vec<Above> = above.iter().filter(belongs).take(MOST_PARTS).copied().collect();
    found.reverse();
    found
}

/// What a mouse reports. It knows nothing of swapped buttons.
fn presses(flags: u16, swapped: bool) -> impl Iterator<Item = (MouseButton, Press)> {
    [
        (0x01, MouseButton::Left, Press::Down),
        (0x02, MouseButton::Left, Press::Up),
        (0x04, MouseButton::Right, Press::Down),
        (0x08, MouseButton::Right, Press::Up),
        (0x10, MouseButton::Middle, Press::Down),
        (0x20, MouseButton::Middle, Press::Up),
    ]
    .into_iter()
    .filter(move |(flag, ..)| flags & flag != 0)
    .map(move |(_, button, press)| (crate::rules::physical_button(button, swapped), press))
}

/// How far a wheel was turned, up or to the right, in 120ths of a notch.
fn wheel(flags: u16, data: u16) -> Option<(i32, i32)> {
    let turned = i32::from(data as i16);
    match flags & 0x0C00 {
        0x0400 => Some((turned, 0)),
        0x0800 => Some((0, turned)),
        _ => None,
    }
}

#[cfg(windows)]
pub use live::{start_times, typed};

#[cfg(windows)]
mod live {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, OnceLock, PoisonError};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows::Graphics::Capture::*;
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Graphics::SizeInt32;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    use windows::Win32::System::LibraryLoader::*;
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
    use windows::Win32::UI::Input::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, HRESULT, HSTRING, IInspectable, Interface, Owned, PCSTR, PCWSTR, w};
    use zerzura_core::admin::as_usual;
    use zerzura_core::platform::{Audience, Film, Happening, Recorder, Recording, Screen, View, WindowId};
    use zerzura_core::record::film_size;
    use zerzura_core::{Error, ErrorKind, Result};

    use super::*;
    use crate::{Desktop, Function, apps, look_up, refused, screen};

    /// Of a window that does not change, Windows still gives one picture at once.
    const FIRST_PICTURE: Duration = Duration::from_secs(4);
    /// One is being read, one waits, and one can always be filled.
    const PICTURES_HELD: i32 = 3;
    const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    /// A window that does not change after it grew may never get another picture. Then the capture begins again.
    const STILL: Duration = Duration::from_millis(200);
    /// Between two pictures of a menu that its app has to draw for us.
    const DRAWN_APART: Duration = Duration::from_millis(66);
    const LOOK_AT_POINTER: Duration = Duration::from_millis(16);
    const END: u32 = WM_APP;
    const TYPED: u32 = WM_APP + 1;

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl Recorder for Desktop {
        fn local_time(&self) -> [u16; 6] {
            let now = unsafe { GetLocalTime() };
            [now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond]
        }

        fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>> {
            Ok(Box::new(Studio::open(film, audience)?))
        }
    }

    /// The fields are given back in this order.
    struct Studio {
        ears: Ears,
        stream: Stream,
        parts: Vec<Part>,
        painter: Option<Painter>,
        encoder: Encoder,
        gpu: Gpu,
        window: HWND,
        home: Home,
        programs: Vec<Owned<HANDLE>>,
        /// The windows that count as the recorded one, for whoever follows the pointer.
        family: Family,
        picture: Picture,
        /// Where each part lies in the last picture of the video.
        placed: Vec<(u64, Point)>,
        size: (u32, u32),
        film: Option<IMFMediaBuffer>,
        _media: Media,
        _clock: FineClock,
        _runtime: Runtime,
    }

    impl Studio {
        fn open(film: &Film, audience: Arc<dyn Audience>) -> Result<Self> {
            let window = screen::existing(film.window)?;
            let home = home(window);
            if home.processes.iter().any(|process| apps::outranks_us(*process)) {
                let message = "This window runs as administrator, so it is not recorded. Nothing was done.";
                return Err(Error::new(ErrorKind::Denied, message));
            }
            if out_of_sight(window) {
                let message =
                    "This window cannot be seen now, so there is nothing to record. Nothing was done. Bring it to the front first.";
                return Err(Error::new(ErrorKind::Unsupported, message));
            }
            let bounds = screen::bounds(window)?;
            let expected = check_size(bounds.width(), bounds.height())?;

            let runtime = Runtime::enter();
            lock(&STAGES).clear();
            static SUPPORTED: OnceLock<bool> = OnceLock::new();
            if !*SUPPORTED.get_or_init(|| GraphicsCaptureSession::IsSupported().unwrap_or(false)) {
                let message = "This version of Windows cannot record a window. Nothing was recorded.";
                return Err(Error::new(ErrorKind::Unsupported, message));
            }
            ask_for_no_border();
            let clock = FineClock::start();
            let ready = Preparing::start(film.file, expected)?;
            let gpu = timed("the graphics card", Gpu::new)
                .map_err(|error| refused("The graphics of this computer cannot be used. Nothing was recorded.", error))?;
            let mut stream = timed("the capture of the window", || Stream::start(&gpu, window, film.cursor))?;
            let mut picture = Picture::default();
            let started = Instant::now();
            while !stream.refresh(&gpu, &mut picture)? {
                if !audience.go_on() {
                    return Err(Error::stopped());
                }
                screen::existing(film.window)?;
                if started.elapsed() > FIRST_PICTURE {
                    let message = "Windows gave no picture of this window. Nothing was recorded. The screen may be locked or off.";
                    return Err(Error::new(ErrorKind::Timeout, message));
                }
                thread::sleep(Duration::from_millis(5));
            }
            took("the first picture", started);
            // Not from the bounds: were these a pixel off, every letter in the video would be blurred.
            let size = check_size(picture.width as i32, picture.height as i32)?;
            let family: Family = Arc::new(Mutex::new(vec![home.window]));
            let ears = Ears::open(audience.clone(), family.clone())?;
            let started = Instant::now();
            let Ready { encoder, media } = ready.finished(&*audience, film.file, size)?;
            took("waiting for the encoder", started);
            let programs = programs(&home);
            Ok(Self {
                ears,
                stream,
                parts: Vec::new(),
                painter: None,
                encoder,
                gpu,
                window,
                home,
                programs,
                family,
                picture,
                placed: Vec::new(),
                size,
                film: None,
                _media: media,
                _clock: clock,
                _runtime: runtime,
            })
        }

        /// Whether a part came, went, moved or changed.
        fn look_at_parts(&mut self, bounds: Rect) -> bool {
            let found = parts(&self.home, bounds, &windows_above(&self.home));
            *lock(&self.family) = std::iter::once(self.home.window).chain(found.iter().map(|part| part.window)).collect();

            self.parts.retain(|part| found.iter().any(|above| above.window == part.window));
            for above in &found {
                if !self.parts.iter().any(|part| part.window == above.window) {
                    let stream = Stream::start(&self.gpu, handle(above.window), self.stream.cursor).ok();
                    self.parts.push(Part { window: above.window, stream, picture: Picture::default() });
                }
            }
            self.parts.sort_by_key(|part| found.iter().position(|above| above.window == part.window));

            // Windows gives no pictures of the small windows that menus and lists are, so their app has to draw them.
            let drawn: Vec<u64> = self.parts.iter().filter(|part| part.stream.is_none()).map(|part| part.window).collect();
            if self.painter.is_none() && !drawn.is_empty() {
                self.painter = Painter::start();
            }
            let mut pictures = self.painter.as_ref().map(|painter| painter.ask_for(drawn)).unwrap_or_default();

            let mut changed = false;
            for part in &mut self.parts {
                changed |= match &mut part.stream {
                    // A part that cannot be read is about to close. It does not end the recording.
                    Some(stream) => stream.refresh(&self.gpu, &mut part.picture).unwrap_or(false),
                    None => match pictures.iter().position(|(window, _)| *window == part.window) {
                        Some(new) => {
                            let new = pictures.swap_remove(new).1;
                            let differs = part.picture != new;
                            part.picture = new;
                            differs
                        }
                        None => false,
                    },
                };
            }
            let shown = self.parts.iter().filter(|part| part.picture.width > 0);
            let place = |above: &Above| Point { x: above.bounds.left - bounds.left, y: above.bounds.top - bounds.top };
            let placed: Vec<(u64, Point)> = shown
                .filter_map(|part| found.iter().find(|above| above.window == part.window))
                .map(|above| (above.window, place(above)))
                .collect();
            changed |= placed != self.placed;
            self.placed = placed;
            changed
        }

        fn draw(&mut self) -> windows::core::Result<()> {
            let on_it: Vec<(Point, &Picture)> = self
                .placed
                .iter()
                .filter_map(|(window, at)| self.parts.iter().find(|part| part.window == *window).map(|part| (*at, &part.picture)))
                .collect();
            let length = film_bytes(self.size);
            // Never the last one again: the encoder may still be reading it.
            let film = new_buffer(length as u32)?;
            unsafe {
                let mut bytes = std::ptr::null_mut();
                film.Lock(&mut bytes, None, None)?;
                draw(&self.picture, &on_it, self.size, std::slice::from_raw_parts_mut(bytes, length));
                film.Unlock()?;
                film.SetCurrentLength(length as u32)?;
            }
            self.film = Some(film);
            Ok(())
        }
    }

    impl Recording for Studio {
        fn size(&self) -> (u32, u32) {
            self.size
        }

        fn picture(&mut self) -> Result<View> {
            // Windows may give the number of a closed window to a new one.
            let same =
                unsafe { IsWindow(Some(self.window)) }.as_bool() && Some(&screen::process_of(self.window)) == self.home.processes.first();
            // The frame of a Store app outlives its content.
            if !same || self.programs.iter().any(has_ended) {
                return Ok(View::Gone);
            }
            if self.film.is_some() && out_of_sight(self.window) {
                self.repeat()?;
                return Ok(View::Minimized);
            }
            let Ok(bounds) = screen::bounds(self.window) else { return Ok(View::Gone) };
            let mut changed = match self.stream.refresh(&self.gpu, &mut self.picture) {
                Err(_) if !unsafe { IsWindow(Some(self.window)) }.as_bool() => return Ok(View::Gone),
                result => result?,
            };
            changed |= self.look_at_parts(bounds);
            if changed || self.film.is_none() {
                self.draw().map_err(|error| refused("A picture of the video could not be made.", error))?;
            }
            self.repeat()?;
            Ok(View::Window(bounds))
        }

        fn repeat(&mut self) -> Result<()> {
            match &self.film {
                Some(film) => self.encoder.add(film),
                None => Ok(()),
            }
        }

        fn finish(self: Box<Self>) -> Result<()> {
            let Self { ears, stream, parts, painter, encoder, film, _media, _clock, _runtime, gpu, .. } = *self;
            drop((ears, stream, parts, painter, film));
            let result = encoder.finish();
            drop((gpu, _media, _clock, _runtime));
            result
        }
    }

    fn check_size(width: i32, height: i32) -> Result<(u32, u32)> {
        film_size(width, height).ok_or_else(|| {
            let message = format!("A window of {width}x{height} is too small for a video. Nothing was recorded. Make it larger first.");
            Error::new(ErrorKind::Unsupported, message)
        })
    }

    fn handle(window: u64) -> HWND {
        HWND(window as usize as *mut _)
    }

    fn number(window: HWND) -> u64 {
        window.0 as usize as u64
    }

    fn drawn_by(window: HWND) -> (u32, u32) {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        (process, thread)
    }

    fn home(window: HWND) -> Home {
        let content = unsafe { FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None) }.ok();
        let both = std::iter::once(window).chain(content.filter(|content| !content.is_invalid()));
        let (processes, threads) = both.map(drawn_by).unzip();
        Home { window: number(window), processes, threads }
    }

    /// A program that may not be watched counts as running.
    fn programs(home: &Home) -> Vec<Owned<HANDLE>> {
        let open = |process: &u32| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, *process).ok().map(|open| Owned::new(open)) };
        home.processes.iter().filter_map(open).collect()
    }

    fn has_ended(program: &Owned<HANDLE>) -> bool {
        unsafe { WaitForSingleObject(**program, 0) == WAIT_OBJECT_0 }
    }

    /// Minimized, hidden by its app, or on another virtual desktop.
    fn out_of_sight(window: HWND) -> bool {
        unsafe { IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() || screen::cloaked(window) }
    }

    fn windows_above(home: &Home) -> Vec<Above> {
        let Ok(all) = screen::top_windows() else { return Vec::new() };
        let Some(place) = all.iter().position(|window| number(*window) == home.window) else { return Vec::new() };
        let seen = |window: &HWND| {
            let window = *window;
            let (process, thread) = drawn_by(window);
            if !home.processes.contains(&process) || out_of_sight(window) {
                return None;
            }
            let style = WINDOW_STYLE(unsafe { GetWindowLongPtrW(window, GWL_STYLE) } as u32);
            let extended = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32);
            let off_taskbar = extended.contains(WS_EX_TOOLWINDOW) || extended.contains(WS_EX_NOACTIVATE);
            let helper = off_taskbar && !extended.contains(WS_EX_APPWINDOW) && !style.contains(WS_CAPTION);
            let mut owner = last_owner(window);
            if helper && owner == window {
                owner = opened_from(thread).unwrap_or(window);
            }
            let bounds = screen::bounds(window).ok()?;
            Some(Above { window: number(window), owner: number(owner), process, thread, helper, bounds })
        };
        all[..place].iter().filter_map(seen).collect()
    }

    fn last_owner(window: HWND) -> HWND {
        unsafe { GetAncestor(window, GA_ROOTOWNER) }
    }

    /// Where the open menu of a thread belongs. Without one, the window that is in use there: only that one opens lists.
    fn opened_from(thread: u32) -> Option<HWND> {
        let mut about = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        unsafe { GetGUIThreadInfo(thread, &mut about) }.ok()?;
        let from = if about.hwndMenuOwner.is_invalid() { about.hwndActive } else { about.hwndMenuOwner };
        Some(last_owner(from)).filter(|from| !from.is_invalid())
    }

    static NO_BORDER: AtomicBool = AtomicBool::new(false);

    /// Leaves out the yellow frame that Windows draws around a recorded window. Older versions always draw it. Nobody
    /// waits for the answer, which can take a second.
    fn ask_for_no_border() {
        static ASKED: Once = Once::new();
        let ask = || {
            let _runtime = Runtime::enter();
            let Ok(asked) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) else { return };
            let started = Instant::now();
            while asked.Status().is_ok_and(|status| status.0 == 0) && started.elapsed() < Duration::from_secs(60) {
                thread::sleep(Duration::from_millis(20));
            }
            NO_BORDER.store(true, Ordering::Relaxed);
        };
        ASKED.call_once(|| drop(thread::Builder::new().name("border of the recording".into()).spawn(ask)));
    }

    /// How long each stage of the last start took.
    static STAGES: Mutex<Vec<(String, Duration)>> = Mutex::new(Vec::new());

    fn took(stage: &str, since: Instant) {
        lock(&STAGES).push((stage.to_owned(), since.elapsed()));
    }

    fn timed<T>(stage: &str, work: impl FnOnce() -> T) -> T {
        let since = Instant::now();
        let result = work();
        took(stage, since);
        result
    }

    /// For `examples/check_record.rs`.
    pub fn start_times() -> Vec<(String, Duration)> {
        lock(&STAGES).clone()
    }

    struct Runtime(bool);

    impl Runtime {
        fn enter() -> Self {
            // Fails on a thread that already runs in another way, which serves just as well.
            Self(unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok())
        }
    }

    impl Drop for Runtime {
        fn drop(&mut self) {
            if self.0 {
                unsafe { RoUninitialize() };
            }
        }
    }

    /// Otherwise Windows wakes a waiting thread up to 16 milliseconds late.
    struct FineClock;

    impl FineClock {
        fn start() -> Self {
            unsafe { timeBeginPeriod(1) };
            Self
        }
    }

    impl Drop for FineClock {
        fn drop(&mut self) {
            unsafe { timeEndPeriod(1) };
        }
    }

    struct Gpu {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        runtime: IDirect3DDevice,
    }

    impl Gpu {
        fn new() -> windows::core::Result<Self> {
            let open = |kind| -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
                let (mut device, mut context) = (None::<ID3D11Device>, None::<ID3D11DeviceContext>);
                let (null, null_mut, flags) = (std::ptr::null(), std::ptr::null_mut(), D3D11_CREATE_DEVICE_BGRA_SUPPORT);
                let (to_device, to_context) = ((&raw mut device).cast(), (&raw mut context).cast());
                unsafe {
                    D3D11CreateDevice(
                        null_mut,
                        kind,
                        HMODULE::default(),
                        flags,
                        null,
                        0,
                        D3D11_SDK_VERSION,
                        to_device,
                        null_mut.cast(),
                        to_context,
                    )
                }?;
                device.zip(context).ok_or_else(|| E_FAIL.into())
            };
            // The second one needs no graphics card.
            let (device, context) = open(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| open(D3D_DRIVER_TYPE_WARP))?;
            unsafe {
                // Windows fills the pictures from threads of its own.
                let _ = context.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
                let graphics = device.cast::<IDXGIDevice>()?;
                let runtime: IInspectable = made(|out| CreateDirect3D11DeviceFromDXGIDevice(graphics.as_raw(), out))?;
                let runtime = runtime.cast()?;
                Ok(Self { device, context, runtime })
            }
        }
    }

    type Slot = Arc<Mutex<Option<Direct3D11CaptureFrame>>>;

    /// The pictures of one window, as Windows gives them.
    struct Stream {
        window: HWND,
        pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
        arrival: i64,
        newest: Slot,
        /// Of the pictures that Windows fills. The window may be smaller.
        room: SizeInt32,
        readable: Option<(ID3D11Texture2D, (u32, u32))>,
        cursor: bool,
        bordered: bool,
        /// Since when a picture is due that is not cut off.
        due: Option<Instant>,
    }

    impl Stream {
        fn start(gpu: &Gpu, window: HWND, cursor: bool) -> Result<Self> {
            let failed = |error| refused("Windows does not let this window be recorded. Nothing was recorded.", error);
            let (pool, session, room) = Self::prepare(gpu, window).map_err(failed)?;
            if session.SetIsCursorCaptureEnabled(cursor).is_err() && !cursor {
                let message =
                    "This version of Windows cannot leave the pointer out. Nothing was recorded. Pass cursor: true to record with it.";
                return Err(Error::new(ErrorKind::Unsupported, message));
            }
            let bordered = !NO_BORDER.load(Ordering::Relaxed);
            let _ = session.SetIsBorderRequired(false);
            let newest = Slot::default();
            let slot = newest.clone();
            let keep = move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _: windows::core::Ref<windows::core::IInspectable>| {
                let Some(pool) = pool.as_ref() else { return Ok(()) };
                while let Ok(frame) = pool.TryGetNextFrame() {
                    let old = lock(&slot).replace(frame);
                    give_back(old);
                }
                Ok(())
            };
            let arrival = pool.FrameArrived(&windows::Foundation::TypedEventHandler::new(keep)).map_err(failed)?;
            let stream = Self { window, pool, session, arrival, newest, room, readable: None, cursor, bordered, due: None };
            stream.session.StartCapture().map_err(failed)?;
            Ok(stream)
        }

        fn prepare(gpu: &Gpu, window: HWND) -> windows::core::Result<(Direct3D11CaptureFramePool, GraphicsCaptureSession, SizeInt32)> {
            let items = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = unsafe { items.CreateForWindow(window) }?;
            let size = item.Size()?;
            let size = SizeInt32 { Width: size.Width.max(1), Height: size.Height.max(1) };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&gpu.runtime, FORMAT, PICTURES_HELD, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            Ok((pool, session, size))
        }

        /// Whether there is a new picture.
        fn refresh(&mut self, gpu: &Gpu, picture: &mut Picture) -> Result<bool> {
            let failed = |error| refused("The picture of the window could not be read.", error);
            if self.bordered && NO_BORDER.load(Ordering::Relaxed) {
                self.bordered = false;
                let _ = self.session.SetIsBorderRequired(false);
            }
            let newest = lock(&self.newest).take();
            let Some(frame) = newest else {
                if self.due.is_some_and(|since| since.elapsed() > STILL) {
                    self.due = None;
                    if let Ok(other) = Self::start(gpu, self.window, self.cursor) {
                        *self = other;
                    }
                }
                return Ok(false);
            };
            let size = frame.ContentSize().map_err(failed)?;
            let read = self.read(gpu, &frame, size, picture);
            give_back(Some(frame));
            let read = read.map_err(failed)?;
            if read {
                self.due = None;
            }
            if size.Width > self.room.Width || size.Height > self.room.Height {
                // The window grew, and this picture is cut off. With some room to spare, not every step of the mouse
                // that pulls its edge costs a picture.
                let more = |new: i32, old: i32| if new > old { new + 200 } else { old };
                self.room = SizeInt32 { Width: more(size.Width, self.room.Width), Height: more(size.Height, self.room.Height) };
                self.pool.Recreate(&gpu.runtime, FORMAT, PICTURES_HELD, self.room).map_err(failed)?;
                self.due = Some(Instant::now());
            }
            Ok(read)
        }

        fn read(
            &mut self,
            gpu: &Gpu,
            frame: &Direct3D11CaptureFrame,
            size: SizeInt32,
            picture: &mut Picture,
        ) -> windows::core::Result<bool> {
            let (width, height) = (size.Width.max(0) as u32, size.Height.max(0) as u32);
            unsafe {
                let texture: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                let mut about = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut about);
                if width == 0 || height == 0 || width > about.Width || height > about.Height {
                    return Ok(false);
                }
                let fits = |(_, room): &(ID3D11Texture2D, (u32, u32))| *room == (about.Width, about.Height);
                if !self.readable.as_ref().is_some_and(fits) {
                    let room = (about.Width, about.Height);
                    about.Usage = D3D11_USAGE_STAGING;
                    about.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    (about.BindFlags, about.MiscFlags) = (0, 0);
                    let mut made = None;
                    gpu.device.CreateTexture2D(&about, None, Some(&mut made))?;
                    self.readable = made.map(|made| (made, room));
                }
                let Some((readable, _)) = &self.readable else { return Ok(false) };
                gpu.context.CopyResource(readable, &texture);
                let mut open = D3D11_MAPPED_SUBRESOURCE::default();
                // Waits until the copy is made.
                gpu.context.Map(readable, 0, D3D11_MAP_READ, 0, Some(&mut open))?;
                let row = open.RowPitch as usize;
                let length = row * (height as usize - 1) + width as usize * 4;
                picture.take(width as usize, height as usize, row, std::slice::from_raw_parts(open.pData.cast(), length));
                gpu.context.Unmap(readable, 0);
            }
            Ok(true)
        }
    }

    /// Without this, Windows would stop filling new pictures.
    fn give_back(frame: Option<Direct3D11CaptureFrame>) {
        if let Some(frame) = frame {
            let _ = frame.Close();
        }
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            let _ = self.session.Close();
            let _ = self.pool.RemoveFrameArrived(self.arrival);
            let _ = self.pool.Close();
            give_back(lock(&self.newest).take());
        }
    }

    /// A menu, list, tip or dialog on the window.
    struct Part {
        window: u64,
        /// `None` when the app has to draw it.
        stream: Option<Stream>,
        /// Empty until there is one.
        picture: Picture,
    }

    #[derive(Default)]
    struct Desk {
        wanted: Vec<u64>,
        done: Vec<(u64, Picture)>,
        end: bool,
    }

    /// Asks apps to draw their menus. On a thread of its own, because an app that hangs would keep it waiting.
    struct Painter(Arc<(Mutex<Desk>, Condvar)>);

    impl Painter {
        fn start() -> Option<Self> {
            let shared: Arc<(Mutex<Desk>, Condvar)> = Arc::default();
            let own = shared.clone();
            let paint = move || {
                let desktop = Desktop::default();
                let (desk, bell) = &*own;
                loop {
                    let mut open = lock(desk);
                    while open.wanted.is_empty() && !open.end {
                        open = bell.wait(open).unwrap_or_else(PoisonError::into_inner);
                    }
                    if open.end {
                        return;
                    }
                    let wanted = std::mem::take(&mut open.wanted);
                    drop(open);
                    for window in wanted {
                        let Ok(image) = desktop.capture_window(WindowId(window)) else { continue };
                        let mut picture = Picture { width: image.width as usize, height: image.height as usize, bytes: image.bgrx };
                        let look = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(handle(window), GWL_EXSTYLE) } as u32);
                        picture.make_solid(look.contains(WS_EX_LAYERED));
                        let mut open = lock(desk);
                        open.done.retain(|(known, _)| *known != window);
                        open.done.push((window, picture));
                    }
                    thread::sleep(DRAWN_APART);
                }
            };
            thread::Builder::new().name("menus of the recording".into()).spawn(paint).ok()?;
            Some(Self(shared))
        }

        /// Returns what is ready by now.
        fn ask_for(&self, windows: Vec<u64>) -> Vec<(u64, Picture)> {
            let mut desk = lock(&self.0.0);
            desk.wanted = windows;
            self.0.1.notify_one();
            std::mem::take(&mut desk.done)
        }
    }

    impl Drop for Painter {
        fn drop(&mut self) {
            lock(&self.0.0).end = true;
            self.0.1.notify_one();
        }
    }

    // These functions are only looked up when a recording begins. Some editions of Windows come without Media Foundation,
    // and Zerzura has to start there all the same. The library for Direct3D brings another one along, for which Windows
    // looks next to the program first while that starts. See `LoadConfiguration`.
    macro_rules! looked_up {
        ($library:literal: $(fn $name:ident($($argument:ident: $kind:ty),*);)*) => {
            $(
                #[allow(non_snake_case, clippy::too_many_arguments)]
                unsafe fn $name($($argument: $kind),*) -> windows::core::Result<()> {
                    static FOUND: OnceLock<Option<Function>> = OnceLock::new();
                    let name = concat!(stringify!($name), "\0");
                    let Some(found) = *FOUND.get_or_init(|| look_up(w!($library), PCSTR(name.as_ptr()))) else {
                        return Err(ERROR_PROC_NOT_FOUND.to_hresult().into());
                    };
                    unsafe {
                        let found: unsafe extern "system" fn($($kind),*) -> HRESULT = std::mem::transmute(found);
                        found($($argument),*).ok()
                    }
                }
            )*
        };
    }

    type Out = *mut *mut c_void;

    looked_up! { "d3d11.dll":
        fn D3D11CreateDevice(
            adapter: *mut c_void,
            kind: D3D_DRIVER_TYPE,
            software: HMODULE,
            flags: D3D11_CREATE_DEVICE_FLAG,
            levels: *const D3D_FEATURE_LEVEL,
            number_of_levels: u32,
            version: u32,
            device: Out,
            level: *mut D3D_FEATURE_LEVEL,
            context: Out
        );
        fn CreateDirect3D11DeviceFromDXGIDevice(graphics: *mut c_void, device: Out);
    }
    looked_up! { "mfplat.dll":
        fn MFStartup(version: u32, flags: u32);
        fn MFShutdown();
        fn MFCreateAttributes(attributes: Out, size: u32);
        fn MFCreateMediaType(kind: Out);
        fn MFCreateMemoryBuffer(length: u32, buffer: Out);
        fn MFCreateSample(sample: Out);
        fn MFCreateFile(access: MF_FILE_ACCESSMODE, open: MF_FILE_OPENMODE, flags: MF_FILE_FLAGS, path: PCWSTR, stream: Out);
    }
    looked_up! { "mfreadwrite.dll":
        fn MFCreateSinkWriterFromURL(url: PCWSTR, stream: *mut c_void, attributes: *mut c_void, writer: Out);
    }

    /// Takes what a function put into its last argument.
    fn made<T: Interface>(make: impl FnOnce(Out) -> windows::core::Result<()>) -> windows::core::Result<T> {
        let mut found: Option<T> = None;
        make((&raw mut found).cast())?;
        found.ok_or_else(|| E_POINTER.into())
    }

    fn new_buffer(length: u32) -> windows::core::Result<IMFMediaBuffer> {
        made(|out| unsafe { MFCreateMemoryBuffer(length, out) })
    }

    fn new_attributes() -> windows::core::Result<IMFAttributes> {
        made(|out| unsafe { MFCreateAttributes(out, 4) })
    }

    struct Media;

    impl Media {
        fn start() -> Result<Self> {
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map(|()| Self).map_err(|error| {
                if error.code() != ERROR_PROC_NOT_FOUND.to_hresult() {
                    return refused("Videos cannot be made now. Nothing was recorded.", error);
                }
                let message = "This edition of Windows cannot make videos yet. Nothing was recorded. The user can add the \
                               Media Feature Pack in the settings of Windows, under optional features.";
                Error::new(ErrorKind::Unsupported, message)
            })
        }
    }

    impl Drop for Media {
        fn drop(&mut self) {
            let _ = unsafe { MFShutdown() };
        }
    }

    /// The encoder goes first.
    struct Ready {
        encoder: Encoder,
        media: Media,
    }

    // Everything that Media Foundation makes can be used by any thread.
    unsafe impl Send for Ready {}

    /// Gets the encoder ready while the first picture is on its way, because each takes a while. If it is given up, it
    /// leaves no file behind.
    struct Preparing(Option<JoinHandle<Result<Ready>>>);

    impl Preparing {
        fn start(path: &Path, size: (u32, u32)) -> Result<Self> {
            let path = path.to_owned();
            let prepare = move || {
                let _runtime = Runtime::enter();
                let media = Media::start()?;
                let encoder = Encoder::open(&path, size, 0).map_err(not_started)?;
                Ok(Ready { encoder, media })
            };
            let thread = thread::Builder::new().name("encoder of the recording".into()).spawn(prepare);
            let thread = thread.map_err(|error| Error::new(ErrorKind::Failed, format!("Nothing was recorded: {error}.")))?;
            Ok(Self(Some(thread)))
        }

        /// `size` is that of the first picture, which may differ a little from what was measured.
        fn finished(mut self, audience: &dyn Audience, path: &Path, size: (u32, u32)) -> Result<Ready> {
            while self.0.as_ref().is_some_and(|thread| !thread.is_finished()) {
                if !audience.go_on() {
                    return Err(Error::stopped());
                }
                thread::sleep(Duration::from_millis(5));
            }
            let ready = self.0.take().and_then(|thread| thread.join().ok());
            let mut ready = ready.unwrap_or_else(|| Err(not_started(E_FAIL.into())))?;
            if ready.encoder.size != size {
                ready.encoder.discard();
                ready.encoder = Encoder::open(path, size, 0).map_err(not_started)?;
            }
            Ok(ready)
        }
    }

    impl Drop for Preparing {
        fn drop(&mut self) {
            if let Some(Ok(Ok(ready))) = self.0.take().map(JoinHandle::join) {
                ready.encoder.discard();
            }
        }
    }

    fn not_started(error: windows::core::Error) -> Error {
        refused("The video file could not be started. Nothing was recorded.", error)
    }

    struct Encoder {
        writer: IMFSinkWriter,
        stream: IMFByteStream,
        path: PathBuf,
        size: (u32, u32),
        index: u32,
        pictures: u64,
        way: usize,
    }

    /// Whether the graphics card does the work, and whether the video says which colors it has. Without that, players
    /// take the ones that are used here for everything but small videos.
    const WAYS: [(&str, bool, bool); 3] =
        [("the fast encoder", true, true), ("the slow encoder", false, true), ("the slow encoder without colors", false, false)];

    impl Encoder {
        /// Tries one way after the other, from this one on.
        fn open(path: &Path, size: (u32, u32), first: usize) -> windows::core::Result<Self> {
            let mut result = Err(E_FAIL.into());
            for way in first..WAYS.len() {
                result = Self::with(path, size, way);
                if result.is_ok() {
                    break;
                }
            }
            result
        }

        fn with(path: &Path, size: (u32, u32), way: usize) -> windows::core::Result<Self> {
            let name = HSTRING::from(path);
            let stream: IMFByteStream = made(|out| {
                as_usual(|| unsafe {
                    MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_FAIL_IF_EXIST, MF_FILEFLAGS_NONE, PCWSTR(name.as_ptr()), out)
                })
            })?;
            match timed(WAYS[way].0, || unsafe { Self::prepare(&stream, size, WAYS[way]) }) {
                Ok((writer, index)) => Ok(Self { writer, stream, path: path.into(), size, index, pictures: 0, way }),
                Err(error) => {
                    // The file is ours: it did not exist a moment ago.
                    let _ = unsafe { stream.Close() };
                    drop(stream);
                    let _ = as_usual(|| fs::remove_file(path));
                    Err(error)
                }
            }
        }

        unsafe fn prepare(
            stream: &IMFByteStream,
            size: (u32, u32),
            (_, hardware, colors): (&str, bool, bool),
        ) -> windows::core::Result<(IMFSinkWriter, u32)> {
            let both = |first: u32, second: u32| u64::from(first) << 32 | u64::from(second);
            let kind = |format: &windows::core::GUID| unsafe {
                let kind: IMFMediaType = made(|out| MFCreateMediaType(out))?;
                kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                kind.SetGUID(&MF_MT_SUBTYPE, format)?;
                kind.SetUINT64(&MF_MT_FRAME_SIZE, both(size.0, size.1))?;
                kind.SetUINT64(&MF_MT_FRAME_RATE, both(zerzura_core::record::PICTURES_PER_SECOND as u32, 1))?;
                kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, both(1, 1))?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                if colors {
                    kind.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                    kind.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                    kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                    kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                }
                windows::core::Result::Ok(kind)
            };
            unsafe {
                let about = new_attributes()?;
                // From the name of the file, which has no usual ending yet, Windows could not tell.
                about.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
                about.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware.into())?;
                let writer: IMFSinkWriter = made(|out| MFCreateSinkWriterFromURL(PCWSTR::null(), stream.as_raw(), about.as_raw(), out))?;

                let output = kind(&MFVideoFormat_H264)?;
                output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate(size))?;
                output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
                let index = writer.AddStream(&output)?;

                let input = kind(&MFVideoFormat_NV12)?;
                input.SetUINT32(&MF_MT_DEFAULT_STRIDE, size.0)?;
                // A whole picture every two seconds, so that an editor can jump to any place quickly.
                let wishes = new_attributes()?;
                wishes.SetUINT32(&CODECAPI_AVEncMPVGOPSize, 2 * zerzura_core::record::PICTURES_PER_SECOND as u32)?;
                writer.SetInputMediaType(index, &input, &wishes).or_else(|_| writer.SetInputMediaType(index, &input, None))?;
                writer.BeginWriting()?;
                Ok((writer, index))
            }
        }

        /// Waits while the encoder has enough to do, so pictures never pile up.
        fn add(&mut self, film: &IMFMediaBuffer) -> Result<()> {
            let mut result = self.write(film);
            if result.is_err() && self.pictures == 0 {
                // A graphics card can promise more than it does.
                self.discard();
                if let Ok(other) = Self::open(&self.path, self.size, self.way + 1) {
                    *self = other;
                    result = self.write(film);
                }
            }
            self.pictures += 1;
            result.map_err(|error| refused("The video could not be written.", error))
        }

        fn write(&self, film: &IMFMediaBuffer) -> windows::core::Result<()> {
            let (start, end) = (time_of(self.pictures), time_of(self.pictures + 1));
            unsafe {
                let sample: IMFSample = made(|out| MFCreateSample(out))?;
                sample.AddBuffer(film)?;
                sample.SetSampleTime(start)?;
                sample.SetSampleDuration(end - start)?;
                self.writer.WriteSample(self.index, &sample)
            }
        }

        fn discard(&self) {
            let _ = unsafe { self.stream.Close() };
            let _ = as_usual(|| fs::remove_file(&self.path));
        }

        fn finish(self) -> Result<()> {
            // What closing the file says afterwards means nothing: the writer was first, and so it is a wrong parameter.
            unsafe { self.writer.Finalize() }.map_err(|error| refused("The video could not be completed.", error))
        }
    }

    impl Drop for Encoder {
        fn drop(&mut self) {
            // Without `finish` the writer does not do this, and nobody could rename or remove the file.
            let _ = unsafe { self.stream.Close() };
        }
    }

    type Family = Arc<Mutex<Vec<u64>>>;

    static ENDING: Mutex<Option<Arc<dyn Audience>>> = Mutex::new(None);
    /// The hidden window of the running recording.
    static LISTENING: AtomicIsize = AtomicIsize::new(0);

    /// To be called for characters that are sent without a key. Windows tells no listener about those.
    pub fn typed() {
        let window = LISTENING.load(Ordering::Relaxed);
        if window != 0 {
            let _ = unsafe { PostMessageW(Some(handle(window as u64)), TYPED, WPARAM(0), LPARAM(0)) };
        }
    }

    thread_local! {
        static LISTENER: RefCell<Option<Arc<dyn Audience>>> = const { RefCell::new(None) };
    }

    /// Follows the mouse, and notices that the program is about to end.
    struct Ears(HWND);

    impl Ears {
        fn open(audience: Arc<dyn Audience>, family: Family) -> Result<Self> {
            static FOR_GOOD: Once = Once::new();
            // Never taken back: that could wait for the very moment in which the program ends.
            FOR_GOOD.call_once(|| drop(unsafe { SetConsoleCtrlHandler(Some(program_ends), true) }));

            let (tell, told) = mpsc::channel();
            let for_later = audience.clone();
            let listen = move || {
                let window = match hidden_window() {
                    Ok(window) => window,
                    Err(error) => return drop(tell.send(Err(error))),
                };
                LISTENER.set(Some(audience.clone()));
                let _ = tell.send(Ok(number(window)));
                listen(&*audience, &family);
                LISTENER.set(None);
                let _ = unsafe { DestroyWindow(window) };
            };
            let failed = |error| refused("The mouse cannot be followed. Nothing was recorded.", error);
            thread::Builder::new()
                .name("pointer of the recording".into())
                .spawn(listen)
                .map_err(|error| Error::new(ErrorKind::Failed, format!("Nothing was recorded: {error}.")))?;
            let window = told.recv().unwrap_or_else(|_| Err(E_FAIL.into())).map_err(failed)?;
            *lock(&ENDING) = Some(for_later);
            LISTENING.store(window as isize, Ordering::Relaxed);
            Ok(Self(handle(window)))
        }
    }

    impl Drop for Ears {
        fn drop(&mut self) {
            *lock(&ENDING) = None;
            LISTENING.store(0, Ordering::Relaxed);
            // Done here and not by the thread, which could still be busy when the next recording begins. For the same
            // reason nobody waits for it.
            let _ = follow(None);
            let _ = unsafe { PostMessageW(Some(self.0), END, WPARAM(0), LPARAM(0)) };
        }
    }

    fn follow(window: Option<HWND>) -> windows::core::Result<()> {
        let flags = if window.is_some() { RIDEV_INPUTSINK } else { RIDEV_REMOVE };
        let device = |usage| RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: flags, hwndTarget: window.unwrap_or_default() };
        // The mouse and the keyboard.
        unsafe { RegisterRawInputDevices(&[device(2), device(6)], size_of::<RAWINPUTDEVICE>() as u32) }
    }

    unsafe extern "system" fn program_ends(_: u32) -> BOOL {
        let audience = lock(&ENDING).clone();
        if let Some(audience) = audience {
            audience.leave();
        }
        FALSE
    }

    /// Not one for messages only: those do not hear that the user signs out.
    fn hidden_window() -> windows::core::Result<HWND> {
        let name = w!("ZerzuraRecording");
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: name, ..Default::default() };
            // Fails from the second recording on, when it already exists.
            RegisterClassW(&class);
            let look = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let window = CreateWindowExW(look, name, None, WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
            follow(Some(window)).inspect_err(|_| drop(DestroyWindow(window)))?;
            Ok(window)
        }
    }

    unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let ends = message == WM_CLOSE || (message == WM_ENDSESSION && w.0 != 0);
        if ends {
            let audience = LISTENER.with_borrow(|audience| audience.clone());
            if let Some(audience) = audience {
                audience.leave();
            }
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(window, message, w, l) }
    }

    fn listen(audience: &dyn Audience, family: &Family) {
        let belongs = |window: Option<HWND>| window.is_some_and(|window| lock(family).contains(&number(window)));
        let over = |at: Point| belongs(screen::window_under(at));
        let mut known: Option<(Point, bool)> = None;
        let mut next = Instant::now();
        loop {
            let wait = next.saturating_duration_since(Instant::now());
            unsafe { MsgWaitForMultipleObjectsEx(None, wait.as_millis() as u32 + 1, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == END || message.message == WM_QUIT {
                    return;
                }
                let at = Point { x: message.pt.x, y: message.pt.y };
                let heard = match message.message {
                    WM_INPUT => heard(HRAWINPUT(message.lParam.0 as *mut _)),
                    TYPED => Heard::Keyboard,
                    _ => Heard::Nothing,
                };
                match heard {
                    Heard::Keyboard if belongs(screen::in_front()) => audience.happened(Instant::now(), Happening::Typing),
                    Heard::Mouse { flags, data } if flags != 0 => {
                        let (now, over) = (Instant::now(), over(at));
                        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
                        for (button, press) in presses(flags, swapped) {
                            audience.happened(now, Happening::Button { button, press, at, over });
                        }
                        if let Some((vertical, horizontal)) = wheel(flags, data) {
                            audience.happened(now, Happening::Wheel { vertical, horizontal, at, over });
                        }
                    }
                    _ => {}
                }
                unsafe { DispatchMessageW(&message) };
            }
            let now = Instant::now();
            if now >= next {
                next = now + LOOK_AT_POINTER;
                let mut at = POINT::default();
                if unsafe { GetCursorPos(&mut at) }.is_ok() {
                    let at = Point { x: at.x, y: at.y };
                    let place = (at, over(at));
                    if known != Some(place) {
                        known = Some(place);
                        audience.happened(now, Happening::Pointer { at, over: place.1 });
                    }
                }
            }
        }
    }

    enum Heard {
        Mouse { flags: u16, data: u16 },
        Keyboard,
        Nothing,
    }

    fn heard(input: HRAWINPUT) -> Heard {
        let header_size = size_of::<RAWINPUTHEADER>() as u32;
        let mut header = RAWINPUTHEADER::default();
        let mut size = header_size;
        let read = unsafe { GetRawInputData(input, RID_HEADER, Some((&raw mut header).cast()), &mut size, header_size) };
        if read == u32::MAX {
            return Heard::Nothing;
        }
        if header.dwType == RIM_TYPEKEYBOARD.0 {
            // Which key it was is not even read.
            return Heard::Keyboard;
        }
        if header.dwType != RIM_TYPEMOUSE.0 {
            return Heard::Nothing;
        }
        let mut input_read = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = unsafe { GetRawInputData(input, RID_INPUT, Some((&raw mut input_read).cast()), &mut size, header_size) };
        if read == u32::MAX {
            return Heard::Nothing;
        }
        let buttons = unsafe { input_read.data.mouse.Anonymous.Anonymous };
        Heard::Mouse { flags: buttons.usButtonFlags, data: buttons.usButtonData }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 4] = [255; 4];
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const RED: [u8; 4] = [0, 0, 255, 255];

    fn plain(width: usize, height: usize, color: [u8; 4]) -> Picture {
        Picture { width, height, bytes: color.repeat(width * height) }
    }

    fn at(picture: &Picture, x: usize, y: usize) -> [u8; 4] {
        let start = (y * picture.width + x) * 4;
        picture.bytes[start..start + 4].try_into().unwrap()
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    #[test]
    fn rows_are_taken_without_what_lies_between_them() {
        let memory = [1, 1, 1, 1, 2, 2, 2, 2, 9, 9, 9, 9, 3, 3, 3, 3, 4, 4, 4, 4];
        let mut picture = plain(5, 5, WHITE);
        picture.take(2, 2, 12, &memory);
        assert_eq!(picture, Picture { width: 2, height: 2, bytes: [[1; 4], [2; 4], [3; 4], [4; 4]].concat() });
    }

    #[test]
    fn a_menu_covers_its_place_and_is_cut_off_at_the_edge() {
        let mut window = plain(10, 8, WHITE);
        window.lay(&plain(4, 4, RED), Point { x: 8, y: -2 });
        for y in 0..8 {
            for x in 0..10 {
                assert_eq!(at(&window, x, y), if x >= 8 && y < 2 { RED } else { WHITE }, "{x},{y}");
            }
        }
        for outside in [(10, 0), (0, 8), (-4, 0), (0, -4), (i32::MAX, i32::MIN)] {
            let before = window.clone();
            window.lay(&plain(4, 4, BLACK), Point { x: outside.0, y: outside.1 });
            assert_eq!(window, before, "{outside:?}");
        }
    }

    #[test]
    fn what_shines_through_is_mixed() {
        let mut window = plain(2, 1, WHITE);
        window.lay(&Picture { width: 2, height: 1, bytes: vec![0, 0, 128, 128, 0, 0, 0, 0] }, Point { x: 0, y: 0 });
        assert_eq!((at(&window, 0, 0), at(&window, 1, 0)), ([127, 127, 255, 255], WHITE));
    }

    #[test]
    fn only_the_corners_of_a_drawn_menu_can_be_empty() {
        let mut menu = plain(40, 40, [0; 4]);
        menu.bytes[4..8].copy_from_slice(&[7, 7, 7, 0]);
        menu.make_solid(false);
        assert_eq!((at(&menu, 0, 0), at(&menu, 1, 0), at(&menu, 39, 39)), ([0; 4], [7, 7, 7, 255], [0; 4]));
        assert_eq!((at(&menu, 20, 0), at(&menu, 0, 20), at(&menu, 20, 20)), (BLACK, BLACK, BLACK));
    }

    #[test]
    fn an_overlay_does_not_turn_the_window_black() {
        let mut overlay = plain(40, 40, [0; 4]);
        overlay.bytes[20 * 40 * 4..][..8].copy_from_slice(&[9, 9, 9, 100, 9, 9, 9, 0]);
        overlay.make_solid(true);
        assert_eq!((at(&overlay, 0, 20), at(&overlay, 1, 20)), ([9, 9, 9, 100], [9, 9, 9, 255]));
        assert_eq!((at(&overlay, 20, 20), at(&overlay, 0, 0)), ([0; 4], [0; 4]));
        // A tip with black letters in it.
        let mut tip = plain(40, 40, [250, 250, 250, 0]);
        tip.bytes[20 * 40 * 4..][..400].fill(0);
        tip.make_solid(true);
        assert_eq!((at(&tip, 5, 20), at(&tip, 5, 30)), (BLACK, [250, 250, 250, 255]));
    }

    #[test]
    fn another_size_keeps_colors_and_leaves_black_beside_it() {
        for (width, height) in [(400, 100), (37, 90), (200, 100), (1, 1), (3000, 2000)] {
            let shown = fit((200, 100), (width, height));
            let picture = plain(width as usize, height as usize, WHITE).resized((200, 100), shown);
            for y in 0..100 {
                for x in 0..200 {
                    let inside = shown.contains(Point { x: x as i32, y: y as i32 });
                    assert_eq!(at(&picture, x, y), if inside { WHITE } else { [0; 4] }, "{width}x{height} {x},{y}");
                }
            }
        }
    }

    #[test]
    fn white_stays_white_at_any_size() {
        for (old, new) in [(1, 5), (3, 1000), (1000, 999), (1920, 1282), (3840, 7), (5000, 3)] {
            let shares = Shares::new(old, new);
            for index in 0..new {
                assert_eq!(shares.of(index).1.iter().sum::<i32>(), 1 << SHARE_BITS, "{old} to {new}, at {index}");
            }
        }
    }

    #[test]
    fn thin_lines_survive_being_made_smaller() {
        let mut lines = plain(300, 30, BLACK);
        for (index, pixel) in lines.bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if index % 300 % 10 == 0 {
                *pixel = WHITE;
            }
        }
        let small = lines.resized((100, 10), rect(0, 0, 100, 10));
        let row: Vec<u8> = (0..100).map(|x| at(&small, x, 5)[0]).collect();
        let bright: Vec<u32> = row.chunks(10).map(|part| part.iter().map(|b| u32::from(*b)).sum()).collect();
        assert!(bright.iter().all(|sum| (220..=290).contains(sum)), "{bright:?}");
        assert!(row.iter().filter(|b| **b > 40).count() >= 30, "{row:?}");
    }

    #[test]
    fn colors_are_those_of_bt709() {
        let table = [
            ([255, 255, 255], [235, 128, 128]),
            ([0, 0, 0], [16, 128, 128]),
            ([0, 0, 255], [63, 102, 240]),
            ([0, 255, 0], [172, 42, 26]),
            ([255, 0, 0], [32, 240, 118]),
            ([128, 128, 128], [126, 128, 128]),
        ];
        for ([blue, green, red], expected) in table {
            let mut film = vec![0; film_bytes((8, 4))];
            to_video_colors(&plain(8, 4, [blue, green, red, 255]), (8, 4), &mut film);
            assert!(film[..32].iter().all(|bright| bright.abs_diff(expected[0]) <= 1), "{expected:?} {film:?}");
            let (pairs, _) = film[32..].as_chunks::<2>();
            assert_eq!(pairs.len(), 8);
            assert!(
                pairs.iter().all(|pair| pair[0].abs_diff(expected[1]) <= 1 && pair[1].abs_diff(expected[2]) <= 1),
                "{expected:?} {pairs:?}"
            );
        }
    }

    #[test]
    fn a_window_in_its_first_size_is_not_blurred() {
        // An odd size: the last row and column are left out.
        let mut window = plain(161, 121, BLACK);
        for (index, pixel) in window.bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if index % 161 % 2 == 0 {
                *pixel = WHITE;
            }
        }
        let mut film = vec![0; film_bytes((160, 120))];
        draw(&window, &[], (160, 120), &mut film);
        for (index, bright) in film[..160 * 120].iter().enumerate() {
            assert_eq!(*bright, if index % 2 == 0 { 235 } else { 16 }, "{index}");
        }
        let menu = plain(10, 10, WHITE);
        draw(&window, &[(Point { x: 20, y: 30 }, &menu)], (160, 120), &mut film);
        assert_eq!((film[30 * 160 + 21], film[29 * 160 + 21], film[30 * 160 + 31]), (235, 16, 16));
    }

    #[test]
    fn a_window_may_become_smaller_or_larger_in_one_direction_only() {
        let size = (160, 120);
        let mut film = vec![0; film_bytes(size)];
        let sizes = [1, 7, 100, 118, 119, 120, 121, 122, 140, 150, 158, 159, 160, 161, 162, 200];
        for (width, height) in sizes.iter().flat_map(|width| sizes.iter().map(move |height| (*width, *height))) {
            draw(&plain(width, height, WHITE), &[], size, &mut film);
            let shown = fit(size, (width as i32, height as i32));
            let inside = |x: i32, y: i32| shown.contains(Point { x, y });
            for (x, y) in [(0, 0), (159, 0), (0, 119), (159, 119), (80, 60), (80, 0), (0, 60)] {
                let bright = film[(y * 160 + x) as usize];
                assert_eq!(bright, if inside(x, y) { 235 } else { 16 }, "{width}x{height} at {x},{y}");
            }
        }
    }

    #[test]
    fn a_menu_goes_along_when_the_window_is_another_size_than_the_video() {
        let mut film = vec![0; film_bytes((200, 160))];
        let menu = plain(100, 80, WHITE);
        draw(&plain(400, 320, BLACK), &[(Point { x: 200, y: 160 }, &menu)], (200, 160), &mut film);
        let bright = |x: usize, y: usize| film[y * 200 + x];
        assert_eq!((bright(97, 77), bright(101, 81), bright(148, 118), bright(151, 121)), (16, 235, 235, 16));
    }

    #[test]
    fn only_menus_and_dialogs_of_the_window_belong_to_it() {
        let home = Home { window: 1, processes: vec![10, 20], threads: vec![11, 21] };
        let bounds = rect(100, 100, 500, 400);
        let menu = Above { window: 2, owner: 2, process: 10, thread: 11, helper: true, bounds: rect(120, 120, 200, 300) };
        let dialog = Above { window: 3, owner: 1, thread: 12, helper: false, ..menu };
        let of_store_app = Above { window: 4, owner: 4, process: 20, thread: 21, ..menu };
        assert_eq!(numbers(&home, bounds, &[menu, dialog, of_store_app]), [4, 3, 2], "the lowest first");
        let others = [
            ("another window of the app", Above { owner: 5, helper: false, ..menu }),
            ("a dialog of another window", Above { owner: 9, helper: false, ..menu }),
            ("a menu of another thread", Above { thread: 12, ..menu }),
            ("a menu of another window", Above { owner: 5, ..menu }),
            ("a notification", Above { process: 30, thread: 11, ..menu }),
            ("beside the window", Above { bounds: rect(500, 100, 600, 200), ..menu }),
            ("empty", Above { bounds: rect(120, 120, 120, 300), ..menu }),
        ];
        for (what, window) in others {
            assert_eq!(numbers(&home, bounds, &[window]), [0; 0], "{what}");
        }
        let many: Vec<Above> = (50..90).map(|window| Above { window, owner: window, ..menu }).collect();
        assert_eq!(numbers(&home, bounds, &many), (50..50 + MOST_PARTS as u64).rev().collect::<Vec<_>>(), "the topmost ones");
    }

    fn numbers(home: &Home, bounds: Rect, above: &[Above]) -> Vec<u64> {
        parts(home, bounds, above).iter().map(|part| part.window).collect()
    }

    #[test]
    fn the_mouse_is_understood() {
        use {MouseButton::*, Press::*};
        let all = |flags, swapped| presses(flags, swapped).collect::<Vec<_>>();
        assert_eq!(all(0x01, false), [(Left, Down)]);
        assert_eq!(all(0x02 | 0x04, false), [(Left, Up), (Right, Down)]);
        assert_eq!(all(0x01 | 0x08 | 0x10 | 0x20, true), [(Right, Down), (Left, Up), (Middle, Down), (Middle, Up)]);
        assert_eq!(all(0x0400 | 0x0040, false), []);
        assert_eq!((wheel(0x0400, 120), wheel(0x0400, (-240i16) as u16)), (Some((120, 0)), Some((-240, 0))));
        assert_eq!((wheel(0x0800, 120), wheel(0x0001, 120)), (Some((0, 120)), None));
    }

    #[test]
    fn small_letters_get_enough_bits_and_time_does_not_drift() {
        assert_eq!((bitrate((1920, 1080)), bitrate((320, 200)), bitrate((4096, 2304))), (8_000_000, 3_000_000, 24_000_000));
        assert_eq!((time_of(0), time_of(1), time_of(30), time_of(54_000)), (0, 333_333, 10_000_000, 18_000_000_000));
    }
}
