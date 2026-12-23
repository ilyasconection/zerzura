//! Bypass needs the yes of the owner. The word in `config.json` is not enough, because an assistant could type it
//! there. The yes is kept in a file next to them, sealed by the system for this user and for these settings. It holds a
//! number, and only counts while the system has the same one: a copy that somebody kept is worth nothing later.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::install::{new_key, read_settings};
use crate::mode::Mode;

/// What only this user on this computer can make and open.
pub trait Seal {
    fn seal(&self, text: &str) -> Result<Vec<u8>>;
    /// `None` for what this user did not seal here.
    fn open(&self, sealed: &[u8]) -> Option<String>;
    /// Tells this user apart from all others, also after a change of name.
    fn user(&self) -> Result<String>;
    /// The number that belongs to the yes under this name now. It is kept where no tool reaches it. Without one, no yes
    /// counts.
    fn number(&self, name: &str) -> Option<String>;
    /// Without a number, the last one is forgotten.
    fn set_number(&self, name: &str, number: Option<&str>) -> Result<()>;
}

pub fn file(settings: &Path) -> PathBuf {
    settings.with_file_name("bypass.sealed")
}

/// The settings as Windows compares paths.
fn name(settings: &Path) -> String {
    std::path::absolute(settings).unwrap_or_else(|_| settings.to_owned()).display().to_string().to_lowercase()
}

/// What the yes is for. A copy next to other settings does not fit there.
fn text(settings: &Path, seal: &dyn Seal, number: &str) -> Result<String> {
    Ok(format!("bypass\n{}\n{}\n{number}", seal.user()?, name(settings)))
}

/// To be written to [`file`] once the owner agreed on the screen, and never before. No earlier yes counts anymore.
pub fn sealed(settings: &Path, seal: &dyn Seal) -> Result<Vec<u8>> {
    let number = new_key()?;
    let sealed = seal.seal(&text(settings, seal, &number)?)?;
    seal.set_number(&name(settings), Some(&number))?;
    Ok(sealed)
}

/// From here on, no yes counts for these settings, whatever lies next to them.
pub fn forget(settings: &Path, seal: &dyn Seal) -> Result<()> {
    seal.set_number(&name(settings), None)
}

/// Whether this is the yes that counts now.
pub fn fits(sealed: &[u8], settings: &Path, seal: &dyn Seal) -> bool {
    let expected = seal.number(&name(settings)).and_then(|number| text(settings, seal, &number).ok());
    expected.is_some() && seal.open(sealed) == expected
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Safe,
    Bypass,
    /// The settings ask for Bypass, but the owner never agreed. It counts as Safe.
    Unapproved,
}

impl Choice {
    /// Whatever cannot be read is no yes.
    pub fn read(settings: &Path, seal: &dyn Seal) -> Self {
        let asked = read_settings(settings).is_ok_and(|all| all.get("mode").map(Mode::from_setting) == Some(Mode::Bypass));
        if !asked {
            return Self::Safe;
        }
        if fs::read(file(settings)).is_ok_and(|sealed| fits(&sealed, settings, seal)) { Self::Bypass } else { Self::Unapproved }
    }

    pub fn mode(self) -> Mode {
        if self == Self::Bypass { Mode::Bypass } else { Mode::Safe }
    }
}

/// Takes the yes away when the settings do not ask for Bypass, so it does not count again once somebody types the word.
pub fn tidy(settings: &Path, seal: &dyn Seal) {
    if read_settings(settings).is_ok_and(|all| all.get("mode").map(Mode::from_setting) != Some(Mode::Bypass)) {
        let _ = forget(settings, seal);
        let _ = fs::remove_file(file(settings));
    }
}

#[cfg(any(test, feature = "fake"))]
thread_local! {
    /// Every test runs in a thread of its own.
    static NUMBERS: std::cell::RefCell<std::collections::BTreeMap<String, String>> = Default::default();
}

/// Seals nothing, but notices every change and every other user.
#[cfg(any(test, feature = "fake"))]
pub struct PretendSeal(pub &'static str);

#[cfg(any(test, feature = "fake"))]
impl Seal for PretendSeal {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        let sum = text.bytes().chain(self.0.bytes()).fold(7u8, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte));
        Ok([&[sum], self.0.as_bytes(), b"|", text.as_bytes()].concat())
    }
    fn open(&self, sealed: &[u8]) -> Option<String> {
        let text = std::str::from_utf8(sealed.get(1..)?).ok()?.strip_prefix(self.0)?.strip_prefix('|')?;
        (self.seal(text).ok()? == sealed).then(|| text.to_owned())
    }
    fn user(&self) -> Result<String> {
        Ok(self.0.into())
    }
    fn number(&self, settings: &str) -> Option<String> {
        NUMBERS.with_borrow(|all| all.get(settings).cloned())
    }
    fn set_number(&self, settings: &str, number: Option<&str>) -> Result<()> {
        NUMBERS.with_borrow_mut(|all| match number {
            Some(number) => all.insert(settings.into(), number.into()),
            None => all.remove(settings),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: PretendSeal = PretendSeal("me");

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, mode: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("zerzura-consent-{}-{name}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("config.json"), format!("\u{feff}{{\"mode\":{mode}}}")).unwrap();
            Self(folder)
        }
        fn settings(&self) -> PathBuf {
            self.0.join("config.json")
        }
        fn agree(&self) {
            fs::write(file(&self.settings()), sealed(&self.settings(), &ME).unwrap()).unwrap();
        }
        fn read(&self) -> Choice {
            Choice::read(&self.settings(), &ME)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_word_alone_is_safe() {
        let folder = Folder::new("word", "\"bypass\"");
        assert_eq!((folder.read(), folder.read().mode()), (Choice::Unapproved, Mode::Safe));
        folder.agree();
        assert_eq!((folder.read(), folder.read().mode()), (Choice::Bypass, Mode::Bypass));
    }

    #[test]
    fn a_yes_without_the_word_is_safe() {
        for (name, mode) in [("safe", "\"safe\""), ("null", "null"), ("typo", "\"Bypass\"")] {
            let folder = Folder::new(name, mode);
            folder.agree();
            assert_eq!(folder.read(), Choice::Safe, "{mode}");
        }
    }

    #[test]
    fn going_back_to_safe_takes_the_yes_away() {
        for (name, mode, stays) in [("back", "\"safe\"", false), ("none", "null", false), ("still", "\"bypass\"", true), ("torn", "", true)]
        {
            let folder = Folder::new(name, mode);
            folder.agree();
            tidy(&folder.settings(), &ME);
            assert_eq!(file(&folder.settings()).exists(), stays, "{name}");
        }
    }

    #[test]
    fn a_yes_that_somebody_kept_does_not_count_later() {
        let folder = Folder::new("kept", "\"bypass\"");
        let write = |mode: &str| fs::write(folder.settings(), format!("{{\"mode\":\"{mode}\"}}")).unwrap();
        folder.agree();
        let kept = fs::read(file(&folder.settings())).unwrap();
        write("safe");
        tidy(&folder.settings(), &ME);
        write("bypass");
        fs::write(file(&folder.settings()), &kept).unwrap();
        assert_eq!(folder.read(), Choice::Unapproved, "the owner went back to Safe");
        folder.agree();
        assert_eq!(folder.read(), Choice::Bypass);
        fs::write(file(&folder.settings()), &kept).unwrap();
        assert_eq!(folder.read(), Choice::Unapproved, "it belongs to an earlier yes");
    }

    #[test]
    fn the_yes_lies_next_to_the_settings_wherever_the_rest_is_kept() {
        let (folder, other) = (Folder::new("here", "\"bypass\""), Folder::new("there", "\"safe\""));
        folder.agree();
        let all = serde_json::json!({ "mode": "bypass", "dataDir": other.0 }).to_string();
        fs::write(folder.settings(), all).unwrap();
        assert_eq!(folder.read(), Choice::Bypass);
        fs::rename(file(&folder.settings()), file(&other.settings())).unwrap();
        assert_eq!(folder.read(), Choice::Unapproved);
    }

    #[test]
    fn a_yes_for_other_settings_or_from_another_user_does_not_count() {
        let (mine, other) = (Folder::new("mine", "\"bypass\""), Folder::new("other", "\"bypass\""));
        other.agree();
        fs::copy(file(&other.settings()), file(&mine.settings())).unwrap();
        assert_eq!(mine.read(), Choice::Unapproved);
        mine.agree();
        assert_eq!(Choice::read(&mine.settings(), &PretendSeal("you")), Choice::Unapproved);
        assert_eq!(mine.read(), Choice::Bypass);
    }

    #[test]
    fn a_damaged_yes_does_not_count() {
        let folder = Folder::new("damaged", "\"bypass\"");
        folder.agree();
        let whole = fs::read(file(&folder.settings())).unwrap();
        for length in 0..whole.len() {
            fs::write(file(&folder.settings()), &whole[..length]).unwrap();
            assert_eq!(folder.read(), Choice::Unapproved, "{length} bytes");
        }
        for place in 0..whole.len() {
            let mut changed = whole.clone();
            changed[place] ^= 1;
            fs::write(file(&folder.settings()), changed).unwrap();
            assert_eq!(folder.read(), Choice::Unapproved, "byte {place}");
        }
    }
}
