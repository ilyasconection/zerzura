//! A question to the user: one small card right above the stop button.
//!
//! It never takes the keyboard by itself, and what was being typed elsewhere can never answer it.

use std::f32::consts::FRAC_1_SQRT_2;
use std::time::{Duration, Instant};

use zerzura_core::platform::{Point, Rect};
use zerzura_core::strings::plain;
use zerzura_core::style::{
    CARD_GAP, CARD_PADDING, CARD_RADIUS, CARD_WIDTH, Color, HOVER, Palette, QUESTION_TEXT, ROW_GAP, ROW_HEIGHT, ROW_RADIUS, ROW_TEXT,
};

use crate::sign::{Drawing, line, rounded};

#[cfg(windows)]
pub(crate) use live::{Around, ask};

// Sizes of the approved example that belong to this card only.
const BORDER: f32 = 1.0;
const BELOW_QUESTION: f32 = 8.0;
const BESIDE_QUESTION: f32 = 8.0;
const INSIDE_ROW: f32 = 10.0;
const ABOVE_ROW_TEXT: f32 = 5.0;
const CLOSE: f32 = 22.0;
const CLOSE_SIGN: f32 = 10.0;
const SEND: f32 = 22.0;
const SEND_SIGN: f32 = 12.0;
const SEND_RADIUS: f32 = 5.0;
const FOCUS_WIDTH: f32 = 2.0;
const SHADOW: Color = Color(11, 16, 32);
const SHADOW_OPACITY: f32 = 0.15;
const SHADOW_DROP: f32 = 6.0;
const SHADOW_BLUR: f32 = 10.0;

/// Smaller than this is hard to read.
const SMALLEST_TEXT: f32 = 0.8;

/// Clicks and keys only count after a calm moment, because they can be meant for what was there before.
const CALM: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Choice(usize),
    /// The row to type another answer in.
    Field,
    Send,
    Close,
}

/// Where everything is, counted from the corner of the card.
#[derive(Debug, Clone, PartialEq, Default)]
struct Layout {
    width: i32,
    height: i32,
    question: Rect,
    choices: Vec<Rect>,
    close: Rect,
    field: Option<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Field {
    row: Rect,
    /// Where the typed text goes.
    text: Rect,
    send: Rect,
}

impl Layout {
    fn part_at(&self, at: Point) -> Option<Part> {
        if self.close.contains(at) {
            return Some(Part::Close);
        }
        if let Some(field) = self.field.filter(|field| field.row.contains(at)) {
            return Some(if field.send.contains(at) { Part::Send } else { Part::Field });
        }
        self.choices.iter().position(|row| row.contains(at)).map(Part::Choice)
    }

    fn area_of(&self, part: Part) -> Option<Rect> {
        match part {
            Part::Choice(index) => self.choices.get(index).copied(),
            Part::Field => self.field.map(|field| field.row),
            Part::Send => self.field.map(|field| field.send),
            Part::Close => Some(self.close),
        }
    }
}

fn span(left: i32, top: i32, width: i32, height: i32) -> Rect {
    Rect { left, top, right: left + width, bottom: top + height }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Scale {
    /// Of the screen, 1.25 for 125%.
    screen: f32,
    /// How much larger the user wants text.
    text: f32,
}

impl Scale {
    fn px(&self, size: f32) -> i32 {
        (size * self.screen).round() as i32
    }
}

/// What is measured: the question or a row, both at a given width, or a single line of the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text {
    Question,
    Choice(usize),
    Line,
}

/// Puts everything below each other. `height_of` measures text in a width.
fn arrange(width: i32, scale: Scale, choices: usize, field: bool, height_of: impl Fn(Text, i32) -> i32) -> Layout {
    let px = |size| scale.px(size);
    let edge = px(CARD_PADDING + BORDER);
    let inner = width - 2 * edge;
    let close = px(CLOSE);
    let beside = inner - close - px(BESIDE_QUESTION) + px(4.0);
    let question = span(edge, edge, beside, height_of(Text::Question, beside));
    let mut top = question.bottom.max(edge + close - px(4.0)) + px(BELOW_QUESTION);
    let least = px(ROW_HEIGHT);
    let inside = px(INSIDE_ROW);
    let mut next = |text: i32| {
        let row = span(edge, top, inner, least.max(text + 2 * px(ABOVE_ROW_TEXT)));
        top = row.bottom + px(ROW_GAP);
        row
    };
    let choices = (0..choices).map(|index| next(height_of(Text::Choice(index), inner - 2 * inside))).collect();
    let field = field.then(|| {
        let line = height_of(Text::Line, inner);
        let (row, send) = (next(line), px(SEND));
        let gap = (row.height() - send) / 2;
        let send = span(row.right - gap - send, row.top + gap, send, send);
        let text = span(row.left + inside, row.top + (row.height() - line) / 2, send.left - px(4.0) - row.left - inside, line);
        Field { row, text, send }
    });
    let height = top - px(ROW_GAP) + edge;
    Layout { width, height, question, choices, close: span(width - edge - close + px(4.0), edge - px(2.0), close, close), field }
}

/// The card as it should be when it fits: a little wider for larger text, and else wider still or with smaller text.
/// `None` when even that is not enough, because half a question must never be answered.
fn fitting(space: Rect, scale: Scale, make: impl Fn(i32, Scale) -> Layout) -> Option<(Layout, Scale)> {
    let usual = (CARD_WIDTH * scale.screen * scale.text).round();
    let mut sizes = [1.0, 0.8, 0.65, 0.5, 0.0].map(|part| (scale.text * part).max(SMALLEST_TEXT)).to_vec();
    sizes.dedup();
    let cards = sizes.into_iter().flat_map(|text| [1.0, 1.35, 1.8, 2.4].map(|wider| (text, usual * wider)));
    cards
        .map(|(text, width)| {
            let scale = Scale { text, ..scale };
            (make((width as i32).min(space.width()), scale), scale)
        })
        .find(|(layout, _)| layout.height <= space.height())
}

/// The room between the top of the work area and the stop button. The card grows upwards in it.
fn room(work_area: Rect, stop_button: Rect, scale: f32) -> Rect {
    let (gap, margin) = ((CARD_GAP * scale).round() as i32, work_area.right - stop_button.right);
    Rect { left: work_area.left + margin, top: work_area.top + margin, right: stop_button.right, bottom: stop_button.top - gap }
}

/// What is really shown. Many empty lines would push the choices off the screen, and signs that nobody can see can turn
/// the text around them.
fn tidy(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let text = plain(text);
    for line in text.trim().lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// Clicks or keys that can be meant for something else. They count from the first one after a calm moment.
struct Calm(Option<Instant>);

impl Calm {
    fn disturbed(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    fn counts(&mut self, now: Instant) -> bool {
        self.0 = self.0.filter(|last| now.duration_since(*last) < CALM).map(|_| now);
        self.0.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// Tab and the arrows pick a part of the card.
    Pick,
    /// Enter and Space press the part that was picked.
    Press,
    Escape,
    /// Shift and the like do nothing by themselves.
    Held,
    Other,
}

/// Decides which clicks and keys are really meant for the question. The card can get the keyboard while the user is still
/// typing for another window, so nothing is picked until the user does that.
struct Guard {
    clicks: Calm,
    keys: Calm,
    picked: bool,
}

impl Guard {
    fn new(now: Instant) -> Self {
        Self { clicks: Calm(Some(now)), keys: Calm(Some(now)), picked: false }
    }

    /// It got the keyboard. That can happen by chance, when another window closes.
    fn activated(&mut self, now: Instant) {
        self.keys.disturbed(now);
        self.picked = false;
    }

    /// Something else is under the pointer now.
    fn moved(&mut self, now: Instant) {
        self.clicks.disturbed(now);
    }

    /// The user clicked the field, so the keys that follow are for it.
    fn meant(&mut self) {
        self.keys = Calm(None);
        self.picked = true;
    }

    /// A letter outside the field belongs to a text that is meant for another window, and so do the keys around it.
    fn key_counts(&mut self, key: Key, in_field: bool, now: Instant) -> bool {
        if key == Key::Held {
            return true;
        }
        if !self.keys.counts(now) {
            return false;
        }
        match key {
            Key::Pick => self.picked = true,
            Key::Press | Key::Other if !self.picked || (key == Key::Other && !in_field) => {
                self.keys.disturbed(now);
                self.picked = false;
                return false;
            }
            _ => {}
        }
        true
    }

    fn click_counts(&mut self, now: Instant) -> bool {
        self.clicks.counts(now)
    }
}

/// What can change about the picture while the card is open.
#[derive(Debug, Clone, PartialEq, Default)]
struct View {
    /// How far each part went from its usual color to the one under the pointer.
    warmth: Vec<(Part, f32)>,
    focus: Option<Part>,
    typed: String,
}

impl View {
    fn warmth_of(&self, part: Part) -> f32 {
        self.warmth.iter().find(|(warm, _)| *warm == part).map_or(0.0, |(_, warmth)| *warmth)
    }

    /// Takes the colors a step on after this much time. Says whether they are still on their way.
    fn warm_up(&mut self, under_pointer: Option<Part>, passed: Duration, still: bool) -> bool {
        if let Some(part) = under_pointer
            && !self.warmth.iter().any(|(warm, _)| *warm == part)
        {
            self.warmth.push((part, 0.0));
        }
        let step = if still { 1.0 } else { passed.as_secs_f32() / HOVER.as_secs_f32() };
        for (part, warmth) in &mut self.warmth {
            let goal = if Some(*part) == under_pointer { 1.0 } else { 0.0 };
            *warmth += (goal - *warmth).clamp(-step, step);
        }
        let on_the_way = self.warmth.iter().any(|(part, warmth)| *warmth != if Some(*part) == under_pointer { 1.0 } else { 0.0 });
        self.warmth.retain(|(_, warmth)| *warmth > 0.0);
        on_the_way
    }
}

fn between(from: Color, to: Color, part: f32) -> Color {
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * part).round() as u8;
    Color(mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2))
}

fn around(area: Rect, more: i32) -> Rect {
    Rect { left: area.left - more, top: area.top - more, right: area.right + more, bottom: area.bottom + more }
}

fn shape(area: Rect, radius: f32) -> impl Fn(f32, f32) -> f32 {
    rounded(area.left as f32, area.top as f32, area.right as f32, area.bottom as f32, radius)
}

/// Everything on the card but its text.
fn draw_shapes(drawing: &mut Drawing, layout: &Layout, view: &View, palette: &Palette, scale: f32) {
    let all = Rect { left: 0, top: 0, right: layout.width, bottom: layout.height };
    drawing.fill(all, palette.card, 1.0, |_, _| -1.0);
    let rows = layout.choices.iter().enumerate().map(|(index, row)| (Part::Choice(index), *row));
    for (part, row) in rows.chain(layout.field.map(|field| (Part::Field, field.row))) {
        // The field stays calm, so its color is the same behind the text that Windows draws there.
        let warmth = if part == Part::Field { 0.0 } else { view.warmth_of(part) };
        drawing.fill(row, between(palette.row, palette.row_hover, warmth), 1.0, shape(row, ROW_RADIUS * scale));
        let has_keyboard = view.focus == Some(part) || (part == Part::Field && view.focus == Some(Part::Send));
        if has_keyboard {
            ring(drawing, row, ROW_RADIUS * scale, palette.focus, scale);
        }
    }

    let close = layout.close;
    drawing.fill(close, palette.row_hover, view.warmth_of(Part::Close), shape(close, SEND_RADIUS * scale));
    if view.focus == Some(Part::Close) {
        ring(drawing, close, SEND_RADIUS * scale, palette.focus, scale);
    }
    // Both signs are drawn on a grid of their own, 12 and 14 wide.
    let unit = CLOSE_SIGN / 12.0 * scale;
    let (middle, arm) = (middle_of(close), 4.0 * unit);
    let stroke = |dx: f32, dy: f32| line((middle.0 - dx, middle.1 - dy), (middle.0 + dx, middle.1 + dy), 1.5 * unit);
    let (down, up) = (stroke(arm, arm), stroke(arm, -arm));
    drawing.fill(close, palette.quiet, 1.0, move |x, y| down(x, y).min(up(x, y)));

    if let Some(Field { send, .. }) = layout.field
        && !view.typed.trim().is_empty()
    {
        drawing.fill(send, palette.focus, 1.0, shape(send, SEND_RADIUS * scale));
        let (middle, unit) = (middle_of(send), SEND_SIGN / 14.0 * scale);
        let at = |x: f32, y: f32| (middle.0 + (x - 7.0) * unit, middle.1 + (y - 7.0) * unit);
        let width = 1.7 * unit;
        let (shaft, upper, lower) =
            (line(at(2.5, 7.0), at(11.5, 7.0), width), line(at(7.8, 3.3), at(11.5, 7.0), width), line(at(7.8, 10.7), at(11.5, 7.0), width));
        drawing.fill(send, palette.card, 1.0, move |x, y| shaft(x, y).min(upper(x, y)).min(lower(x, y)));
    }
}

fn middle_of(area: Rect) -> (f32, f32) {
    ((area.left + area.right) as f32 / 2.0, (area.top + area.bottom) as f32 / 2.0)
}

fn ring(drawing: &mut Drawing, area: Rect, radius: f32, color: Color, scale: f32) {
    let (edge, half) = (shape(area, radius), FOCUS_WIDTH * scale / 2.0);
    drawing.fill(around(area, half.ceil() as i32 + 1), color, 1.0, move |x, y| edge(x, y).abs() - half);
}

/// How much room the shadow takes around the card.
fn shadow_room(scale: f32) -> i32 {
    ((SHADOW_BLUR * 2.4 + SHADOW_DROP) * scale).ceil() as i32
}

/// The finished card on a see-through ground: content, border, round corners and shadow.
fn draw_card(target: &mut Drawing, content: &[[u8; 4]], layout: &Layout, palette: &Palette, scale: f32) {
    let more = shadow_room(scale);
    let card = span(more, more, layout.width, layout.height);
    let (outer, dropped) = (shape(card, CARD_RADIUS * scale), SHADOW_DROP * scale);
    let border = BORDER * scale;
    for y in 0..layout.height + 2 * more {
        for x in 0..target.width {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let edge = outer(px, py);
            let covered = (0.5 - edge).clamp(0.0, 1.0);
            let shade = if covered < 1.0 {
                SHADOW_OPACITY / (1.0 + (1.7 * outer(px, py - dropped) / (SHADOW_BLUR * scale)).exp()) * (1.0 - covered)
            } else {
                0.0
            };
            let inside = (0.5 - (edge + border)).clamp(0.0, 1.0);
            let (cx, cy) = (x - more, y - more);
            let within = cx >= 0 && cy >= 0 && cx < layout.width && cy < layout.height;
            let own = if within { content[(cy * layout.width + cx) as usize] } else { [0; 4] };
            let line = [palette.border.2, palette.border.1, palette.border.0];
            let dark = [SHADOW.2, SHADOW.1, SHADOW.0];
            let mut pixel = [0; 4];
            for part in 0..3 {
                let color = f32::from(own[part]) * inside + f32::from(line[part]) * (1.0 - inside);
                pixel[part] = (color * covered + f32::from(dark[part]) * shade).round() as u8;
            }
            pixel[3] = ((covered + shade) * 255.0).round() as u8;
            // Rounding must not make a color brighter than its alpha.
            for part in 0..3 {
                pixel[part] = pixel[part].min(pixel[3]);
            }
            target.pixels[(y * target.width + x) as usize] = pixel;
        }
    }
}

/// The part of the card that its round corners and its border leave whole begins this far inside. The window that takes
/// clicks and keys covers only that part.
fn corner_room(scale: f32) -> i32 {
    let (radius, border) = (CARD_RADIUS * scale - 0.5, BORDER * scale);
    (radius - (radius - border) * FRAC_1_SQRT_2).ceil() as i32
}

/// Whether a voice with this list of languages, such as `409;9`, speaks the wanted one. Countries do not matter.
fn speaks(languages: &str, wanted: u32) -> bool {
    const LANGUAGE: u32 = 0x3FF;
    wanted & LANGUAGE != 0
        && languages.split(';').any(|one| u32::from_str_radix(one.trim(), 16).is_ok_and(|one| one & LANGUAGE == wanted & LANGUAGE))
}

#[cfg(windows)]
mod live {
    use std::cell::{Cell, RefCell};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;

    use windows::Win32::Foundation::*;
    use windows::Win32::Globalization::LocaleNameToLCID;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Media::Speech::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::*;
    use windows::Win32::System::SystemServices::SS_OWNERDRAW;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, NotifyWinEvent, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETMARGINS};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, Owned, PCWSTR, w};
    use zerzura_core::presence::{Answer, Question};
    use zerzura_core::strings::Strings;
    use zerzura_core::style::{APPEAR, DARK, LIGHT, RISE, VANISH, eased};
    use zerzura_core::{Cancel, Error, ErrorKind, Result};

    use super::*;
    use crate::remote::{Granted, hide_from_capture};
    use crate::sign::{Surface, free_of_animation, main_screen, safely, sent_by_us};
    use crate::{refused, screen};

    const LONGEST_ANSWER: usize = 500;

    const WAKE: u32 = WM_APP;
    /// The keyboard came here by chance.
    const PASS_ON: u32 = WM_APP + 1;
    const TICK: usize = 1;
    const WARM: usize = 2;
    const LEFT: usize = 3;

    struct Words {
        other: &'static str,
        close: &'static str,
    }

    fn words(language: &str) -> Words {
        match language.get(..2).map(str::to_ascii_lowercase).as_deref() {
            Some("id") => Words { other: "Lainnya, ketik jawaban", close: "Tutup" },
            _ => Words { other: "Other, type an answer", close: "Close" },
        }
    }

    /// What the card needs to know about the stop button.
    pub struct Around {
        pub stop_button: Box<dyn Fn() -> Option<Rect> + Send>,
        pub raise_stop_button: Box<dyn Fn() + Send>,
        /// Whether screenshots should show the card.
        pub exposed: Box<dyn Fn() -> bool + Send>,
        /// Where screenshots show the card. `None` when they do not.
        pub in_pictures: Box<dyn Fn(Option<Rect>) + Send>,
        pub language: String,
    }

    /// The texts as the user sees them.
    struct Shown {
        text: String,
        choices: Vec<String>,
        field: bool,
    }

    impl Shown {
        fn new(question: &Question) -> Result<Self> {
            let choices: Vec<String> = question.choices.iter().map(|choice| tidy(choice)).collect();
            let text = tidy(&question.text);
            if choices.iter().chain([&text]).any(|text| text.is_empty()) {
                let empty = "The question or one of its choices has no text that can be seen. Nothing was asked. Write it out.";
                return Err(Error::new(ErrorKind::Invalid, empty));
            }
            Ok(Self { text, choices, field: question.allow_text })
        }
    }

    /// Takes the card away, however the wait for an answer ends.
    #[derive(Default)]
    struct End {
        over: Cancel,
        window: AtomicIsize,
        /// What the user has written so far.
        words: Mutex<String>,
    }

    struct TakeAway(Arc<End>);

    impl Drop for TakeAway {
        fn drop(&mut self) {
            self.0.over.cancel();
            let window = HWND(self.0.window.load(Ordering::Acquire) as *mut _);
            if !window.is_invalid() {
                let _ = unsafe { PostMessageW(Some(window), WAKE, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    pub fn ask(question: &Question, cancel: &Cancel, around: Around) -> Result<Answer> {
        let deadline = Instant::now() + question.timeout;
        let end = TakeAway(Arc::default());
        let (tell, told) = mpsc::channel();
        if question.read_aloud {
            read_aloud(question.text.clone(), around.language.clone(), end.0.over.clone());
        }
        let (asked, shared, telling) = (question.clone(), end.0.clone(), tell.clone());
        let begin = move || {
            let result = catch_unwind(AssertUnwindSafe(|| hold_open(asked, around, shared, &telling)));
            let failed = |reason| Error::new(ErrorKind::Failed, reason);
            // Nobody waits anymore when the answer was already told.
            let _ = tell.send(match result {
                Ok(Ok(())) => Err(failed("Its window was closed by Windows.")),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(failed("Its window broke off.")),
            });
        };
        let name = thread::Builder::new().name("question".into());
        name.spawn(begin).map_err(|error| Error::new(ErrorKind::Failed, format!("Its thread did not start: {error}.")))?;
        loop {
            if cancel.is_cancelled() {
                let words = end.0.words.lock().unwrap_or_else(PoisonError::into_inner).trim().to_owned();
                return if words.is_empty() { Err(Error::stopped()) } else { Ok(Answer::Text(words)) };
            }
            match told.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(_) => return Ok(Answer::TimedOut),
            }
        }
    }

    /// What decides the look and the place. When any of it changes, the card is laid out again.
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Surroundings {
        work_area: Rect,
        stop_button: Rect,
        scale: Scale,
        dark: bool,
    }

    struct Fonts {
        question: Owned<HFONT>,
        row: Owned<HFONT>,
    }

    impl Fonts {
        fn new(scale: Scale) -> Self {
            let font = |size: f32, weight: FONT_WEIGHT, face: PCWSTR| unsafe {
                let height = -(size * scale.screen * scale.text).round() as i32;
                let (set, out, clip) = (DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS);
                Owned::new(CreateFontW(height, 0, 0, 0, weight.0 as i32, 0, 0, 0, set, out, clip, DEFAULT_QUALITY, 0, face))
            };
            Self { question: font(QUESTION_TEXT, FW_SEMIBOLD, w!("Segoe UI Semibold")), row: font(ROW_TEXT, FW_NORMAL, w!("Segoe UI")) }
        }

        fn of(&self, text: Text) -> HFONT {
            if text == Text::Question { *self.question } else { *self.row }
        }
    }

    /// Everything that is made anew for other surroundings.
    struct Looks {
        surroundings: Surroundings,
        layout: Layout,
        palette: Palette,
        fonts: Fonts,
        field_color: Owned<HBRUSH>,
        /// The whole card without its corners. All windows of the card show their part of it.
        content: RefCell<Surface>,
        /// The corner of the card on the screen.
        place: Point,
    }

    /// Windows calls back while another call is still running, so nothing here stays borrowed while Windows is called.
    struct Card {
        question: Question,
        shown: Shown,
        around: Around,
        end: Arc<End>,
        words: Words,
        /// Takes clicks and keys, and has a real control for every part, which is what screen readers go by.
        front: HWND,
        /// Shows the round corners and the shadow, and the whole card while it comes and goes. Clicks go through it.
        back: HWND,
        label: HWND,
        controls: Vec<(Part, HWND)>,
        field_label: HWND,
        field: HWND,
        usual_field: WNDPROC,
        looks: RefCell<Rc<Looks>>,
        view: RefCell<View>,
        guard: RefCell<Guard>,
        under_pointer: Cell<Option<Part>>,
        pressed: Cell<Option<Part>>,
        warmed: Cell<Instant>,
        hidden: Granted,
        /// While a key of the user is on its way to the field. Any other change of its text comes from another program.
        by_user: Cell<bool>,
        /// The window that was in front, and gets the keyboard back.
        former: Cell<HWND>,
        answer: RefCell<Option<Result<Answer>>>,
    }

    thread_local! {
        static CARD: RefCell<Option<Rc<Card>>> = const { RefCell::new(None) };
    }

    fn card() -> Option<Rc<Card>> {
        CARD.try_with(|card| card.borrow().clone()).ok().flatten()
    }

    unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        safely(window, message, w, l, || card()?.message(window, message, w, l))
    }

    unsafe extern "system" fn field_procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        safely(window, message, w, l, || {
            let card = card()?;
            let empty = card.view.borrow().typed.is_empty();
            match message {
                // The card has the hint for an empty field.
                WM_PAINT if empty => card.paint(window),
                WM_ERASEBKGND if empty => {}
                // While its menu is open, messages would no longer come past `take`.
                WM_CONTEXTMENU => {}
                _ => {
                    // Languages that need more than one key for a sign send it this way.
                    let composed = matches!(message, WM_IME_COMPOSITION | WM_IME_CHAR | WM_IME_ENDCOMPOSITION);
                    let from_here = unsafe { InSendMessageEx(None) } == ISMEX_NOSEND;
                    let before = card.by_user.get();
                    card.by_user.set(before || (composed && from_here));
                    let result = unsafe { CallWindowProcW(card.usual_field, window, message, w, l) };
                    card.by_user.set(before);
                    return Some(result);
                }
            }
            Some(LRESULT(0))
        })
    }

    /// The whole life of the card. The answer is told before the card fades, so the work goes on at once.
    fn hold_open(question: Question, around: Around, end: Arc<End>, tell: &mpsc::Sender<Result<Answer>>) -> Result<()> {
        let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map(|()| Com);
        let no_window = |error| refused("Its window could not be made.", error);
        let shown = Shown::new(&question)?;
        let looks = Looks::new(&shown, &around)?;
        let card = Rc::new(Card::new(question, shown, looks, around, end).map_err(no_window)?);
        CARD.set(Some(card.clone()));
        let _closing = Closing(card.clone());
        let _follow = Follow::new();
        card.come().map_err(no_window)?;
        let mut message = MSG::default();
        while !card.end.over.is_cancelled() && unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if !sent_by_us(&message) && !card.take(&message) {
                let key = (WM_KEYFIRST..=WM_KEYLAST).contains(&message.message);
                card.by_user.set(key && card.has_focus(Part::Field));
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                card.by_user.set(false);
            }
            card.notice_focus();
            let answer = card.answer.take();
            if let Some(answer) = answer {
                let _ = tell.send(answer);
                break;
            }
        }
        card.go();
        Ok(())
    }

    struct Com;

    impl Drop for Com {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    /// Tells the card which window is in front, in the order in which that changes.
    struct Follow(HWINEVENTHOOK);

    impl Follow {
        fn new() -> Self {
            let (first, last) = (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND);
            Self(unsafe { SetWinEventHook(first, last, None, Some(came_to_front), 0, 0, WINEVENT_OUTOFCONTEXT) })
        }
    }

    impl Drop for Follow {
        fn drop(&mut self) {
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }

    unsafe extern "system" fn came_to_front(_: HWINEVENTHOOK, _: u32, window: HWND, _: i32, _: i32, _: u32, _: u32) {
        if let Some(card) = card()
            && window != card.front
            && !window.is_invalid()
        {
            card.former.set(window);
        }
    }

    struct Closing(Rc<Card>);

    impl Drop for Closing {
        fn drop(&mut self) {
            self.0.end.window.store(0, Ordering::Release);
            if self.0.usual_field.is_some() {
                // Only its own procedure lets go of what the field needed.
                let usual = unsafe { std::mem::transmute::<WNDPROC, isize>(self.0.usual_field) };
                unsafe { SetWindowLongPtrW(self.0.field, GWLP_WNDPROC, usual) };
            }
            let _ = CARD.try_with(|card| card.take());
            for window in [self.0.front, self.0.back] {
                let _ = unsafe { DestroyWindow(window) };
            }
            (self.0.around.in_pictures)(None);
        }
    }

    fn setting(folder: PCWSTR, name: PCWSTR) -> Option<u32> {
        let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
        let target = Some((&raw mut value).cast());
        unsafe { RegGetValueW(HKEY_CURRENT_USER, folder, name, RRF_RT_REG_DWORD, None, target, Some(&mut size)) }.is_ok().then_some(value)
    }

    fn surroundings(around: &Around) -> Option<Surroundings> {
        let (work_area, screen) = main_screen()?;
        let text = setting(w!(r"Software\Microsoft\Accessibility"), w!("TextScaleFactor")).unwrap_or(100);
        let light = setting(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme"));
        let scale = Scale { screen, text: (text as f32 / 100.0).clamp(1.0, 2.25) };
        Some(Surroundings { work_area, stop_button: (around.stop_button)()?, scale, dark: light == Some(0) })
    }

    fn colorref(color: Color) -> COLORREF {
        COLORREF(u32::from(color.0) | u32::from(color.1) << 8 | u32::from(color.2) << 16)
    }

    const WRAPPED: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_WORDBREAK.0 | DT_NOPREFIX.0 | DT_EDITCONTROL.0 | DT_EXPANDTABS.0);

    /// Draws or, with `DT_CALCRECT`, only measures.
    fn write(context: HDC, font: HFONT, text: &str, area: Rect, how: DRAW_TEXT_FORMAT) -> Rect {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let mut place = RECT { left: area.left, top: area.top, right: area.right, bottom: area.bottom };
        unsafe {
            let before = SelectObject(context, font.into());
            DrawTextW(context, &mut units, &mut place, how);
            SelectObject(context, before);
        }
        Rect { left: place.left, top: place.top, right: place.right, bottom: place.bottom }
    }

    impl Card {
        fn new(question: Question, shown: Shown, looks: Looks, around: Around, end: Arc<End>) -> windows::core::Result<Self> {
            let class = w!("ZerzuraQuestion");
            let (strings, words) = (Strings::of(&around.language), words(&around.language));
            unsafe {
                let instance: HINSTANCE = GetModuleHandleW(None)?.into();
                // Fails when an earlier question made the class, and that one does just as well.
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    lpszClassName: class,
                    ..Default::default()
                });
                let window = |look, style, title: &HSTRING| {
                    CreateWindowExW(look, class, title, WS_POPUP | style, 0, 0, 1, 1, None, None, Some(instance), None)
                };
                let see_through = WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let back = window(WS_EX_LAYERED | WS_EX_TOPMOST | see_through, WINDOW_STYLE(0), &HSTRING::new())?;
                // Windows gives it the keyboard only when asked to, not for a click and not because another window closed.
                // Alt+Tab still leads to it.
                let within_reach = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_APPWINDOW;
                let front = window(within_reach, WS_CLIPCHILDREN, &HSTRING::from(strings.ask_title))?;
                let control = |class: PCWSTR, text: &str, style: u32| {
                    let style = WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WINDOW_STYLE(style);
                    let look = WINDOW_EX_STYLE(0);
                    CreateWindowExW(look, class, &HSTRING::from(text), style, 0, 0, 1, 1, Some(front), None, Some(instance), None)
                };
                let button = |part, text: &str| Ok((part, control(w!("BUTTON"), text, WS_TABSTOP.0 | BS_OWNERDRAW as u32)?));
                let label = control(w!("STATIC"), &shown.text, SS_OWNERDRAW.0)?;
                let choices = shown.choices.iter().enumerate();
                let mut controls =
                    choices.map(|(at, choice)| button(Part::Choice(at), choice)).collect::<windows::core::Result<Vec<_>>>()?;
                let (mut field_label, mut field, mut usual_field) = (HWND::default(), HWND::default(), None);
                if shown.field {
                    // Screen readers take the text in front of a field as its name.
                    field_label = control(w!("STATIC"), words.other, SS_OWNERDRAW.0)?;
                    field = control(w!("EDIT"), "", WS_TABSTOP.0 | ES_AUTOHSCROLL as u32)?;
                    SendMessageW(field, EM_SETLIMITTEXT, Some(WPARAM(LONGEST_ANSWER)), None);
                    let usual = SetWindowLongPtrW(field, GWLP_WNDPROC, field_procedure as *const () as isize);
                    usual_field = std::mem::transmute::<isize, WNDPROC>(usual);
                    controls.push((Part::Field, field));
                    controls.push(button(Part::Send, strings.send)?);
                }
                controls.push(button(Part::Close, words.close)?);
                end.window.store(front.0 as isize, Ordering::Release);
                Ok(Self {
                    question,
                    shown,
                    around,
                    end,
                    words,
                    front,
                    back,
                    label,
                    controls,
                    field_label,
                    field,
                    usual_field,
                    looks: RefCell::new(Rc::new(looks)),
                    view: RefCell::default(),
                    guard: RefCell::new(Guard::new(Instant::now())),
                    under_pointer: Cell::new(None),
                    pressed: Cell::new(None),
                    warmed: Cell::new(Instant::now()),
                    hidden: Granted::default(),
                    by_user: Cell::new(false),
                    former: Cell::new(GetForegroundWindow()),
                    answer: RefCell::new(None),
                })
            }
        }

        fn looks(&self) -> Rc<Looks> {
            self.looks.borrow().clone()
        }

        /// Windows gives the keyboard to the last window that had it when the one in front goes away. The user did not ask
        /// for the card then, and goes on typing for what comes into view.
        fn by_chance(&self) -> bool {
            let former = self.former.get();
            let there = unsafe { IsWindowVisible(former).as_bool() && !IsIconic(former).as_bool() };
            !there && !self.guard.borrow().picked
        }

        fn control(&self, part: Part) -> Option<HWND> {
            self.controls.iter().find(|(own, _)| *own == part).map(|(_, window)| *window)
        }

        fn message(&self, window: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
            if window != self.front {
                return None;
            }
            match message {
                WM_PAINT => self.paint(window),
                WM_ERASEBKGND => return Some(LRESULT(1)),
                WM_DRAWITEM => {
                    let item = unsafe { &*(l.0 as *const DRAWITEMSTRUCT) };
                    self.copy_to(item.hwndItem, item.hDC);
                    return Some(LRESULT(1));
                }
                WM_CTLCOLOREDIT => {
                    let (looks, context) = (self.looks(), HDC(w.0 as *mut _));
                    unsafe {
                        SetTextColor(context, colorref(looks.palette.text));
                        SetBkColor(context, colorref(looks.palette.row));
                    }
                    return Some(LRESULT(looks.field_color.0 as isize));
                }
                WM_COMMAND => self.command((w.0 >> 16) as u32 & 0xFFFF, HWND(l.0 as *mut _)),
                // To choose an answer, the window the user works in can keep the keyboard. The field asks for it itself.
                WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
                WM_ACTIVATE => {
                    let how = w.0 as u32 & 0xFFFF;
                    if how != WA_INACTIVE {
                        self.guard.borrow_mut().activated(Instant::now());
                        if self.by_chance() {
                            // Not in the middle of what Windows is doing.
                            let _ = unsafe { PostMessageW(Some(window), PASS_ON, WPARAM(0), LPARAM(0)) };
                        }
                    }
                    unsafe { DefWindowProcW(window, message, w, l) };
                    self.notice_focus();
                    // The window that gets the keyboard also goes to the top.
                    (self.around.raise_stop_button)();
                }
                WM_SETCURSOR => {
                    let shape = match self.part_under_pointer() {
                        Some(Part::Field) => IDC_IBEAM,
                        Some(_) => IDC_HAND,
                        None => IDC_ARROW,
                    };
                    unsafe { SetCursor(LoadCursorW(None, shape).ok()) };
                    return Some(LRESULT(1));
                }
                WM_TIMER if w.0 == TICK => self.look_after(),
                WM_TIMER if w.0 == WARM => self.warm_up(),
                WM_TIMER if w.0 == LEFT => self.pointed_at(self.part_under_pointer()),
                WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => self.look_after(),
                PASS_ON if self.by_chance() && unsafe { GetForegroundWindow() } == self.front => {
                    if let Some(next) = screen::next_in_line() {
                        let _ = unsafe { SetForegroundWindow(next) };
                    }
                }
                WM_CLOSE => self.settle(Ok(Answer::Closed)),
                _ => return None,
            }
            Some(LRESULT(0))
        }

        /// Sees every click and key before the controls do. Returns whether that was all for this message.
        fn take(&self, message: &MSG) -> bool {
            let now = Instant::now();
            match message.message {
                WM_KEYDOWN => {
                    let key = VIRTUAL_KEY(message.wParam.0 as u16);
                    let counts = self.guard.borrow_mut().key_counts(kind(key), self.has_focus(Part::Field), now);
                    if !self.guard.borrow().picked && self.view.borrow().focus.is_some() {
                        let _ = unsafe { SetFocus(Some(self.front)) };
                        self.notice_focus();
                    }
                    !counts || self.key(key, message.lParam.0 & (1 << 30) != 0)
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let counts = self.guard.borrow_mut().click_counts(now);
                    let part = self.part_at(message.pt).filter(|_| counts);
                    self.pressed.set(part);
                    if part == Some(Part::Field) {
                        let _ = unsafe { SetForegroundWindow(self.front) };
                        self.guard.borrow_mut().meant();
                        self.focus_on(Part::Field);
                        return message.hwnd != self.field;
                    }
                    true
                }
                WM_LBUTTONUP => {
                    let part = self.part_at(message.pt);
                    match self.pressed.take().filter(|pressed| part == Some(*pressed)) {
                        Some(Part::Field) | None => {}
                        Some(part) => self.choose(part),
                    }
                    message.hwnd != self.field
                }
                WM_MOUSEMOVE => {
                    self.pointed_at(self.part_at(message.pt));
                    false
                }
                _ => false,
            }
        }

        fn key(&self, key: VIRTUAL_KEY, held: bool) -> bool {
            let focus = self.view.borrow().focus;
            match key {
                VK_ESCAPE => self.settle(Ok(Answer::Closed)),
                VK_TAB => self.step(unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0),
                VK_UP => self.step(true),
                VK_DOWN => self.step(false),
                VK_RETURN | VK_SPACE if focus == Some(Part::Field) => {
                    if key == VK_SPACE {
                        return false;
                    }
                    if !held {
                        self.choose(Part::Send);
                    }
                }
                VK_RETURN | VK_SPACE => {
                    if let Some(part) = focus.filter(|_| !held) {
                        self.choose(part);
                    }
                }
                _ => return false,
            }
            true
        }

        fn step(&self, back: bool) {
            let nothing_to_send = self.typed().is_none();
            let parts: Vec<Part> =
                self.controls.iter().map(|(part, _)| *part).filter(|part| *part != Part::Send || !nothing_to_send).collect();
            let focus = self.view.borrow().focus;
            let at = parts.iter().position(|part| Some(*part) == focus);
            let next = match (at, back) {
                (None, _) => 0,
                (Some(at), true) => (at + parts.len() - 1) % parts.len(),
                (Some(at), false) => (at + 1) % parts.len(),
            };
            self.focus_on(parts[next]);
        }

        fn has_focus(&self, part: Part) -> bool {
            self.view.borrow().focus == Some(part)
        }

        fn focus_on(&self, part: Part) {
            if let Some(control) = self.control(part) {
                let _ = unsafe { SetFocus(Some(control)) };
                self.notice_focus();
            }
        }

        fn notice_focus(&self) {
            let window = unsafe { GetFocus() };
            let in_front = unsafe { GetActiveWindow() } == self.front;
            let focus = self.controls.iter().find(|(_, control)| in_front && *control == window).map(|(part, _)| *part);
            let changed = std::mem::replace(&mut self.view.borrow_mut().focus, focus) != focus;
            if changed {
                self.refresh();
            }
        }

        fn typed(&self) -> Option<String> {
            let view = self.view.borrow();
            let typed = view.typed.trim();
            (!typed.is_empty()).then(|| typed.to_owned())
        }

        /// Every click and key of the user was already seen in `take`. When a button still says that it was pressed, another
        /// program did that with a message, and this is not an answer. Neither is a text that another program puts into the field.
        fn command(&self, what: u32, control: HWND) {
            if control != self.field || what != EN_CHANGE {
                return;
            }
            let (found, known) = (text_of(self.field), self.view.borrow().typed.clone());
            if found == known {
                return;
            }
            if self.by_user.get() {
                self.end.words.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&found);
                self.view.borrow_mut().typed = found;
                self.refresh();
                let _ = unsafe { InvalidateRect(Some(self.field), None, true) };
            } else {
                let _ = unsafe { SetWindowTextW(self.field, &HSTRING::from(known)) };
            }
        }

        fn choose(&self, part: Part) {
            match (part, self.typed()) {
                (Part::Choice(index), text) => {
                    if let Some(choice) = self.question.choices.get(index) {
                        self.settle(Ok(Answer::Choice { choice: choice.clone(), text }));
                    }
                }
                (Part::Send, Some(text)) => self.settle(Ok(Answer::Text(text))),
                (Part::Send | Part::Field, _) => self.focus_on(Part::Field),
                (Part::Close, _) => self.settle(Ok(Answer::Closed)),
            }
        }

        fn settle(&self, answer: Result<Answer>) {
            self.answer.borrow_mut().get_or_insert(answer);
            // The loop may be waiting for a message right now.
            let _ = unsafe { PostMessageW(Some(self.front), WAKE, WPARAM(0), LPARAM(0)) };
        }

        fn part_at(&self, at: POINT) -> Option<Part> {
            let looks = self.looks();
            looks.layout.part_at(Point { x: at.x - looks.place.x, y: at.y - looks.place.y })
        }

        fn part_under_pointer(&self) -> Option<Part> {
            let mut at = POINT::default();
            unsafe { GetCursorPos(&mut at) }.ok()?;
            let ours = screen::window_under(Point { x: at.x, y: at.y }) == Some(self.front);
            ours.then(|| self.part_at(at)).flatten()
        }

        fn pointed_at(&self, part: Option<Part>) {
            if part == self.under_pointer.replace(part) {
                return;
            }
            unsafe {
                self.warmed.set(Instant::now());
                SetTimer(Some(self.front), WARM, 15, None);
                // Leaving the card sends no message to the controls in it.
                if part.is_some() {
                    SetTimer(Some(self.front), LEFT, 100, None);
                } else {
                    let _ = KillTimer(Some(self.front), LEFT);
                }
            }
        }

        fn warm_up(&self) {
            let passed = self.warmed.replace(Instant::now()).elapsed();
            let more = self.view.borrow_mut().warm_up(self.under_pointer.get(), passed, free_of_animation());
            if !more {
                let _ = unsafe { KillTimer(Some(self.front), WARM) };
            }
            self.refresh();
        }

        fn look_after(&self) {
            let front = unsafe { GetForegroundWindow() };
            if front != self.front && !front.is_invalid() {
                self.former.set(front);
            }
            self.notice_focus();
            let now = surroundings(&self.around);
            if now.is_some_and(|now| now != self.looks().surroundings) {
                match Looks::new(&self.shown, &self.around) {
                    Ok(looks) => {
                        self.looks.replace(Rc::new(looks));
                        self.paint_content();
                        let _ = self.show_finished(0, 1.0);
                        self.cover_with_front();
                        self.guard.borrow_mut().moved(Instant::now());
                    }
                    // The screen became too small for it.
                    Err(error) if error.kind == ErrorKind::Invalid => self.settle(Err(error)),
                    Err(_) => {}
                }
            }
            let looks = self.looks();
            let middle = Point { x: looks.place.x + looks.layout.width / 2, y: looks.place.y + looks.layout.height / 2 };
            if screen::window_under(middle) != Some(self.front) {
                self.stack();
                self.guard.borrow_mut().moved(Instant::now());
            }
            let exposed = (self.around.exposed)();
            let hidden = self.hidden.ask(!exposed, |hidden| {
                let done = [self.front, self.back].map(|window| hide_from_capture(window, hidden));
                done == [true, true]
            });
            let more = shadow_room(looks.surroundings.scale.screen);
            let card = around(span(looks.place.x, looks.place.y, looks.layout.width, looks.layout.height), more);
            (self.around.in_pictures)((exposed || !hidden).then_some(card));
        }

        /// The usual order: stop button, controls, and behind them the round corners and the shadow.
        fn stack(&self) {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            unsafe {
                let _ = SetWindowPos(self.front, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                let _ = SetWindowPos(self.back, Some(self.front), 0, 0, 0, 0, flags);
            }
            (self.around.raise_stop_button)();
        }

        fn come(&self) -> windows::core::Result<()> {
            self.paint_content();
            self.look_after();
            let rise = (RISE * self.looks().surroundings.scale.screen).round();
            self.show_finished(rise as i32, 0.0)?;
            unsafe {
                let _ = ShowWindow(self.back, SW_SHOWNOACTIVATE);
                (self.around.raise_stop_button)();
                self.animate(APPEAR, |part| self.show_finished((rise * (1.0 - part)).round() as i32, part))?;
                // Not seen before its first picture is complete, or it would flash.
                SetLayeredWindowAttributes(self.front, COLORREF(0), 0, LWA_ALPHA)?;
                self.cover_with_front();
                let _ = ShowWindow(self.front, SW_SHOWNOACTIVATE);
                let _ = RedrawWindow(Some(self.front), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
                self.stack();
                SetLayeredWindowAttributes(self.front, COLORREF(0), 255, LWA_ALPHA)?;
                // It stays within reach of Alt+Tab, but gets no button of its own on the taskbar.
                let taskbar: windows::core::Result<ITaskbarList> = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
                if let Ok(taskbar) = taskbar {
                    let _ = taskbar.HrInit().and_then(|()| taskbar.DeleteTab(self.front));
                }
                NotifyWinEvent(EVENT_SYSTEM_ALERT, self.front, OBJID_ALERT.0, CHILDID_SELF as i32);
                SetTimer(Some(self.front), TICK, 500, None);
            }
            *self.guard.borrow_mut() = Guard::new(Instant::now());
            Ok(())
        }

        fn go(&self) {
            let _ = self.show_finished(0, 1.0);
            unsafe {
                if GetForegroundWindow() == self.front {
                    let _ = SetForegroundWindow(self.former.get());
                }
                let _ = ShowWindow(self.front, SW_HIDE);
            }
            let _ = self.animate(VANISH, |part| self.show_finished(0, 1.0 - part));
        }

        /// One step per picture of the screen. `step` gets how far the movement is, and always 1 at the end.
        fn animate(&self, whole: Duration, step: impl Fn(f32) -> windows::core::Result<()>) -> windows::core::Result<()> {
            let started = Instant::now();
            while !free_of_animation() && started.elapsed() < whole {
                step(eased(started.elapsed(), whole))?;
                let before = Instant::now();
                // Comes back at once where nothing is being put together, such as on a screen that is off.
                if unsafe { DwmFlush() }.is_err() || before.elapsed() < Duration::from_millis(2) {
                    thread::sleep(Duration::from_millis(8));
                }
            }
            step(1.0)
        }

        /// Draws the finished card into the window at the back, this much lower than its place.
        fn show_finished(&self, lower: i32, opacity: f32) -> windows::core::Result<()> {
            let looks = self.looks();
            let more = shadow_room(looks.surroundings.scale.screen);
            let finished = looks.finished()?;
            finished.put_on(self.back, Point { x: looks.place.x - more, y: looks.place.y - more + lower }, opacity)
        }

        /// Puts the controls on their places.
        fn cover_with_front(&self) {
            let looks = self.looks();
            let layout = &looks.layout;
            let less = corner_room(looks.surroundings.scale.screen);
            let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            let place = |window: HWND, at: Rect| {
                let _ = unsafe { SetWindowPos(window, None, at.left, at.top, at.width(), at.height(), flags) };
            };
            let front = span(looks.place.x + less, looks.place.y + less, layout.width - 2 * less, layout.height - 2 * less);
            place(self.front, front);
            let inside = |area: Rect| span(area.left - less, area.top - less, area.width(), area.height());
            place(self.label, inside(layout.question));
            for (part, window) in &self.controls {
                let area = if *part == Part::Field { layout.field.map(|field| field.text) } else { layout.area_of(*part) };
                place(*window, inside(area.unwrap_or_default()));
            }
            if let Some(field) = layout.field {
                place(self.field_label, inside(field.text));
                let margins = Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize));
                unsafe {
                    SendMessageW(self.field, WM_SETFONT, Some(WPARAM(looks.fonts.row.0 as usize)), Some(LPARAM(1)));
                    SendMessageW(self.field, EM_SETMARGINS, margins, Some(LPARAM(0)));
                }
            }
            self.refresh();
        }

        fn paint_content(&self) {
            let looks = self.looks();
            let view = self.view.borrow().clone();
            looks.paint(&view, &self.shown, self.words.other);
        }

        fn refresh(&self) {
            self.paint_content();
            let flags = RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_NOERASE;
            let _ = unsafe { RedrawWindow(Some(self.front), None, None, flags) };
        }

        fn paint(&self, window: HWND) {
            let mut paint = PAINTSTRUCT::default();
            let context = unsafe { BeginPaint(window, &mut paint) };
            self.copy_to(window, context);
            let _ = unsafe { EndPaint(window, &paint) };
        }

        /// Gives a window its part of the picture.
        fn copy_to(&self, window: HWND, context: HDC) {
            let looks = self.looks();
            let content = looks.content.borrow();
            let less = corner_room(looks.surroundings.scale.screen);
            let (mut at, mut size) = ([POINT::default()], RECT::default());
            unsafe {
                MapWindowPoints(Some(window), Some(self.front), &mut at);
                if GetClientRect(window, &mut size).is_ok() {
                    let (x, y) = (at[0].x + less, at[0].y + less);
                    let _ = BitBlt(context, 0, 0, size.right, size.bottom, Some(content.context()), x, y, SRCCOPY);
                }
            }
        }
    }

    impl Looks {
        fn new(shown: &Shown, around: &Around) -> Result<Self> {
            let not_drawn = |error| refused("It could not be drawn.", error);
            let surroundings = surroundings(around).ok_or_else(|| not_drawn(windows::core::Error::from_thread()))?;
            let palette = if surroundings.dark { DARK } else { LIGHT };
            let measuring = Surface::new(1, 1).map_err(not_drawn)?;
            let make = |width: i32, scale: Scale| {
                let fonts = Fonts::new(scale);
                arrange(width, scale, shown.choices.len(), shown.field, |what, width| {
                    let words = match what {
                        Text::Question => &shown.text,
                        Text::Choice(index) => &shown.choices[index],
                        Text::Line => "Ag",
                    };
                    write(measuring.context(), fonts.of(what), words, span(0, 0, width, 0), WRAPPED | DT_CALCRECT).height()
                })
            };
            let space = room(surroundings.work_area, surroundings.stop_button, surroundings.scale.screen);
            let too_long = || Error::new(ErrorKind::Invalid, "The question is too long to show. Ask a shorter one.");
            let (layout, scale) = fitting(space, surroundings.scale, make).ok_or_else(too_long)?;
            Ok(Self {
                content: RefCell::new(Surface::new(layout.width, layout.height).map_err(not_drawn)?),
                place: Point { x: space.right - layout.width, y: space.bottom - layout.height },
                surroundings,
                layout,
                palette,
                fonts: Fonts::new(scale),
                field_color: unsafe { Owned::new(CreateSolidBrush(colorref(palette.row))) },
            })
        }

        fn paint(&self, view: &View, shown: &Shown, other: &str) {
            let scale = self.surroundings.scale.screen;
            let mut content = self.content.borrow_mut();
            let mut drawing = Drawing { pixels: content.pixels(), width: self.layout.width };
            draw_shapes(&mut drawing, &self.layout, view, &self.palette, scale);
            let context = content.context();
            unsafe { SetBkMode(context, TRANSPARENT) };
            let ink = |color| unsafe { SetTextColor(context, colorref(color)) };
            ink(self.palette.text);
            write(context, *self.fonts.question, &shown.text, self.layout.question, WRAPPED);
            for (row, choice) in self.layout.choices.iter().zip(&shown.choices) {
                let beside = self.surroundings.scale.px(INSIDE_ROW);
                let area = Rect { left: row.left + beside, right: row.right - beside, ..*row };
                let height = write(context, *self.fonts.row, choice, area, WRAPPED | DT_CALCRECT).height();
                let top = row.top + (row.height() - height) / 2;
                write(context, *self.fonts.row, choice, Rect { top, bottom: top + height, ..area }, WRAPPED);
            }
            if let Some(field) = self.layout.field {
                let line = DT_SINGLELINE | DT_NOPREFIX;
                if view.typed.is_empty() {
                    ink(self.palette.quiet);
                    write(context, *self.fonts.row, other, field.text, line | DT_END_ELLIPSIS);
                } else {
                    // The end of a long text is what the user saw last.
                    let long = write(context, *self.fonts.row, &view.typed, field.text, line | DT_CALCRECT).width() > field.text.width();
                    write(context, *self.fonts.row, &view.typed, field.text, line | if long { DT_RIGHT } else { DT_LEFT });
                }
            }
        }

        fn finished(&self) -> windows::core::Result<Surface> {
            let scale = self.surroundings.scale.screen;
            let more = shadow_room(scale);
            let mut target = Surface::new(self.layout.width + 2 * more, self.layout.height + 2 * more)?;
            let width = target.width;
            let mut drawing = Drawing { pixels: target.pixels(), width };
            draw_card(&mut drawing, self.content.borrow_mut().pixels(), &self.layout, &self.palette, scale);
            Ok(target)
        }
    }

    fn kind(key: VIRTUAL_KEY) -> Key {
        match key {
            VK_TAB | VK_UP | VK_DOWN => Key::Pick,
            VK_RETURN | VK_SPACE => Key::Press,
            VK_ESCAPE => Key::Escape,
            VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_NUMLOCK => Key::Held,
            _ => Key::Other,
        }
    }

    fn text_of(window: HWND) -> String {
        let mut text = vec![0u16; unsafe { GetWindowTextLengthW(window) }.max(0) as usize + 1];
        let length = unsafe { GetWindowTextW(window, &mut text) };
        String::from_utf16_lossy(&text[..length.max(0) as usize])
    }

    /// Silent when Windows has no voice for the language. Stops when the question is over.
    fn read_aloud(text: String, language: String, over: Cancel) {
        let speak = move || {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                let _com = Com;
                let Some(token) = voice_for(LocaleNameToLCID(&HSTRING::from(language), 0)) else { return Ok(()) };
                let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL)?;
                voice.SetVoice(&token)?;
                voice.Speak(&HSTRING::from(text), (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32, None)?;
                let _ = over.sleep(Duration::from_secs(3600));
                voice.Speak(PCWSTR::null(), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None)
            }));
        };
        let _ = thread::Builder::new().name("voice".into()).spawn(speak);
    }

    fn voice_for(language: u32) -> Option<ISpObjectToken> {
        // The second place has the voices that come with a Windows language, Indonesian among them.
        let places = [
            w!(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech\Voices"),
            w!(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech_OneCore\Voices"),
        ];
        places.into_iter().find_map(|place| unsafe {
            let category: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL).ok()?;
            category.SetId(place, false).ok()?;
            let voices = category.EnumTokens(PCWSTR::null(), PCWSTR::null()).ok()?;
            std::iter::from_fn(|| {
                let mut token = None;
                voices.Next(1, &mut token, None).ok()?;
                token
            })
            .find(|token| {
                let languages = token.OpenKey(w!("Attributes")).and_then(|attributes| attributes.GetStringValue(w!("Language")));
                languages.is_ok_and(|text| {
                    let known = text.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(text.0.cast()));
                    speaks(&known, language)
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerzura_core::style::{DARK, LIGHT, SIGN_MARGIN, SIGN_SIZE};

    const FULL: Scale = Scale { screen: 1.0, text: 1.0 };

    /// Text of this many characters, measured like a font whose letters are a bit over half as wide as they are high.
    fn letters(count: usize) -> impl Fn(Scale) -> Box<dyn Fn(Text, i32) -> i32> {
        move |scale| {
            Box::new(move |text, width| {
                let (size, count) = match text {
                    Text::Question => (QUESTION_TEXT, count),
                    Text::Choice(_) => (ROW_TEXT, 40),
                    Text::Line => (ROW_TEXT, 1),
                };
                let size = size * scale.screen * scale.text;
                let in_line = ((width as f32 / (size * 0.56)) as usize).max(1);
                count.div_ceil(in_line) as i32 * (size * 1.36).ceil() as i32
            })
        }
    }

    fn card(space: Rect, scale: Scale, choices: usize, field: bool, count: usize) -> Layout {
        fitting(space, scale, |width, scale| arrange(width, scale, choices, field, letters(count)(scale))).unwrap().0
    }

    /// The same for a text with lines of its own.
    fn page(space: Rect, scale: Scale, text: &str) -> Option<(Layout, Scale)> {
        fitting(space, scale, |width, scale| {
            arrange(width, scale, 2, true, |what, width| match what {
                Text::Question => text.lines().map(|line| letters(line.chars().count().max(1))(scale)(what, width)).sum(),
                _ => letters(1)(scale)(Text::Line, width),
            })
        })
    }

    #[test]
    fn it_is_laid_out_like_the_approved_example() {
        let line = |text, _| if text == Text::Question { 35 } else { 16 };
        let layout = arrange(CARD_WIDTH as i32, FULL, 2, true, line);
        assert_eq!(layout.question, span(11, 11, 208, 35));
        assert_eq!(layout.close, span(227, 9, 22, 22));
        assert_eq!(layout.choices, [span(11, 54, 234, 28), span(11, 86, 234, 28)]);
        let field = layout.field.unwrap();
        assert_eq!(field.row, span(11, 118, 234, 28));
        assert_eq!(field.send, span(220, 121, 22, 22));
        assert_eq!((layout.width, layout.height), (256, 157));
        assert_eq!(field.text.left, layout.choices[0].left + FULL.px(INSIDE_ROW), "typed text starts below the text of the choices");
        assert!(field.text.right <= field.send.left);
    }

    #[test]
    fn it_stays_small() {
        let space = Rect { left: 10, top: 10, right: 1910, bottom: 950 };
        // Characters in the question, and the height that is enough for it.
        for (count, most) in [(28, 145), (56, 165)] {
            for screen in [1.0, 1.25, 1.5, 1.75, 2.0] {
                let scale = Scale { screen, text: 1.0 };
                let short = |scale: Scale| {
                    move |text, width| {
                        if text == Text::Question { letters(count)(scale)(text, width) } else { letters(count)(scale)(Text::Line, width) }
                    }
                };
                let layout = fitting(space, scale, |width, scale| arrange(width, scale, 2, true, short(scale))).unwrap().0;
                assert_eq!(layout.width, (CARD_WIDTH * screen).round() as i32);
                assert!(layout.height as f32 <= most as f32 * screen, "{count} characters at {screen}: {}", layout.height);
                for row in layout.choices.iter().chain(&layout.field.map(|field| field.row)) {
                    assert_eq!(row.height(), scale.px(ROW_HEIGHT), "one line of text makes no row higher");
                }
            }
        }
    }

    #[test]
    fn without_a_typed_answer_the_last_row_is_a_choice() {
        let layout = arrange(CARD_WIDTH as i32, FULL, 2, false, |_, _| 16);
        assert_eq!(layout.field, None);
        assert_eq!(layout.height, layout.choices[1].bottom + 11);
    }

    #[test]
    fn the_longest_question_fits_above_the_stop_button_on_every_screen() {
        for (width, height) in [(1920, 1080), (1366, 768), (1280, 720), (2560, 1440), (3840, 2160)] {
            for screen in [1.0, 1.25, 1.5, 2.0] {
                // Windows does not offer a scale that leaves less room than this.
                if (height as f32) / screen < 570.0 {
                    continue;
                }
                let (size, margin) = ((SIGN_SIZE * screen) as i32, (SIGN_MARGIN * screen) as i32);
                let work_area = Rect { left: 0, top: 0, right: width, bottom: height - (48.0 * screen) as i32 };
                let stop = span(work_area.right - margin - size, work_area.bottom - margin - size, size, size);
                let space = room(work_area, stop, screen);
                assert_eq!((space.right, space.bottom), (stop.right, stop.top - (CARD_GAP * screen).round() as i32));
                for text in [1.0, 1.5, 2.25] {
                    for choices in 2..=4 {
                        let layout = card(space, Scale { screen, text }, choices, true, 600);
                        let known = format!("{width}x{height} at {screen}, text {text}, {choices} choices");
                        assert!(layout.height <= space.height() && layout.width <= space.width(), "{known}: {layout:?}");
                        let bottom = layout.field.unwrap().row.bottom;
                        assert!(bottom < layout.height && layout.question.bottom < layout.choices[0].top, "{known}");
                    }
                }
            }
        }
    }

    #[test]
    fn it_grows_upwards_before_it_grows_wider() {
        let space = Rect { left: 10, top: 10, right: 1910, bottom: 950 };
        assert_eq!(card(space, FULL, 2, true, 60).width, 256);
        assert_eq!(card(space, FULL, 4, true, 600).width, 256);
        assert_eq!(card(space, Scale { screen: 1.25, text: 1.0 }, 4, true, 600).width, 320);
        let low = Rect { top: 600, ..space };
        assert!(card(low, FULL, 4, true, 600).width > 256);
    }

    #[test]
    fn a_question_is_shown_whole_or_not_at_all() {
        for (width, height, screen) in [(1920, 1080, 1.0), (1920, 1080, 1.25), (1366, 768, 1.0), (3840, 2160, 1.5)] {
            let (size, margin) = ((SIGN_SIZE * screen) as i32, (SIGN_MARGIN * screen) as i32);
            let work_area = Rect { left: 0, top: 0, right: width, bottom: height - (48.0 * screen) as i32 };
            let stop = span(work_area.right - margin - size, work_area.bottom - margin - size, size, size);
            let space = room(work_area, stop, screen);
            let mut shown = 0;
            for lines in 1..200 {
                if let Some((layout, used)) = page(space, Scale { screen, text: 1.0 }, &vec!["x"; lines].join("\n")) {
                    assert!(space.bottom - layout.height >= space.top, "{lines} lines on {width}x{height}");
                    assert!(used.text >= SMALLEST_TEXT);
                    shown = lines;
                }
            }
            assert!((20..150).contains(&shown), "{shown} lines on {width}x{height}");
        }
    }

    #[test]
    fn signs_that_nobody_can_see_are_not_shown() {
        assert_eq!(tidy("report\u{202e}fdp.exe"), "reportfdp.exe");
        assert_eq!(tidy("\u{200b}\u{2066}"), "");
        assert_eq!(tidy("one\u{7}\ntwo"), "one\ntwo");
    }

    #[test]
    fn every_part_is_found_where_it_is_drawn() {
        let layout = arrange(CARD_WIDTH as i32, FULL, 3, true, |_, _| 19);
        for part in [Part::Choice(0), Part::Choice(2), Part::Field, Part::Send, Part::Close] {
            let area = layout.area_of(part).unwrap();
            let at = Point { x: area.left + 1, y: area.center().y };
            assert_eq!(layout.part_at(at), Some(part));
        }
        assert_eq!(layout.part_at(layout.question.center()), None);
        assert_eq!(layout.part_at(Point { x: -5, y: 40 }), None);
    }

    /// What the answers were for keys at these moments.
    fn answers(guard: &mut Guard, start: Instant, keys: &[(u64, Key)]) -> Vec<bool> {
        keys.iter().map(|(ms, key)| guard.key_counts(*key, false, start + Duration::from_millis(*ms))).collect()
    }

    #[test]
    fn keys_count_after_a_calm_moment_and_only_once_something_was_picked() {
        let start = Instant::now();
        let mut guard = Guard::new(start);
        assert_eq!(answers(&mut guard, start, &[(700, Key::Press)]), [false], "nothing was picked");
        assert_eq!(answers(&mut guard, start, &[(900, Key::Pick), (1000, Key::Press)]), [false, false], "too soon after that");
        assert_eq!(answers(&mut guard, start, &[(1600, Key::Held), (1610, Key::Pick), (1620, Key::Pick), (1630, Key::Press)]), [true; 4]);
        guard.activated(start + Duration::from_millis(5000));
        assert_eq!(answers(&mut guard, start, &[(5600, Key::Press)]), [false], "it lost the keyboard and got it back");
        guard.meant();
        assert!(guard.key_counts(Key::Other, true, start + Duration::from_millis(5610)), "typing in the field after a click on it");
        assert!(guard.key_counts(Key::Press, true, start + Duration::from_millis(5620)));
    }

    #[test]
    fn typing_for_another_window_never_answers() {
        let start = Instant::now();
        for pause in [520, 700, 3000] {
            let mut guard = Guard::new(start);
            let mut now = start + Duration::from_secs(20);
            guard.activated(now);
            for sign in "halo pak|selamat pagi|ya ya | ".chars() {
                now += Duration::from_millis(if sign == '|' { pause } else { 140 });
                let key = match sign {
                    '|' => continue,
                    ' ' => Key::Press,
                    _ => Key::Other,
                };
                assert!(!guard.key_counts(key, false, now), "'{sign}' with pauses of {pause} ms");
            }
        }
    }

    #[test]
    fn a_letter_takes_back_what_was_picked() {
        let start = Instant::now();
        let mut guard = Guard::new(start);
        assert_eq!(answers(&mut guard, start, &[(600, Key::Pick), (650, Key::Other), (1300, Key::Press)]), [true, false, false]);
        assert_eq!(answers(&mut guard, start, &[(1400, Key::Escape), (2000, Key::Escape)]), [false, true], "closing needs a calm moment");
    }

    #[test]
    fn clicks_count_after_a_calm_moment_and_not_when_the_card_just_moved() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut guard = Guard::new(start);
        for click in [200, 500, 800, 1100] {
            assert!(!guard.click_counts(at(click)), "clicks in a row were meant for something else: {click}");
        }
        assert!(guard.click_counts(at(1600)));
        assert!(guard.click_counts(at(1650)));
        guard.moved(at(3000));
        assert!(!guard.click_counts(at(3100)), "another part is under the pointer now");
        assert!(guard.click_counts(at(3700)));
    }

    #[test]
    fn empty_lines_cannot_push_the_choices_away() {
        assert_eq!(tidy("  One\n\n\n\nTwo  \r\nThree\n\n"), "One\n\nTwo\nThree");
        assert_eq!(tidy(&"\n".repeat(600)), "");
    }

    #[test]
    fn colors_change_gently_and_come_back() {
        let (mut view, part) = (View::default(), Some(Part::Choice(1)));
        assert!(view.warm_up(part, HOVER / 2, false));
        assert_eq!(view.warmth_of(Part::Choice(1)), 0.5);
        assert!(!view.warm_up(part, HOVER, false));
        assert_eq!(view.warmth_of(Part::Choice(1)), 1.0);
        assert!(view.warm_up(Some(Part::Close), HOVER / 4, false));
        assert_eq!((view.warmth_of(Part::Choice(1)), view.warmth_of(Part::Close)), (0.75, 0.25));
        assert!(!view.warm_up(None, Duration::ZERO, true), "at once for who wants no movement");
        assert_eq!(view, View::default());
    }

    #[test]
    fn the_card_is_solid_with_round_corners_and_a_shadow() {
        for (palette, scale) in [(LIGHT, 1.0), (DARK, 1.25), (LIGHT, 1.5), (DARK, 1.75), (LIGHT, 2.0), (DARK, 3.0)] {
            let layout = arrange((CARD_WIDTH * scale) as i32, Scale { screen: scale, text: 1.0 }, 2, true, |_, _| (16.0 * scale) as i32);
            let mut content = vec![[0; 4]; (layout.width * layout.height) as usize];
            let view = View { typed: "x".into(), focus: Some(Part::Field), ..View::default() };
            draw_shapes(&mut Drawing { pixels: &mut content, width: layout.width }, &layout, &view, &palette, scale);
            assert!(content.iter().all(|pixel| pixel[3] == 255));

            let more = shadow_room(scale);
            let (width, height) = (layout.width + 2 * more, layout.height + 2 * more);
            let mut pixels = vec![[9; 4]; (width * height) as usize];
            draw_card(&mut Drawing { pixels: &mut pixels, width }, &content, &layout, &palette, scale);
            let at = |x: i32, y: i32| pixels[((y + more) * width + x + more) as usize];
            assert!(pixels.iter().all(|pixel| pixel[..3].iter().all(|part| *part <= pixel[3])));
            assert!(at(0, 0)[3] < 60, "the corner is round");
            assert!(at(layout.width / 2, layout.height + 3)[3] > 10, "the shadow falls below");
            let edge = |x: i32, y: i32| x == 0 || y == 0 || x == width - 1 || y == height - 1;
            assert!((0..width * height).all(|i| !edge(i % width, i / width) || pixels[i as usize][3] <= 1), "it is not cut off");
            // The window with the controls lies exactly on the same picture.
            let less = corner_room(scale);
            for y in less..layout.height - less {
                for x in less..layout.width - less {
                    assert_eq!(at(x, y), content[(y * layout.width + x) as usize], "{x},{y} at {scale}");
                }
            }
        }
    }

    #[test]
    fn a_voice_is_chosen_by_language_and_not_by_country() {
        assert!(speaks("409;9", 0x0009));
        assert!(speaks("809", 0x0409));
        assert!(speaks("421", 0x0021));
        assert!(!speaks("409;9", 0x0421));
        assert!(!speaks("", 0x0409));
        assert!(!speaks("0;x", 0), "an unknown language has no voice");
    }
}
