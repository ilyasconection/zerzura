use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use zerzura_core::platform::*;
use zerzura_core::{Error, ErrorKind, Result};

use crate::rules::{self, LastInput, Stroke};
use crate::{Desktop, apps, record, refused, screen};

/// Keys that are down, with exactly what was sent for them. The window in front, and its keyboard layout with it,
/// can change before the key goes up, and then the same character would release another key.
#[derive(Default)]
pub struct HeldKeys(Mutex<Vec<(Key, Vec<Stroke>)>>);

/// Marks every event sent from here, so that Zerzura's own windows can leave them out: `GetMessageExtraInfo` returns it.
/// Looking before sending is not enough, because a question can appear in between.
pub const SENT_BY_US: usize = 0x5A5A_5552;

/// For everything in this program that sends input.
static LAST_INPUT: LastInput = LastInput::new();

impl Input for Desktop {
    fn pointer(&self) -> Result<Point> {
        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at) }.map_err(|error| refused("The pointer cannot be read, so the screen may be locked.", error))?;
        Ok(Point { x: at.x, y: at.y })
    }

    fn move_pointer(&self, to: Point) -> Result<()> {
        if unsafe { MonitorFromPoint(POINT { x: to.x, y: to.y }, MONITOR_DEFAULTTONULL) }.is_invalid() {
            let message = format!("{},{} is not on any screen. The pointer was not moved.", to.x, to.y);
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        let before = self.pointer()?;
        if before == to {
            return Ok(());
        }
        let metric = |index| unsafe { GetSystemMetrics(index) };
        let event = MOUSEINPUT {
            dx: rules::absolute(to.x, metric(SM_XVIRTUALSCREEN), metric(SM_CXVIRTUALSCREEN)),
            dy: rules::absolute(to.y, metric(SM_YVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)),
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            ..Default::default()
        };
        send(&[mouse_event(event)])?;
        // Windows does not say when it ignores a move, and a click would then land on the old spot.
        let sent = Instant::now();
        while self.pointer()? == before {
            if sent.elapsed() > Duration::from_millis(50) {
                let message = "Windows did not let the pointer move. A program that runs as administrator may be in front, or an app holds the \
                               pointer. Nothing was clicked. Ask the user to look at the screen.";
                return Err(Error::new(ErrorKind::Denied, message));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn mouse(&self, button: MouseButton, press: Press) -> Result<()> {
        if press == Press::Down {
            refuse_out_of_reach(screen::window_under(self.pointer()?))?;
        }
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let flags = match (rules::physical_button(button, swapped), press) {
            (MouseButton::Left, Press::Down) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, Press::Up) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, Press::Down) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, Press::Up) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, Press::Down) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, Press::Up) => MOUSEEVENTF_MIDDLEUP,
        };
        send(&[mouse_event(MOUSEINPUT { dwFlags: flags, ..Default::default() })])
    }

    fn wheel(&self, vertical: i32, horizontal: i32) -> Result<()> {
        let turns: Vec<INPUT> = [(vertical, MOUSEEVENTF_WHEEL), (horizontal, MOUSEEVENTF_HWHEEL)]
            .into_iter()
            .filter(|(notches, _)| *notches != 0)
            .map(|(notches, flags)| {
                let distance = notches.saturating_mul(WHEEL_DELTA as i32);
                mouse_event(MOUSEINPUT { mouseData: distance as u32, dwFlags: flags, ..Default::default() })
            })
            .collect();
        if turns.is_empty() {
            return Ok(());
        }
        refuse_out_of_reach(screen::window_under(self.pointer()?))?;
        send(&turns)
    }

    fn key(&self, key: Key, press: Press) -> Result<()> {
        if press == Press::Down {
            refuse_out_of_reach(screen::in_front())?;
        }
        let mut held = self.keys.0.lock().unwrap_or_else(|broken| broken.into_inner());
        let earlier = held.iter().rposition(|(down, _)| *down == key).map(|at| held.remove(at).1);
        match press {
            Press::Up => {
                let strokes = match earlier {
                    Some(strokes) => strokes,
                    None => vec![stroke(key)?.0],
                };
                release(&strokes)
            }
            Press::Down => {
                let strokes = match earlier {
                    Some(strokes) => strokes,
                    None => {
                        let (stroke, needed) = stroke(key)?;
                        let names: Vec<Key> = held.iter().map(|(down, _)| *down).collect();
                        let extra = match key {
                            Key::Char(character) => rules::also_held(character, needed, &names),
                            _ => Vec::new(),
                        };
                        extra.into_iter().filter_map(rules::named_key).chain([stroke]).collect()
                    }
                };
                let events: Vec<INPUT> = strokes.iter().map(|stroke| key_event(*stroke, Press::Down)).collect();
                if let Err(error) = send(&events) {
                    // Part of it may have gone through.
                    let _ = release(&strokes);
                    return Err(error);
                }
                held.push((key, strokes));
                Ok(())
            }
        }
    }

    fn character(&self, character: char) -> Result<()> {
        if character.is_control() {
            let message =
                "Line breaks, tabs and other control characters cannot be typed as text. This one was not typed. Press the key instead.";
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        refuse_out_of_reach(screen::in_front())?;
        // An emoji takes two units. They go in one call, so nothing can come in between.
        let mut units = [0; 2];
        let events: Vec<INPUT> = character
            .encode_utf16(&mut units)
            .iter()
            .flat_map(|unit| {
                let down = KEYBDINPUT { wScan: *unit, dwFlags: KEYEVENTF_UNICODE, ..Default::default() };
                [down, KEYBDINPUT { dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, ..down }]
            })
            .map(keyboard_event)
            .collect();
        send(&events)?;
        record::typed();
        Ok(())
    }

    fn person_seen(&self) -> Result<Option<Duration>> {
        look_for_person();
        Ok(LAST_INPUT.person_ago(now()))
    }
}

/// In milliseconds since Windows started.
fn now() -> u64 {
    unsafe { GetTickCount64() }
}

/// Windows only keeps the time of the very last input, whoever gave it.
fn look_for_person() {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    if unsafe { GetLastInputInfo(&mut last) }.as_bool() {
        LAST_INPUT.look(now(), last.dwTime);
    }
}

/// For what another program sent for this one until now.
pub fn count_as_ours() {
    LAST_INPUT.sent(now());
}

/// In older apps Windows chooses an entry with the mouse and puts it back, so that is no person. One that takes long waits
/// for a dialog, and somebody may be answering it.
pub fn as_ours<T>(act: impl FnOnce() -> T) -> T {
    look_for_person();
    let started = Instant::now();
    let result = act();
    if started.elapsed() < Duration::from_secs(1) {
        count_as_ours();
    }
    result
}

/// A mouse event that does nothing, but makes this program the one that gave the last input. Windows only lets that
/// program choose the window in front. Unlike the usual trick of pressing Alt, no menu opens and no key can get stuck.
pub fn claim_last_input() {
    let _ = send(&[mouse_event(MOUSEINPUT::default())]);
}

fn mouse_event(event: MOUSEINPUT) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwExtraInfo: SENT_BY_US, ..event } } }
}

fn keyboard_event(event: KEYBDINPUT) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { dwExtraInfo: SENT_BY_US, ..event } } }
}

fn key_event(stroke: Stroke, press: Press) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if stroke.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if press == Press::Up {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard_event(KEYBDINPUT { wVk: VIRTUAL_KEY(stroke.code), wScan: stroke.scan, dwFlags: flags, ..Default::default() })
}

fn release(strokes: &[Stroke]) -> Result<()> {
    let events: Vec<INPUT> = strokes.iter().rev().map(|stroke| key_event(*stroke, Press::Up)).collect();
    send(&events)
}

fn send(events: &[INPUT]) -> Result<()> {
    // Otherwise nobody would know anymore that a person was there just before.
    look_for_person();
    // Before and after, because other programs can hold it up on its way.
    count_as_ours();
    let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) } as usize;
    count_as_ours();
    if sent == events.len() {
        return Ok(());
    }
    let message = "Windows did not accept the input. The screen may be locked, or a program that runs as administrator or a permission question \
                   may be in front. Ask the user to look at the screen.";
    Err(Error::new(ErrorKind::Denied, message))
}

/// Our own windows are for the user. And Windows drops input to a program with more rights without telling,
/// so it would look as if it had worked.
fn refuse_out_of_reach(window: Option<HWND>) -> Result<()> {
    let Some(window) = window else { return Ok(()) };
    if screen::ours(window) {
        return Err(screen::only_for_the_user());
    }
    if !apps::outranks_us(screen::process_of(window)) {
        return Ok(());
    }
    let message = format!(
        "\"{}\" runs as administrator, and Windows does not let Zerzura click or type there. Nothing was done. Ask the user to do this step.",
        screen::title(window)
    );
    Err(Error::new(ErrorKind::Denied, message))
}

/// The key, and what has to be held as well to get the character: 1 for Shift, 2 for Ctrl, 4 for Alt.
fn stroke(key: Key) -> Result<(Stroke, u8)> {
    if let Some(stroke) = rules::named_key(key) {
        return Ok((stroke, 0));
    }
    let Key::Char(character) = key else {
        return Err(Error::new(ErrorKind::Invalid, format!("There is no key {key:?}. Nothing was pressed.")));
    };
    let missing = || {
        let message = format!("The user's keyboard has no key {character}. Nothing was pressed. Type it as text instead.");
        Error::new(ErrorKind::Invalid, message)
    };
    let layout = layout_in_front();
    let lower = character.to_lowercase().next().unwrap_or(character);
    let unit = u16::try_from(u32::from(lower)).map_err(|_| missing())?;
    let found = unsafe { VkKeyScanExW(unit, layout) };
    let (code, needed) = match found {
        -1 => (rules::shortcut_code(character).ok_or_else(missing)?, 0),
        found => (found as u16 & 0xFF, (found as u16 >> 8) as u8),
    };
    let scan = unsafe { MapVirtualKeyExW(u32::from(code), MAPVK_VK_TO_VSC_EX, Some(layout)) };
    Ok((Stroke { code, scan: scan as u16 & 0xFF, extended: scan & 0xFF00 == 0xE000 }, needed))
}

/// Each program can have its own layout, so ours says nothing.
fn layout_in_front() -> HKL {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe {
        let known = GetGUIThreadInfo(0, &mut info).is_ok();
        let window = if known && !info.hwndFocus.is_invalid() { info.hwndFocus } else { GetForegroundWindow() };
        GetKeyboardLayout(GetWindowThreadProcessId(window, None))
    }
}
