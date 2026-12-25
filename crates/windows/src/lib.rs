//! Zerzura's hands and eyes on Windows.

#[cfg(windows)]
pub mod admin;
#[cfg(windows)]
mod apps;
#[cfg(any(windows, test))]
mod ask;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod elements;
#[cfg(windows)]
mod files;
#[cfg(windows)]
mod input;
#[cfg(windows)]
pub mod install;
#[cfg(any(windows, test))]
pub mod read;
#[cfg(any(windows, test))]
mod record;
#[cfg(any(windows, test))]
pub mod remote;
#[cfg(windows)]
mod screen;
#[cfg(any(windows, test))]
mod secrets;
#[cfg(any(windows, test))]
mod sign;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
#[doc(hidden)]
pub use record::start_times;
#[cfg(windows)]
pub use sign::Sign;
#[cfg(windows)]
pub use tray::Tray;

/// The Windows desktop of the signed-in user.
#[cfg(windows)]
#[derive(Default)]
pub struct Desktop {
    elements: elements::Reader,
    keys: input::HeldKeys,
}

#[cfg(windows)]
impl Desktop {
    /// Call once, before any window is made or measured.
    pub fn new() -> Self {
        screen::use_real_pixels();
        Self::default()
    }
}

/// Of a library that is only looked up when it is needed. It has another type in truth.
#[cfg(windows)]
pub(crate) type Function = unsafe extern "system" fn() -> isize;

/// Only among the libraries of Windows.
#[cfg(windows)]
pub(crate) fn look_up(library: windows::core::PCWSTR, name: windows::core::PCSTR) -> Option<Function> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    unsafe { GetProcAddress(LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?, name) }
}

/// For a call Windows turned down. `what` says what was tried and what did not happen.
#[cfg(windows)]
pub(crate) fn refused(what: &str, error: windows::core::Error) -> zerzura_core::Error {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_WINDOW_HANDLE};
    use zerzura_core::ErrorKind;
    let kind = match error.code() {
        code if code == ERROR_ACCESS_DENIED.to_hresult() => ErrorKind::Denied,
        code if code == ERROR_INVALID_WINDOW_HANDLE.to_hresult() => ErrorKind::NotFound,
        _ => ErrorKind::Failed,
    };
    zerzura_core::Error::new(kind, format!("{what} Windows says: {}", error.message().trim()))
}

/// Everything that can be decided without asking Windows, so it is tested on any system.
#[cfg(any(windows, test))]
mod rules {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use zerzura_core::platform::{Key, MouseButton, Rect};

    /// When a person used the mouse or the keyboard last. Windows counts what is sent from here too, and does not tell who
    /// it was. All times are in milliseconds since Windows started.
    pub struct LastInput {
        ours: AtomicU64,
        /// 0 for nobody yet.
        person: AtomicU64,
    }

    impl LastInput {
        /// Input this soon after our own is most likely our own, because clocks and counting are not that exact.
        const OURS: u64 = 100;
        /// By how much the time of an input can be ahead of the clock.
        const AHEAD: u32 = 10_000;

        pub const fn new() -> Self {
            Self { ours: AtomicU64::new(0), person: AtomicU64::new(0) }
        }

        /// Something was sent from here.
        pub fn sent(&self, now: u64) {
            self.ours.fetch_max(now, Ordering::AcqRel);
        }

        /// `last` is the time of the last input as Windows tells it: in 32 bits, so it starts over every 49 days.
        pub fn look(&self, now: u64, last: u32) {
            let ago = (now as u32).wrapping_sub(last);
            let ago = if ago > u32::MAX - Self::AHEAD { 0 } else { ago };
            let last = now.saturating_sub(ago.into());
            if last > self.ours.load(Ordering::Acquire) + Self::OURS {
                self.person.fetch_max(last, Ordering::AcqRel);
            }
        }

        pub fn person_ago(&self, now: u64) -> Option<Duration> {
            let person = self.person.load(Ordering::Acquire);
            (person > 0).then(|| Duration::from_millis(now.saturating_sub(person)))
        }
    }

    /// Where a pixel lies on the scale of 0 to 65535 that spans all screens together.
    /// Aims a quarter into the pixel: Windows cuts off the remainder, and this also holds if it rounds.
    pub fn absolute(pixel: i32, start: i32, size: i32) -> i32 {
        ((i64::from(pixel) - i64::from(start)) * 65536 + 16384).div_euclid(i64::from(size.max(1))) as i32
    }

    /// Input is sent for the physical button. When the user swapped them, a normal click is the right one.
    pub fn physical_button(button: MouseButton, swapped: bool) -> MouseButton {
        match (button, swapped) {
            (MouseButton::Left, true) => MouseButton::Right,
            (MouseButton::Right, true) => MouseButton::Left,
            _ => button,
        }
    }

    /// One physical key. Apps look at the code, remote desktops and games at the scan code.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Stroke {
        pub code: u16,
        pub scan: u16,
        /// Tells Home from the 7 on the number pad, among others.
        pub extended: bool,
    }

    /// `None` for characters, whose place depends on the keyboard layout, and for keys that do not exist.
    pub fn named_key(key: Key) -> Option<Stroke> {
        let (code, scan, extended) = match key {
            Key::Control => (0xA2, 0x1D, false),
            Key::Alt => (0xA4, 0x38, false),
            Key::Shift => (0xA0, 0x2A, false),
            Key::Meta => (0x5B, 0x5B, true),
            Key::Enter => (0x0D, 0x1C, false),
            Key::Tab => (0x09, 0x0F, false),
            Key::Escape => (0x1B, 0x01, false),
            Key::Space => (0x20, 0x39, false),
            Key::Backspace => (0x08, 0x0E, false),
            Key::Delete => (0x2E, 0x53, true),
            Key::Insert => (0x2D, 0x52, true),
            Key::Home => (0x24, 0x47, true),
            Key::End => (0x23, 0x4F, true),
            Key::PageUp => (0x21, 0x49, true),
            Key::PageDown => (0x22, 0x51, true),
            Key::Up => (0x26, 0x48, true),
            Key::Down => (0x28, 0x50, true),
            Key::Left => (0x25, 0x4B, true),
            Key::Right => (0x27, 0x4D, true),
            Key::CapsLock => (0x14, 0x3A, false),
            Key::PrintScreen => (0x2C, 0x37, true),
            Key::ContextMenu => (0x5D, 0x5D, true),
            Key::F(n @ 1..=10) => (0x6F + u16::from(n), 0x3A + u16::from(n), false),
            Key::F(n @ 11..=12) => (0x6F + u16::from(n), 0x4C + u16::from(n), false),
            Key::F(n @ 13..=23) => (0x6F + u16::from(n), 0x57 + u16::from(n), false),
            Key::F(24) => (0x87, 0x76, false),
            Key::F(_) | Key::Char(_) => return None,
        };
        Some(Stroke { code, scan, extended })
    }

    /// The key that carries a letter or digit on every layout, also where it types something else (Cyrillic, Greek).
    pub fn shortcut_code(character: char) -> Option<u16> {
        character.is_ascii_alphanumeric().then(|| character.to_ascii_uppercase() as u16)
    }

    /// What must be held as well to get this character. `needed` has 1 for Shift, 2 for Ctrl and 4 for Alt.
    /// Ctrl+1 is the key with the 1 on it, even where typing a 1 takes Shift (French).
    pub fn also_held(character: char, needed: u8, held: &[Key]) -> Vec<Key> {
        let shortcut = held.iter().any(|key| matches!(key, Key::Control | Key::Alt | Key::Meta));
        if character.is_alphabetic() || (shortcut && character.is_ascii_digit()) {
            return Vec::new();
        }
        [(1, Key::Shift), (2, Key::Control), (4, Key::Alt)]
            .into_iter()
            .filter(|(bit, key)| needed & bit != 0 && !held.contains(key))
            .map(|(_, key)| key)
            .collect()
    }

    /// The whole window for a wanted visible part: Windows counts an unseen border of a few pixels as window.
    pub fn with_border(wanted: Rect, visible: Rect, whole: Rect) -> Rect {
        Rect {
            left: wanted.left + (whole.left - visible.left),
            top: wanted.top + (whole.top - visible.top),
            right: wanted.right + (whole.right - visible.right),
            bottom: wanted.bottom + (whole.bottom - visible.bottom),
        }
    }

    /// Quotes one argument the way programs take their command line apart (CommandLineToArgvW).
    /// Backslashes only count as escapes in front of a quote.
    pub fn quote(argument: &str) -> String {
        if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\u{b}', '"']) {
            return argument.to_owned();
        }
        let mut quoted = String::from("\"");
        let mut backslashes = 0;
        for character in argument.chars() {
            match character {
                '\\' => backslashes += 1,
                '"' => {
                    quoted.extend(std::iter::repeat_n('\\', backslashes + 1));
                    backslashes = 0;
                }
                _ => backslashes = 0,
            }
            quoted.push(character);
        }
        quoted.extend(std::iter::repeat_n('\\', backslashes));
        quoted.push('"');
        quoted
    }

    pub fn arguments(args: &[String]) -> String {
        args.iter().map(|arg| quote(arg)).collect::<Vec<_>>().join(" ")
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Target {
        /// `https://example.com`, `mailto:`, `ms-settings:display`.
        Address,
        FullPath,
        /// Would depend on the folder Zerzura happens to run in.
        RelativePath,
        /// `notepad`, `excel.exe`.
        Name,
    }

    pub fn target(app: &str) -> Target {
        let bytes = app.as_bytes();
        let separator = |at: usize| matches!(bytes.get(at), Some(b'\\' | b'/'));
        if bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':') {
            return if separator(2) { Target::FullPath } else { Target::RelativePath };
        }
        if separator(0) && separator(1) {
            return Target::FullPath;
        }
        if let Some((scheme, _)) = app.split_once(':')
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return Target::Address;
        }
        if app.contains(['\\', '/']) { Target::RelativePath } else { Target::Name }
    }

    /// The part of an address before the colon, in small letters.
    pub fn scheme(address: &str) -> String {
        address.split(':').next().unwrap_or_default().to_ascii_lowercase()
    }

    /// A Store app by its identity: `shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`.
    /// Other `shell:` addresses lead to files.
    pub fn is_store_app(address: &str) -> bool {
        const START: &str = r"shell:appsfolder\";
        address.get(..START.len()).is_some_and(|start| start.eq_ignore_ascii_case(START))
            && address[START.len()..].split_once('!').is_some_and(|(package, app)| !package.is_empty() && !app.is_empty())
            && !address[START.len()..].contains(['\\', '/', ':'])
    }

    /// Windows ignores dots and spaces at the end of a file name.
    fn extension(app: &str) -> Option<String> {
        let file = app.rsplit(['\\', '/']).next()?.trim_end_matches(['.', ' ']);
        file.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase())
    }

    pub fn is_program(path: &str) -> bool {
        extension(path).is_some_and(|extension| matches!(extension.as_str(), "exe" | "com"))
    }

    pub fn is_shortcut(path: &str) -> bool {
        extension(path).is_some_and(|extension| extension == "lnk")
    }

    /// Files whose app in Windows takes administrator rights as soon as it opens.
    pub fn opens_as_administrator(path: &str) -> bool {
        extension(path).is_some_and(|extension| matches!(extension.as_str(), "msc" | "reg" | "msu"))
    }

    /// Batch files read their arguments a second time, by other rules, so these signs would run as commands.
    pub fn batch_would_misread(args: &[String]) -> bool {
        args.iter().any(|arg| arg.contains(['&', '|', '<', '>', '^', '%', '!', '"', '(', ')', '\r', '\n']))
    }

    /// Classic Windows text fields show a lone line feed as nothing at all.
    pub fn windows_lines(text: &str) -> String {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    }

    pub fn plain_lines(text: &str) -> String {
        text.replace("\r\n", "\n")
    }

    /// Explorer and most apps do not take the `\\?\` form that Rust returns for a resolved path.
    pub fn everyday_path(path: &str) -> String {
        match path.strip_prefix(r"\\?\") {
            Some(rest) => match rest.strip_prefix(r"UNC\") {
                Some(share) => format!(r"\\{share}"),
                None if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
                None => path.to_owned(),
            },
            None => path.to_owned(),
        }
    }

    /// Whether Windows starts exactly the file that this path names. It drops dots and spaces at the end of a name, for
    /// one, so a program in `Zerzura.` would be another one than the path says. Only on a disk of this computer.
    pub fn is_exact_path(path: &str) -> bool {
        /// Longer ones only work with some of the functions of Windows.
        const LONGEST: usize = 259;
        let is_exact = |name: &str| {
            let is_odd = |sign: char| sign < ' ' || r#"/:*?"<>|"#.contains(sign);
            !name.is_empty() && !name.ends_with(['.', ' ']) && !name.contains(is_odd)
        };
        let mut names = path.split('\\');
        let is_disk = |disk: &str| matches!(disk.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
        names.next().is_some_and(is_disk) && names.clone().next().is_some() && names.all(is_exact) && path.encode_utf16().count() <= LONGEST
    }

    /// The names and values in a list from Windows. Its first lines can be about drives, with a name that starts with `=`.
    pub fn read_surroundings(list: &str) -> Vec<(String, String)> {
        let lines = list.split('\0').filter_map(|line| line.split_once('='));
        lines.filter(|(name, _)| !name.is_empty()).map(|(name, value)| (name.to_owned(), value.to_owned())).collect()
    }

    /// Whether something about the rights of a program may be so. What Windows does not tell may be: it is better to be
    /// careful for nothing than not to be.
    pub fn may_be(answer: Option<bool>) -> bool {
        answer != Some(false)
    }

    /// The names under which programs look for the folder of Windows and its disk.
    pub fn places_of_windows(folder: &str) -> Option<[(String, String); 3]> {
        let disk = folder.get(..2).filter(|disk| disk.ends_with(':'))?;
        Some([("SystemDrive", disk), ("SystemRoot", folder), ("windir", folder)].map(|(name, value)| (name.to_owned(), value.to_owned())))
    }

    /// The surroundings of a program with administrator rights, which everything it starts gets too: those of the
    /// computer, and of its own only what says who the user is. Every program of the user can add others, and some of
    /// them name a library to load.
    pub fn safe_surroundings(
        of_the_computer: Vec<(String, String)>,
        own: &[(String, String)],
        places: [(String, String); 3],
    ) -> Vec<(String, String)> {
        const ABOUT_THE_USER: [&str; 10] = [
            "APPDATA",
            "HOMEDRIVE",
            "HOMEPATH",
            "LOCALAPPDATA",
            "LOGONSERVER",
            "SESSIONNAME",
            "USERDOMAIN",
            "USERDOMAIN_ROAMINGPROFILE",
            "USERNAME",
            "USERPROFILE",
        ];
        let is_about_the_user = |name: &str| ABOUT_THE_USER.iter().any(|known| known.eq_ignore_ascii_case(name));
        let mut all = of_the_computer;
        all.retain(|(name, _)| !is_about_the_user(name) && !places.iter().any(|(place, _)| place.eq_ignore_ascii_case(name)));
        all.extend(own.iter().filter(|(name, _)| is_about_the_user(name)).cloned());
        all.extend(places);
        all
    }

    /// The clipboard's list of files: a DROPFILES header, then each path ended by a zero, then one more zero.
    pub fn file_list(paths: &[String]) -> Vec<u8> {
        const HEADER: u32 = 20;
        let mut bytes = Vec::new();
        for field in [HEADER, 0, 0, 0, 1] {
            bytes.extend_from_slice(&u32::to_le_bytes(field));
        }
        for path in paths {
            bytes.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        bytes.extend([0, 0]);
        bytes
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn ago(input: &LastInput, now: u64) -> Option<u64> {
            input.person_ago(now).map(|ago| ago.as_millis() as u64)
        }

        #[test]
        fn a_person_is_told_from_what_was_sent_from_here() {
            let input = LastInput::new();
            assert_eq!(ago(&input, 5_000), None);
            input.look(5_000, 4_000);
            assert_eq!(ago(&input, 5_000), Some(1_000), "before anything was sent from here, it was a person");
            input.sent(6_000);
            // Windows counts it a little later.
            for last in [5_990, 6_000, 6_016, 6_100] {
                input.look(9_000, last);
                assert_eq!(ago(&input, 9_000), Some(5_000), "{last} is our own");
            }
            input.look(9_000, 6_101);
            assert_eq!(ago(&input, 9_000), Some(2_899));
        }

        #[test]
        fn a_person_is_remembered_when_something_is_sent_after_that() {
            let input = LastInput::new();
            input.sent(1_000);
            input.look(2_000, 1_900);
            input.sent(2_000);
            input.look(2_500, 2_000);
            assert_eq!(ago(&input, 2_500), Some(600));
            input.sent(3_000);
            // An answer that comes late does not turn the time back.
            input.sent(2_900);
            input.look(3_050, 3_050);
            assert_eq!(ago(&input, 3_050), Some(1_150));
        }

        #[test]
        fn the_short_clock_of_windows_may_start_over() {
            const ROUND: u64 = 1 << 32;
            let input = LastInput::new();
            input.sent(ROUND - 5_000);
            input.look(ROUND + 1_000, u32::MAX - 999);
            assert_eq!(ago(&input, ROUND + 1_000), Some(2_000), "just before it started over");
            input.look(ROUND + 1_000, 400);
            assert_eq!(ago(&input, ROUND + 1_000), Some(600), "just after");
            input.look(3 * ROUND + 50, 60);
            assert_eq!(ago(&input, 3 * ROUND + 50), Some(0), "a little ahead of the clock is now, and not 49 days ago");
            let input = LastInput::new();
            // Longer ago than half a round.
            input.sent(10_000);
            input.look(3_000_000_000, 20_000);
            assert_eq!(ago(&input, 3_000_000_000), Some(2_999_980_000));
        }

        #[test]
        fn a_pointer_position_lands_on_its_own_pixel() {
            let screens = [(0, 1080), (0, 1920), (-1920, 3840), (-2560, 4480), (-1080, 2520), (-3840, 11520), (0, 1366), (-7, 15360)];
            for (start, size) in screens {
                for pixel in start..start + size {
                    let sent = i64::from(absolute(pixel, start, size));
                    assert!((0..=65535).contains(&sent), "{pixel} of {start}+{size} gives {sent}");
                    let offset = i64::from(pixel - start);
                    let size = i64::from(size);
                    assert_eq!(sent * size / 65536, offset, "cut off");
                    assert_eq!(sent * size / 65535, offset, "cut off, counted to 65535");
                    assert_eq!((sent * size + 32768) / 65536, offset, "rounded");
                }
            }
        }

        #[test]
        fn a_click_stays_a_click_with_swapped_buttons() {
            assert_eq!(physical_button(MouseButton::Left, false), MouseButton::Left);
            assert_eq!(physical_button(MouseButton::Left, true), MouseButton::Right);
            assert_eq!(physical_button(MouseButton::Right, true), MouseButton::Left);
            assert_eq!(physical_button(MouseButton::Middle, true), MouseButton::Middle);
        }

        #[test]
        fn keys_have_the_codes_of_a_real_keyboard() {
            let stroke = |code, scan, extended| Some(Stroke { code, scan, extended });
            assert_eq!(named_key(Key::Enter), stroke(0x0D, 0x1C, false));
            assert_eq!(named_key(Key::Home), stroke(0x24, 0x47, true));
            assert_eq!(named_key(Key::F(1)), stroke(0x70, 0x3B, false));
            assert_eq!(named_key(Key::F(10)), stroke(0x79, 0x44, false));
            assert_eq!(named_key(Key::F(11)), stroke(0x7A, 0x57, false));
            assert_eq!(named_key(Key::F(12)), stroke(0x7B, 0x58, false));
            assert_eq!(named_key(Key::F(13)), stroke(0x7C, 0x64, false));
            assert_eq!(named_key(Key::F(23)), stroke(0x86, 0x6E, false));
            assert_eq!(named_key(Key::F(24)), stroke(0x87, 0x76, false));
            assert_eq!(named_key(Key::F(0)), None);
            assert_eq!(named_key(Key::F(25)), None);
            for key in
                [Key::Up, Key::Down, Key::Left, Key::Right, Key::End, Key::PageUp, Key::PageDown, Key::Insert, Key::Delete, Key::Meta]
            {
                assert!(named_key(key).unwrap().extended, "{key:?} would be read as a number pad key");
            }
        }

        #[test]
        fn signs_bring_their_shift_and_shortcuts_do_not() {
            assert_eq!(also_held('+', 1, &[Key::Control]), [Key::Shift]);
            assert_eq!(also_held('+', 1, &[Key::Control, Key::Shift]), []);
            assert_eq!(also_held('-', 0, &[Key::Control]), []);
            assert_eq!(also_held('T', 1, &[Key::Control]), []);
            assert_eq!(also_held('1', 1, &[Key::Control]), []);
            assert_eq!(also_held('1', 1, &[]), [Key::Shift]);
            assert_eq!(also_held('@', 6, &[]), [Key::Control, Key::Alt]);
        }

        #[test]
        fn letters_and_digits_have_a_key_on_every_layout() {
            assert_eq!(shortcut_code('c'), Some(0x43));
            assert_eq!(shortcut_code('C'), Some(0x43));
            assert_eq!(shortcut_code('7'), Some(0x37));
            assert_eq!(shortcut_code('é'), None);
            assert_eq!(shortcut_code('+'), None);
        }

        #[test]
        fn the_unseen_border_is_added_around_the_wanted_area() {
            let visible = Rect { left: 100, top: 50, right: 500, bottom: 350 };
            let whole = Rect { left: 93, top: 50, right: 507, bottom: 357 };
            let wanted = Rect { left: -1200, top: 10, right: -800, bottom: 210 };
            assert_eq!(with_border(wanted, visible, whole), Rect { left: -1207, top: 10, right: -793, bottom: 217 });
        }

        #[test]
        fn arguments_arrive_as_they_were_given() {
            let cases = [
                ("plain", "plain"),
                ("", r#""""#),
                ("two words", r#""two words""#),
                (r"C:\no spaces\", r#""C:\no spaces\\""#),
                (r"C:\plain\", r"C:\plain\"),
                (r#"say "hi""#, r#""say \"hi\"""#),
                (r#"a\"b"#, r#""a\\\"b""#),
                (r"a\\b c", r#""a\\b c""#),
                ("tab\there", "\"tab\there\""),
            ];
            for (given, expected) in cases {
                assert_eq!(quote(given), expected);
            }
        }

        /// The documented reading rules, to prove that quoting survives them.
        fn read_back(line: &str) -> Vec<String> {
            let (mut args, mut current, mut quoted, mut started) = (vec![], String::new(), false, false);
            let mut rest = line.chars().peekable();
            while let Some(character) = rest.next() {
                match character {
                    '\\' => {
                        let mut count = 1;
                        while rest.next_if_eq(&'\\').is_some() {
                            count += 1;
                        }
                        let before_quote = rest.peek() == Some(&'"');
                        current.extend(std::iter::repeat_n('\\', if before_quote { count / 2 } else { count }));
                        if before_quote && count % 2 == 1 {
                            current.extend(rest.next());
                        }
                        started = true;
                    }
                    '"' => {
                        quoted = !quoted;
                        started = true;
                    }
                    ' ' | '\t' if !quoted => {
                        if std::mem::take(&mut started) {
                            args.push(std::mem::take(&mut current));
                        }
                    }
                    _ => {
                        current.push(character);
                        started = true;
                    }
                }
            }
            if started {
                args.push(current);
            }
            args
        }

        #[test]
        fn every_mix_of_quotes_backslashes_and_spaces_survives() {
            let signs = ['a', ' ', '"', '\\'];
            let mut args = vec![String::new()];
            for length in 1..=5u32 {
                for number in 0..4usize.pow(length) {
                    args.push((0..length).map(|place| signs[number / 4usize.pow(place) % 4]).collect());
                }
            }
            assert_eq!(read_back(&arguments(&args)), args);
        }

        #[test]
        fn what_to_open_is_told_apart() {
            let cases = [
                ("notepad", Target::Name),
                ("excel.exe", Target::Name),
                (r"C:\Program Files\App\app.exe", Target::FullPath),
                ("c:/temp/a.txt", Target::FullPath),
                (r"\\server\share\a.docx", Target::FullPath),
                ("c:a.txt", Target::RelativePath),
                (r"folder\a.exe", Target::RelativePath),
                (r"\temp\a.txt", Target::RelativePath),
                ("./a.exe", Target::RelativePath),
                ("https://example.com/a?b=c", Target::Address),
                ("ms-settings:display", Target::Address),
                ("mailto:someone@example.com", Target::Address),
                ("1:2", Target::Name),
            ];
            for (app, expected) in cases {
                assert_eq!(target(app), expected, "{app}");
            }
        }

        #[test]
        fn only_store_apps_are_opened_through_the_shell() {
            assert_eq!(scheme("HTTPS://example.com:80/a:b"), "https");
            assert!(is_store_app(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
            assert!(is_store_app(r"SHELL:appsfolder\A.B_c!App"));
            for other in [
                r"shell:Downloads\setup.exe",
                r"shell:AppsFolder\{00000000-0000-0000-0000-000000000000}\App!1\app.exe",
                r"shell:AppsFolder\Company.App",
                r"shell:AppsFolder\!App",
                r"shell:AppsFolder\A!",
                "shell:",
                "shell:é",
                "file:///C:/setup.exe",
            ] {
                assert!(!is_store_app(other), "{other}");
            }
        }

        #[test]
        fn programs_and_batch_files_are_recognized_by_name() {
            assert!(is_program(r"C:\a.b\App.EXE"));
            assert!(!is_program(r"C:\a.exe\readme"));
            assert!(!is_program("a.docx"));
            assert!(is_program(r"C:\app.exe. ."));
            assert!(is_shortcut(r"C:\Users\a\Desktop\Word.LNK."));
            assert!(!is_shortcut(r"C:\a.lnk\readme.txt"));
            assert!(opens_as_administrator(r"C:\Windows\System32\services.msc"));
            assert!(!opens_as_administrator(r"C:\a.reg\readme.txt"));
            assert!(batch_would_misread(&["a".into(), "a & del b".into()]));
            assert!(!batch_would_misread(&["two words".into(), r"C:\a-b_c.txt".into()]));
        }

        #[test]
        fn line_ends_are_converted_once() {
            assert_eq!(windows_lines("a\nb\r\nc"), "a\r\nb\r\nc");
            assert_eq!(plain_lines("a\r\nb\nc\r"), "a\nb\nc\r");
        }

        #[test]
        fn paths_are_written_the_way_apps_expect() {
            assert_eq!(everyday_path(r"\\?\C:\a b\c.txt"), r"C:\a b\c.txt");
            assert_eq!(everyday_path(r"\\?\UNC\server\share\c.txt"), r"\\server\share\c.txt");
            assert_eq!(everyday_path(r"\\?\Volume{1}\c.txt"), r"\\?\Volume{1}\c.txt");
            assert_eq!(everyday_path(r"C:\c.txt"), r"C:\c.txt");
        }

        #[test]
        fn what_is_not_known_about_the_rights_counts_as_more() {
            assert_eq!([Some(true), None, Some(false)].map(may_be), [true, true, false]);
            // Also when every program of the user has them.
            let admin = include_str!("admin.rs").split_once("pub fn only_libraries_of_windows() -> Result<()> {").unwrap().1;
            assert!(admin.trim_start().starts_with("if !is_administrator() {"));
        }

        #[test]
        fn nothing_that_the_user_added_surrounds_an_administrator() {
            assert_eq!((places_of_windows(""), places_of_windows("\\\\server\\share")), (None, None));
            let list = "=C:=C:\\work\0Path=C:\\Windows;C:\\a=b\0windir=C:\\evil\0SYSTEMROOT=C:\\evil\0TEMP=C:\\Windows\\Temp\0USERPROFILE=C:\\Home\\Default\0\0";
            let computer = read_surroundings(list);
            assert_eq!(computer.len(), 5);
            assert_eq!(computer[0], ("Path".into(), "C:\\Windows;C:\\a=b".into()));
            let own = read_surroundings(
                "COR_ENABLE_PROFILING=1\0COR_PROFILER_PATH=C:\\evil.dll\0PATH=C:\\evil\0windir=C:\\evil\0TEMP=C:\\evil\0UserProfile=C:\\Home\\Me\0USERNAME=Me",
            );
            let mut safe = safe_surroundings(computer, &own, places_of_windows("C:\\Windows").unwrap());
            safe.sort();
            let expected = [
                ("Path", "C:\\Windows;C:\\a=b"),
                ("SystemDrive", "C:"),
                ("SystemRoot", "C:\\Windows"),
                ("TEMP", "C:\\Windows\\Temp"),
                ("USERNAME", "Me"),
                ("UserProfile", "C:\\Home\\Me"),
                ("windir", "C:\\Windows"),
            ];
            assert_eq!(safe, expected.map(|(name, value)| (name.to_owned(), value.to_owned())));
        }

        #[test]
        fn only_paths_that_windows_leaves_alone_are_exact() {
            for path in [r"C:\a.b\Program Files (x86)\ä 東.exe", r"d:\zerzura.exe", r"C:\.hidden\ a\b"] {
                assert!(is_exact_path(path), "{path}");
            }
            let changed = [
                r"C:\name.\zerzura.exe",
                r"C:\name \zerzura.exe",
                r"C:\name\zerzura.exe.",
                r"C:\name\zerzura.exe ",
                r"C:\name\..\zerzura.exe",
                r"C:\name\.\zerzura.exe",
                r"C:\name\\zerzura.exe",
                r"C:\name/zerzura.exe",
                r"C:\name\zerzura.exe:stream",
                r"C:\na*me\zerzura.exe",
                "C:\\na\u{1}me\\zerzura.exe",
                r"C:\",
                r"C:",
                r"C:zerzura.exe",
                r"\\server\share\zerzura.exe",
                r"\\?\C:\name\zerzura.exe",
                r"\Device\HarddiskVolume3\zerzura.exe",
                r"zerzura.exe",
                "",
            ];
            for path in changed {
                assert!(!is_exact_path(path), "{path}");
            }
            let long = |length: usize| format!(r"C:\{}", "a".repeat(length - 3));
            assert!(is_exact_path(&long(259)) && !is_exact_path(&long(260)));
        }

        #[test]
        fn a_file_list_has_the_layout_of_dropfiles() {
            let list = file_list(&["C:\\a".into(), "D:\\é".into()]);
            assert_eq!(&list[..20], [20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
            let text: Vec<u16> = list[20..].as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
            assert_eq!(String::from_utf16(&text).unwrap(), "C:\\a\0D:\\é\0\0");
        }
    }
}
