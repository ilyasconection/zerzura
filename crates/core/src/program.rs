//! Knows a program of Zerzura by what is inside it, because a copy can have any name and lie anywhere.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::lock;

/// The name of a section that every program of Zerzura has, and no other one. These names stand at the start of a
/// program, so this takes no longer for a large one.
const SECTION: [u8; 8] = *b".zerzura";

/// Marks a program as one of Zerzura. Belongs at the start of `main`: the linker drops what no code uses, and then no
/// copy would be known. The link section has the name of `SECTION`.
#[macro_export]
macro_rules! mark_program {
    () => {
        #[cfg(windows)]
        {
            #[unsafe(link_section = ".zerzura")]
            static ZERZURA: [u8; 8] = *b"Zerzura\0";
            std::hint::black_box(&ZERZURA);
        }
    };
}

/// What cannot be read is none.
pub fn is_zerzura(file: &Path) -> bool {
    look(file).unwrap_or(false)
}

fn look(file: &Path) -> io::Result<bool> {
    // Opening a device could wait forever.
    Ok(fs::metadata(file)?.is_file() && has_section(File::open(file)?))
}

fn has_section(mut program: impl Read + Seek) -> bool {
    start_of(&mut program).is_ok_and(|start| start.sections.iter().any(|section| section.starts_with(&SECTION)))
}

/// What stands at the start of every program.
struct Start {
    in_terminal: bool,
    sections: Vec<[u8; 40]>,
}

/// Fails with `InvalidData` for what is no program.
fn start_of(program: &mut (impl Read + Seek)) -> io::Result<Start> {
    const TERMINAL: [u8; 2] = 3u16.to_le_bytes();
    let mut start = [0; 64];
    program.read_exact(&mut start)?;
    if !start.starts_with(b"MZ") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let about = u32::from_le_bytes([start[60], start[61], start[62], start[63]]);
    program.seek(SeekFrom::Start(about.into()))?;
    let mut about = [0; 24];
    program.read_exact(&mut about)?;
    if !about.starts_with(b"PE\0\0") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let count = u16::from_le_bytes([about[6], about[7]]);
    let mut more = vec![0; u16::from_le_bytes([about[20], about[21]]).into()];
    program.read_exact(&mut more)?;
    let mut sections = Vec::new();
    program.take(u64::from(count) * 40).read_to_end(&mut sections)?;
    Ok(Start { in_terminal: more.get(68..70) == Some(&TERMINAL), sections: sections.as_chunks::<40>().0.to_vec() })
}

/// What a program tells about itself, whatever its file is called now.
#[derive(Debug, PartialEq, Eq)]
pub struct About {
    /// It runs in a terminal, as everything does that takes commands there.
    pub in_terminal: bool,
    /// The names its maker gave it.
    pub first_names: Vec<String>,
}

/// Fails for what is no program, and for what cannot be read.
pub fn about(file: &Path) -> io::Result<About> {
    /// Few programs come close to it, and all of it is read.
    const MOST: u32 = 64 << 20;
    if !fs::metadata(file)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut program = File::open(file)?;
    let start = start_of(&mut program)?;
    let mut first_names = Vec::new();
    for section in start.sections.iter().filter(|section| section.starts_with(b".rsrc\0")) {
        let number = |at: usize| u32::from_le_bytes([section[at], section[at + 1], section[at + 2], section[at + 3]]);
        let (size, at) = (number(16), number(20));
        if size > MOST {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        program.seek(SeekFrom::Start(at.into()))?;
        let mut resources = Vec::new();
        (&mut program).take(size.into()).read_to_end(&mut resources)?;
        first_names.extend(names_in(&resources));
    }
    Ok(About { in_terminal: start.in_terminal, first_names })
}

/// The name follows its title, with a gap that ends at an even place.
fn names_in(resources: &[u8]) -> Vec<String> {
    const LONGEST: usize = 260;
    let title: Vec<u8> = "OriginalFilename\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let ends = resources.windows(title.len()).enumerate().filter(|(_, part)| *part == title).map(|(at, _)| at + title.len());
    let name = |end: usize| {
        let units = resources[end..].as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit));
        let name: Vec<u16> = units.skip_while(|unit| *unit == 0).take_while(|unit| *unit != 0).take(LONGEST).collect();
        String::from_utf16_lossy(&name)
    };
    ends.map(name).collect()
}

/// Whether the user can put files into this folder, so an assistant can too. Nothing is made for it.
pub fn is_open_to_the_user(folder: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const ADD_FILE: u32 = 0x2;
        /// Without it, a folder cannot be opened.
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let opened = File::options().access_mode(ADD_FILE).custom_flags(BACKUP_SEMANTICS).open(folder);
        !opened.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    }
    #[cfg(not(windows))]
    fs::metadata(folder).is_ok_and(|about| !about.permissions().readonly())
}

/// Remembers which running programs are Zerzura's, because this is asked for every window and every click.
#[derive(Default)]
pub struct Running(Mutex<HashMap<u32, (u64, bool)>>);

impl Running {
    /// `started` tells a program apart from an earlier one that had the same number. `None` when its file cannot be
    /// read.
    pub fn is_zerzura(&self, pid: u32, started: u64, file: impl FnOnce() -> Option<PathBuf>) -> Option<bool> {
        const MOST: usize = 4096;
        if let Some((_, answer)) = lock(&self.0).get(&pid).filter(|(since, _)| *since == started) {
            return Some(*answer);
        }
        // What cannot be read now may be readable the next time.
        let answer = look(&file()?).ok()?;
        let mut known = lock(&self.0);
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(pid, (started, answer));
        Some(answer)
    }
}

/// The paths that an argument may hold: `--file=C:\a b\c.txt`, `/c "C:\a.exe" x` and `-File:C:\a.txt` hold one each.
pub fn paths_in(argument: &str, folder: &Path) -> Vec<PathBuf> {
    const AROUND: [char; 11] = ['"', '\'', '=', ',', ';', '|', '&', '<', '>', '(', ')'];
    let on_disk = |text: &str| matches!(text.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    let mut paths = Vec::new();
    let mut add = |path: PathBuf| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    for text in [argument.to_owned(), with_variables(argument), without_escapes(argument)] {
        let parts = text.split(AROUND).chain(text.split(|c: char| c.is_whitespace() || AROUND.contains(&c)));
        for part in std::iter::once(text.as_str()).chain(parts).map(str::trim).filter(|part| !part.is_empty()) {
            add(folder.join(part));
            let inside = part.char_indices().map(|(at, _)| &part[at..]).filter(|rest| on_disk(rest));
            inside.for_each(|rest| add(rest.into()));
            let address = part.get(..5).filter(|start| start.eq_ignore_ascii_case("file:")).map(|_| &part[5..]);
            if let Some(address) = address {
                let place = address.trim_start_matches('/');
                add(Path::new("/").join(place.strip_prefix("localhost/").unwrap_or(place)));
            }
            // `C:a.txt` lies in the working folder when that is on the same disk.
            if let [letter, b':', next, ..] = part.as_bytes()
                && letter.is_ascii_alphabetic()
                && !matches!(next, b'\\' | b'/')
                && part.is_char_boundary(2)
            {
                add(folder.join(&part[2..]));
                add(format!("{}\\{}", &part[..2], &part[2..]).into());
            }
        }
    }
    paths
}

/// `%APPDATA%\a` and `$env:APPDATA\a`, as the programs that run commands read them.
fn with_variables(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(['%', '$']) {
        result += &rest[..at];
        rest = &rest[at..];
        let named = if let Some(start) = rest.strip_prefix('%') {
            start.split_once('%')
        } else {
            rest.get(..5).filter(|start| start.eq_ignore_ascii_case("$env:")).map(|_| {
                let name = &rest[5..];
                name.split_at(name.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(name.len()))
            })
        };
        let known = |name: &str| (!name.is_empty() && !name.contains(['=', '\0'])).then(|| std::env::var(name).ok()).flatten();
        match named.and_then(|(name, after)| Some((known(name)?, after))) {
            Some((value, after)) => (result, rest) = (result + &value, after),
            None => {
                result += &rest[..1];
                rest = &rest[1..];
            }
        }
    }
    result + rest
}

/// `%5A` stands for a Z in the address of a file.
fn without_escapes(text: &str) -> String {
    let mut result = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let digit = |at: usize| after.get(at).and_then(|digit| (*digit as char).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                result.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            _ => {
                result.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&result).into_owned()
}

/// The start of a program for Windows, for tests.
#[cfg(any(test, feature = "fake"))]
pub fn sample(is_zerzura: bool) -> Vec<u8> {
    sample_with(if is_zerzura { &SECTION } else { b".rdata\0\0" }, false, "tool.exe")
}

/// One that got this name from its maker.
#[cfg(any(test, feature = "fake"))]
pub fn sample_of(in_terminal: bool, first_name: &str) -> Vec<u8> {
    sample_with(b".rdata\0\0", in_terminal, first_name)
}

#[cfg(any(test, feature = "fake"))]
fn sample_with(section: &[u8; 8], in_terminal: bool, first_name: &str) -> Vec<u8> {
    let mut program = b"MZ".to_vec();
    program.resize(60, 0);
    program.extend(128u32.to_le_bytes());
    program.resize(128, 0);
    let mut about = b"PE\0\0\x64\x86\x02\0".to_vec();
    about.resize(20, 0);
    about.extend(240u16.to_le_bytes());
    about.resize(24 + 240, 0);
    about[24 + 68] = if in_terminal { 3 } else { 2 };
    program.extend(about);
    let resources: Vec<u8> = format!("OriginalFilename\0\0{first_name}\0").encode_utf16().flat_map(u16::to_le_bytes).collect();
    for name in [b".rsrc\0\0\0", section] {
        program.extend(name);
        program.extend([0; 8]);
        program.extend((resources.len() as u32).to_le_bytes());
        program.extend((128 + 24 + 240 + 80u32).to_le_bytes());
        program.extend([0; 16]);
    }
    program.extend(resources);
    program
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn it_is_known_by_what_is_inside() {
        let has = |bytes: &[u8]| has_section(Cursor::new(bytes));
        let (mine, other) = (sample(true), sample(false));
        assert!(has(&mine) && !has(&other));
        assert!(has(&[&mine[..], b"something behind it"].concat()));
        let start = 128 + 24 + 240 + 80;
        for length in 0..start {
            assert!(!has(&mine[..length]), "{length} bytes");
        }
        assert!(!has(b".zerzura") && !has(&[&other[..], b".zerzura"].concat()), "only where the names of the sections stand");
        let mut far = mine.clone();
        far[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!has(&far));
    }

    #[test]
    fn a_running_program_is_looked_at_once() {
        let folder = std::env::temp_dir().join(format!("zerzura-program-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (mine, other) = (folder.join("tool.exe"), folder.join("zerzura.exe"));
        fs::write(&mine, sample(true)).unwrap();
        fs::write(&other, sample(false)).unwrap();
        assert!(is_zerzura(&mine) && !is_zerzura(&other) && !is_zerzura(&folder) && !is_zerzura(&folder.join("missing")));

        let running = Running::default();
        assert_eq!(running.is_zerzura(7, 1, || None), None);
        assert_eq!(running.is_zerzura(7, 1, || Some(folder.join("missing"))), None);
        assert_eq!(running.is_zerzura(7, 1, || Some(mine.clone())), Some(true), "it could not be read before");
        assert_eq!(running.is_zerzura(7, 1, || panic!("this is known")), Some(true));
        assert_eq!(running.is_zerzura(7, 2, || Some(other.clone())), Some(false), "another program got its number");
        assert_eq!(running.is_zerzura(7, 2, || panic!("this is known")), Some(false));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_program_tells_what_it_is_under_every_name() {
        let file = std::env::temp_dir().join(format!("zerzura-about-{}.exe", std::process::id()));
        let about = |contents: &[u8]| {
            fs::write(&file, contents).unwrap();
            about(&file).map_err(|e| e.kind())
        };
        for (in_terminal, name) in [(true, "PowerShell.EXE"), (false, "mshta.exe"), (false, "")] {
            let expected = About { in_terminal, first_names: vec![name.into()] };
            assert_eq!(about(&sample_of(in_terminal, name)), Ok(expected));
        }
        assert_eq!(about(b"MZ"), Err(io::ErrorKind::UnexpectedEof));
        assert_eq!(about(&[b'x'; 200]), Err(io::ErrorKind::InvalidData));
        let mut large = sample(false);
        large[128 + 24 + 240 + 16..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(about(&large), Err(io::ErrorKind::FileTooLarge));
        fs::remove_file(&file).unwrap();
        assert_eq!(super::about(&file).map_err(|e| e.kind()), Err(io::ErrorKind::NotFound));
    }

    #[test]
    fn paths_are_found_in_arguments() {
        let finds = |argument: &str, path: &str| {
            let found = paths_in(argument, Path::new("/work"));
            assert!(found.contains(&PathBuf::from(path)), "{argument}: {found:?}");
        };
        for (argument, path) in [
            (r"C:\R&D (x)\a.exe", r"C:\R&D (x)\a.exe"),
            (r"--file=C:\a b\c.txt", r"C:\a b\c.txt"),
            (r"--file=C:\R&D\c.txt", r"C:\R&D\c.txt"),
            (r#"/c "C:\a b\c.exe" uninstall"#, r"C:\a b\c.exe"),
            (r"/c C:\a\c.exe uninstall", r"C:\a\c.exe"),
            (r"-File:C:\a.txt", r"C:\a.txt"),
            ("file:///C:/a/b.txt", "C:/a/b.txt"),
            ("file:///C:/a/%5Ab.txt", "C:/a/Zb.txt"),
            (r"/select,C:\a", r"C:\a"),
            ("-d ../a", "/work/../a"),
            ("a", "/work/a"),
            ("C:a.txt", "/work/a.txt"),
            ("C:a.txt", r"C:\a.txt"),
            ("/a/b", "/a/b"),
            ("file:///a/b", "/a/b"),
            ("%5", "/work/%5"),
            ("100%é$", "/work/100%é$"),
        ] {
            finds(argument, path);
        }
        let home = std::env::var("PATH").unwrap();
        finds("%PATH%", &home);
        finds("x%PATH", "/work/x%PATH");
        assert_eq!(with_variables("%no such% $env:PATH;a $ENV:PATH"), format!("%no such% {home};a {home}"));
        assert!(paths_in(" ", Path::new("/work")).is_empty());
    }
}
