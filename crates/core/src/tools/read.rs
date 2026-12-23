//! Reads writing that is only drawn, such as in a game, a picture or another computer's screen.

use serde::Deserialize;
use serde_json::json;

use super::look::{self, Area};
use super::{Access, Call, Group, Output, Task, Tool, invalid};
use crate::mode::as_drawn;
use crate::platform::{Image, Point, Rect, WindowId, Word};
use crate::strings::plain;
use crate::{Error, ErrorKind, Result};

/// What is left out is counted.
const MOST_LINES: usize = 200;

pub fn group() -> Group {
    let number = json!({ "type": "integer" });
    Group {
        advice: "When a window has no elements for what it shows, desktop_read finds the writing in its picture and where to click it.",
        tools: vec![
            Tool::new::<Read>(
                "desktop_read",
                "Read the writing in the picture of a window (default: the one in front) or area. One line each: x,y of its middle, then the text.",
                json!({
                    "window_id": number,
                    "app": { "type": "string" },
                    "area": { "type": "object", "description": "{x, y, width, height}" },
                    "text": { "type": "string", "description": "Only where this is written" },
                }),
                &[],
            )
            .only_looks(),
        ],
    }
}

/// Words that belong together, such as the label of a button.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    text: String,
    bounds: Rect,
}

fn around(a: Rect, b: Rect) -> Rect {
    Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

/// Chinese and Japanese are written without spaces, and every sign is read as a word.
fn has_no_spaces(letter: char) -> bool {
    matches!(letter, '\u{3001}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff9f}')
}

/// Nothing when the words hold no letter that can be seen.
fn piece(words: &[Word]) -> Option<Piece> {
    let mut text = String::new();
    for word in words {
        let word = plain(&word.text).replace('\n', " ");
        let together = text.chars().last().is_some_and(has_no_spaces) && word.chars().next().is_some_and(has_no_spaces);
        if !text.is_empty() && !together {
            text.push(' ');
        }
        text += word.trim();
    }
    let bounds = words.iter().map(|word| word.bounds).reduce(around)?;
    (!text.trim().is_empty()).then(|| Piece { text: text.trim().to_owned(), bounds })
}

/// The parts of a line with a wide gap in between, such as the entries of a menu bar.
fn parts(line: &[Word]) -> impl Iterator<Item = &[Word]> {
    let tallest = line.iter().map(|word| word.bounds.height()).max().unwrap_or(0);
    line.chunk_by(move |a, b| (b.bounds.left - a.bounds.right) * 5 <= tallest * 6)
}

/// Every place in these words where the text is written, however it is spaced, with all the words around it.
fn places(words: &[Word], wanted: &str, spell: fn(&str) -> String) -> Vec<Piece> {
    let letters = |text: &str| spell(&text.split_whitespace().collect::<String>());
    let (mut all, mut owners) = (String::new(), Vec::new());
    for (number, word) in words.iter().enumerate() {
        all += &letters(&plain(&word.text));
        owners.resize(all.len(), number);
    }
    let wanted = letters(wanted);
    let Some(whole) = piece(words) else { return Vec::new() };
    let mut found: Vec<Piece> = Vec::new();
    for (start, part) in all.match_indices(&wanted) {
        let there = &words[owners[start]..=owners[start + part.len() - 1]];
        let Some(bounds) = there.iter().map(|word| word.bounds).reduce(around) else { continue };
        if found.iter().all(|other| other.bounds != bounds) {
            found.push(Piece { text: whole.text.clone(), bounds });
        }
    }
    found
}

/// Letters that look the same only count when the text is found nowhere as it is.
fn search(lines: &[Vec<Word>], wanted: &str) -> Vec<Piece> {
    let in_parts = |spell| lines.iter().flat_map(|line| parts(line)).flat_map(|part| places(part, wanted, spell)).collect::<Vec<_>>();
    let in_lines = |spell| lines.iter().flat_map(|line| places(line, wanted, spell)).collect::<Vec<_>>();
    let spelled: [fn(&str) -> String; 2] = [str::to_lowercase, as_drawn];
    let mut tries = spelled.into_iter().flat_map(|spell| [in_parts(spell), in_lines(spell)]);
    tries.find(|found| !found.is_empty()).unwrap_or_default()
}

fn all_pieces(lines: &[Vec<Word>]) -> Vec<Piece> {
    lines.iter().flat_map(|line| parts(line)).filter_map(piece).collect()
}

/// An amount with the letters that Windows sees in place of digits turned back: 1.250.OOO is 1.250.000. Only when its
/// groups of three leave no doubt, since 1.5B and 3.5l mean something else.
fn amount(word: &str) -> Option<String> {
    let digit = |letter: char| match letter {
        'O' | 'o' | 'D' | 'Q' => '0',
        'I' | 'l' | '|' => '1',
        'S' => '5',
        'B' => '8',
        other => other,
    };
    let groups: Vec<&str> = word.split(['.', ',']).collect();
    let (first, rest) = groups.split_first()?;
    let threes = rest.iter().take_while(|group| group.chars().count() == 3).count();
    let has_cents = threes + 1 == rest.len() && rest[threes].chars().count() == 2;
    let meant = |group: &&str| group.contains(|c: char| c.is_ascii_digit()) || group.chars().all(|c| digit(c) == '0');
    let is_amount = threes > 0
        && (threes == rest.len() || has_cents)
        && first.len() <= 3
        && first.starts_with(|c: char| c.is_ascii_digit())
        && rest.iter().all(meant);
    let read: String = word.chars().map(digit).collect();
    let is_number = read.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','));
    (is_amount && is_number && read != word).then_some(read)
}

/// The writing in a picture of this part of the screen, with its places on the screen.
fn lines_in(call: &Call, picture: &Image, area: Rect) -> Result<Vec<Vec<Word>>> {
    let mut lines = call.platform().read_picture(picture)?;
    for word in lines.iter_mut().flatten() {
        if let Some(amount) = amount(&word.text) {
            word.text = amount;
        }
        let b = word.bounds;
        word.bounds = Rect { left: b.left + area.left, top: b.top + area.top, right: b.right + area.left, bottom: b.bottom + area.top };
    }
    Ok(lines)
}

/// The writing on what is there, such as the label of a button that is only drawn. That is what is written closest
/// to this place, unless it is too far away to belong to it.
pub(super) fn writing_at(call: &Call, window: WindowId, at: Point) -> Result<Option<String>> {
    let (screen, Some(details)) = (call.screen_with(Some(at))?, call.details(window)?) else { return Ok(None) };
    let (x, y) = (4 * screen.scale as i32, screen.scale as i32);
    let near = Rect { left: at.x - x, top: at.y - y, right: at.x + x, bottom: at.y + y };
    let area = near.intersect(&screen.bounds).intersect(&details.bounds);
    if area.is_empty() {
        return Ok(None);
    }
    let picture = call.platform().capture(area)?;
    let away = |piece: &Piece| {
        let b = piece.bounds;
        let (dx, dy) = ((b.left - at.x).max(at.x - b.right).max(0), (b.top - at.y).max(at.y - b.bottom).max(0));
        (dx <= 6 * b.height() && dy <= 2 * b.height()).then_some(dx + 3 * dy)
    };
    let pieces = all_pieces(&lines_in(call, &picture, area)?);
    Ok(pieces.into_iter().filter_map(|piece| Some((away(&piece)?, piece.text))).min_by_key(|(away, _)| *away).map(|(_, text)| text))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    window_id: Option<u64>,
    app: Option<String>,
    area: Option<Area>,
    text: Option<String>,
}

impl Read {
    /// The window's own picture, so it does not matter what lies over it.
    fn window(&self, call: &Call) -> Result<(String, Vec<Vec<Word>>)> {
        let window = call.window(self.window_id, self.app.as_deref())?;
        let (picture, place) = look::picture_of(call, window).map_err(|e| match e.kind {
            ErrorKind::Unsupported => Error::new(e.kind, format!("{} desktop_read takes an area too.", e.message)),
            _ => e,
        })?;
        let lines = lines_in(call, &picture, place)?;
        let Some(now) = call.details(window)?.filter(|now| now.bounds == place) else {
            let message = "The window moved, changed size or closed while it was read, so the places would be wrong. Read again.";
            return Err(Error::new(ErrorKind::Stale, message));
        };
        let hint = if now.elevated { String::new() } else { format!("\nClick with x, y and window_id {}.", window.0) };
        Ok((look::heading(call, window)? + &hint, lines))
    }
}

impl Task for Read {
    /// A window gives its own picture. The screen has to be shown first, with this session's window in front.
    fn access(&self) -> Access {
        if self.area.is_some() { Access::Act } else { Access::Look }
    }
    fn check(&self) -> Result<()> {
        if [self.window_id.is_some(), self.app.is_some(), self.area.is_some()].iter().filter(|given| **given).count() > 1 {
            return Err(invalid("Pass only one of window_id, app and area."));
        }
        if self.text.as_ref().is_some_and(|text| plain(text).trim().is_empty()) {
            return Err(invalid("text is empty. Leave it out to read everything."));
        }
        self.area.as_ref().map_or(Ok(()), Area::check)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (mut answer, lines) = if let Some(area) = &self.area {
            let area = area.on_screen(&call.platform().displays()?)?;
            let picture = call.platform().capture(area)?;
            let heading = format!("area {},{} {}x{}\nClick with x and y.", area.left, area.top, area.width(), area.height());
            (heading, lines_in(call, &picture, area)?)
        } else {
            self.window(call)?
        };
        let everything = all_pieces(&lines);
        let found = match &self.text {
            Some(text) => search(&lines, text),
            None => everything.clone(),
        };
        if found.is_empty() {
            answer += &match self.text {
                Some(text) if !everything.is_empty() => {
                    format!("\n{text:?} was not found in {} pieces of writing. Leave text out to see them.", everything.len())
                }
                _ => "\nNo writing was found.".to_owned(),
            };
        }
        let is_number = |piece: &Piece| piece.text.chars().filter(char::is_ascii_digit).count() >= 4;
        if found.iter().take(MOST_LINES).any(is_number) {
            answer += "\nDigits and signs in numbers can be wrong: check those that matter with desktop_screenshot.";
        }
        let displays = call.platform().displays()?;
        for Piece { text, bounds } in found.iter().take(MOST_LINES) {
            let at = bounds.center();
            let can_be_seen = displays.iter().any(|display| display.bounds.contains(at));
            answer += &if can_be_seen { format!("\n{},{} {text}", at.x, at.y) } else { format!("\n(off the screen) {text}") };
        }
        if found.len() > MOST_LINES {
            answer += &format!("\n{} more. Pass text, or read an area.", found.len() - MOST_LINES);
        }
        Ok(Output::text(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::rect;

    fn line(words: &[(&str, i32, i32)]) -> Vec<Word> {
        words.iter().map(|(text, left, width)| Word { text: (*text).into(), bounds: rect(*left, 100, *width, 10) }).collect()
    }

    fn texts(found: &[Piece]) -> Vec<(&str, i32)> {
        found.iter().map(|piece| (piece.text.as_str(), piece.bounds.center().x)).collect()
    }

    #[test]
    fn a_wide_gap_parts_a_line() {
        let menu = [line(&[("Save", 0, 40), ("as", 44, 20), ("Print", 77, 50), ("|", 139, 2)])];
        assert_eq!(texts(&all_pieces(&menu)), [("Save as", 32), ("Print |", 109)]);
        let menu = [line(&[("Save", 0, 40), ("as", 53, 20)])];
        assert_eq!(texts(&all_pieces(&menu)), [("Save", 20), ("as", 63)]);
        assert_eq!(all_pieces(&[Vec::new(), line(&[("\u{200b}", 0, 10)])]), []);
    }

    #[test]
    fn signs_that_are_words_of_their_own_are_joined_without_spaces() {
        let lines = [line(&[("保", 0, 10), ("存", 10, 10), ("PDF", 22, 30), ("文", 54, 10)])];
        assert_eq!(texts(&all_pieces(&lines)), [("保存 PDF 文", 32)]);
        assert_eq!(texts(&search(&lines, "保存")), [("保存 PDF 文", 10)]);
    }

    #[test]
    fn a_text_is_found_however_it_is_spaced_and_the_place_is_only_that_of_its_words() {
        let lines = [line(&[("Save", 0, 40), ("a", 44, 10), ("copy", 58, 40), ("Exit", 200, 40)]), line(&[("SAVE", 300, 40)])];
        assert_eq!(texts(&search(&lines, "copy")), [("Save a copy", 78)]);
        assert_eq!(texts(&search(&lines, "Sa ve")), [("Save a copy", 20), ("SAVE", 320)]);
        assert_eq!(texts(&search(&lines, "a c")), [("Save a copy", 71)]);
        assert_eq!(texts(&search(&lines, "copy exit")), [("Save a copy Exit", 149)]);
        assert_eq!(texts(&search(&[line(&[("banana", 0, 60)])], "an")), [("banana", 30)]);
        assert_eq!(search(&lines, "Open"), []);
    }

    #[test]
    fn letters_in_an_amount_are_the_digits_they_look_like() {
        let amounts = [
            ("1.250.OOO", "1.250.000"),
            ("1.2SO.DDO", "1.250.000"),
            ("12,B50,ooo", "12,850,000"),
            ("1.25O.OOO,OO", "1.250.000,00"),
            ("7.OOO", "7.000"),
            ("9.l25", "9.125"),
        ];
        for (seen, meant) in amounts {
            assert_eq!(amount(seen).as_deref(), Some(meant), "{seen}");
        }
        let others = "1.250.000 1250.OOO 1.5B 3.5l 2.OO 4.BSD OOO OOO.OOO . 1. 1..OOO v1.250.OOO 1.250.OOOx 1.250.OOO.O 1.2OO.txt \
1,OO,OOO é.OOO 1.éOO 1.250.OOOO 1.250.OO.OOO 1.25x.OOO";
        for other in others.split(' ').chain([""]) {
            assert_eq!(amount(other), None, "{other}");
        }
    }

    #[test]
    fn letters_that_look_the_same_count_when_nothing_else_is_there() {
        let lines = [line(&[("lnstall", 0, 70)]), line(&[("hello", 200, 50)])];
        assert_eq!(texts(&search(&lines, "Install")), [("lnstall", 35)]);
        assert_eq!(texts(&search(&lines, "LO")), [("hello", 225)]);
        let lines = [line(&[("hello", 0, 50)]), line(&[("10", 200, 20)])];
        assert_eq!(texts(&search(&lines, "10")), [("10", 210)]);
    }
}
