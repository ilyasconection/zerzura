//! Reads the writing in a picture with what Windows brings along. Nothing leaves the computer.

use zerzura_core::platform::{Image, Rect, Word};

/// Up to this height or width, a picture is a small one.
const SMALL: i32 = 100;
/// Larger pictures are read in parts, so one never takes too much memory at once.
#[cfg(windows)]
const LONGEST_EDGE: i32 = 4096;
/// Very small pictures are read badly or not at all.
const SHORTEST_EDGE: i32 = 300;
/// How much neighbouring parts share, so a word at the edge of one is whole in the other.
const SHARED: i32 = 400;
/// The same word is not read at exactly the same place twice.
const SLACK: i32 = 3;

/// A stretch of the picture that is read at once, and the words in it that count: those with their middle in `own`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Part {
    seen: Rect,
    own: Rect,
}

/// How many times larger a picture is made first. Writing on a screen is smaller than what Windows reads best. More
/// than twice only helps where there is little to see, and takes twice as long.
pub fn times(picture: &Image) -> i32 {
    if picture.width.min(picture.height) as i32 <= SMALL { 3 } else { 2 }
}

/// Start and end of what is seen, and of what is owned.
fn stretches(length: i32, most: i32) -> Vec<[i32; 4]> {
    if length <= most {
        return vec![[0, length, 0, length]];
    }
    let shared = SHARED.min(most / 4);
    let count = (length - shared + most - shared - 1) / (most - shared);
    let start = |number: i32| (i64::from(number) * i64::from(length - most) / i64::from(count - 1)) as i32;
    let border = |number: i32| (start(number) + start(number - 1) + most) / 2;
    let one = |number| {
        let own = (if number == 0 { 0 } else { border(number) }, if number == count - 1 { length } else { border(number + 1) });
        [start(number), start(number) + most, own.0, own.1]
    };
    (0..count).map(one).collect()
}

fn parts(width: i32, height: i32, most: i32) -> Vec<Part> {
    let (across, down) = (stretches(width, most), stretches(height, most));
    let part = |x: &[i32; 4], y: &[i32; 4]| Part {
        seen: Rect { left: x[0], top: y[0], right: x[1], bottom: y[1] },
        own: Rect { left: x[2], top: y[2], right: x[3], bottom: y[3] },
    };
    down.iter().flat_map(|y| across.iter().map(move |x| part(x, y))).collect()
}

impl Part {
    fn owns(&self, word: &Word) -> bool {
        let (at, own) = (word.bounds.center(), &self.own);
        (own.left - SLACK..own.right + SLACK).contains(&at.x) && (own.top - SLACK..own.bottom + SLACK).contains(&at.y)
    }
}

/// This part of the picture so many times larger, with soft steps in between. What is missing to the smallest size
/// repeats the edge.
fn enlarged(picture: &Image, part: Rect, times: i32) -> Image {
    // The two pixels of the part that a new one lies between, and how close it is to the second, in steps of `whole`.
    let whole = 2 * times;
    let between = |new: i32, length: i32| {
        let at = (2 * new + 1 - times).clamp(0, (length - 1) * whole);
        (at / whole, (at / whole + 1).min(length - 1), at % whole)
    };
    let (width, height) = ((part.width() * times).max(SHORTEST_EDGE), (part.height() * times).max(SHORTEST_EDGE));
    let row = |y: i32| {
        let start = (part.top + y) as usize * picture.width as usize * 4 + part.left as usize * 4;
        &picture.bgrx[start..start + part.width() as usize * 4]
    };
    let mix = |a: u8, b: u8, step: i32| ((i32::from(a) * (whole - step) + i32::from(b) * step + whole / 2) / whole) as u8;
    let columns: Vec<_> = (0..width).map(|x| between(x, part.width())).collect();
    let mut bgrx = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let (above, below, step) = between(y, part.height());
        let line: Vec<u8> = row(above).iter().zip(row(below)).map(|(a, b)| mix(*a, *b, step)).collect();
        for (left, right, step) in &columns {
            let (left, right) = (*left as usize * 4, *right as usize * 4);
            bgrx.extend((0..3).map(|color| mix(line[left + color], line[right + color], *step)));
            // The screen leaves this open, and nothing there would mean that nothing can be seen.
            bgrx.push(255);
        }
    }
    Image { width: width as u32, height: height as u32, bgrx }
}

/// What Windows found in a part: a word, and left, top, width and height of its place.
type Found = (String, [f32; 4]);

/// The word with its place in the whole picture. Windows straightens tilted writing first, by turning the picture
/// around its middle, and the places are those after that.
fn placed((text, [x, y, width, height]): Found, angle: f64, size: (u32, u32), part: Rect, times: i32) -> Word {
    let (middle_x, middle_y) = (f64::from(size.0) / 2.0, f64::from(size.1) / 2.0);
    let (across, down) = (f64::from(x + width / 2.0) - middle_x, f64::from(y + height / 2.0) - middle_y);
    let (sin, cos) = angle.to_radians().sin_cos();
    let at = (middle_x + across * cos - down * sin, middle_y + across * sin + down * cos);
    let edge = |middle: f64, length: f32, side: f64| ((middle + f64::from(length) / 2.0 * side) / f64::from(times)).round() as i32;
    let bounds = Rect {
        left: part.left + edge(at.0, width, -1.0),
        top: part.top + edge(at.1, height, -1.0),
        right: part.left + edge(at.0, width, 1.0),
        bottom: part.top + edge(at.1, height, 1.0),
    };
    Word { text, bounds }
}

fn is_same(a: &Word, b: &Word) -> bool {
    let size = |r: Rect| i64::from(r.width()) * i64::from(r.height());
    2 * size(a.bounds.intersect(&b.bounds)) > size(a.bounds).min(size(b.bounds))
}

/// Lines from top to bottom, and those next to each other from left to right. Each comes with the number of its
/// part, and one that goes on in another part becomes whole again.
fn in_order(mut lines: Vec<(usize, Vec<Word>)>) -> Vec<Vec<Word>> {
    let middle = |line: &[Word]| {
        let (top, bottom) = (line.iter().map(|word| word.bounds.top).min(), line.iter().map(|word| word.bounds.bottom).max());
        let (top, bottom) = (top.unwrap_or_default(), bottom.unwrap_or_default());
        ((top + bottom) / 2, bottom - top)
    };
    lines.retain(|(_, words)| !words.is_empty());
    lines.sort_by_key(|(_, words)| middle(words).0);
    let mut rows: Vec<Vec<(usize, Vec<Word>)>> = Vec::new();
    for line in lines {
        let (at, height) = middle(&line.1);
        let beside = |row: &Vec<(usize, Vec<Word>)>| {
            let (first, its_height) = middle(&row[0].1);
            2 * (at - first) < height.min(its_height)
        };
        match rows.last_mut().filter(|row| beside(row)) {
            Some(row) => row.push(line),
            None => rows.push(vec![line]),
        }
    }
    let mut ordered = Vec::new();
    for mut row in rows {
        if row.iter().all(|(part, _)| *part == row[0].0) {
            row.sort_by_key(|(_, words)| words[0].bounds.left);
            ordered.extend(row.into_iter().map(|(_, words)| words));
            continue;
        }
        let mut whole: Vec<Word> = Vec::new();
        for word in row.into_iter().flat_map(|(_, words)| words) {
            if !whole.iter().any(|other| is_same(other, &word)) {
                whole.push(word);
            }
        }
        whole.sort_by_key(|word| word.bounds.left);
        ordered.push(whole);
    }
    ordered
}

#[cfg(windows)]
pub use system::read;

#[cfg(windows)]
mod system {
    use std::sync::mpsc;
    use std::time::Duration;

    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::{OcrEngine, OcrResult};
    use windows::Storage::Streams::DataWriter;
    use windows::core::h;
    use zerzura_core::platform::{Image, Reader, Word};
    use zerzura_core::{Error, ErrorKind, Result};

    use super::{Found, LONGEST_EDGE, enlarged, in_order, parts, placed, times};
    use crate::{Desktop, refused};

    /// For one part of a picture.
    const LONGEST_WAIT: Duration = Duration::from_secs(20);

    impl Reader for Desktop {
        fn read_picture(&self, picture: &Image) -> Result<Vec<Vec<Word>>> {
            read(picture, times(picture))
        }
    }

    fn failed(error: windows::core::Error) -> Error {
        refused("The writing in the picture was not read.", error)
    }

    /// Made larger so many times first.
    pub fn read(picture: &Image, times: i32) -> Result<Vec<Vec<Word>>> {
        let (width, height) = (picture.width as i32, picture.height as i32);
        if width < 1 || height < 1 {
            return Ok(Vec::new());
        }
        let engine = engine()?;
        let most = OcrEngine::MaxImageDimension().map_err(failed)?.min(LONGEST_EDGE as u32) as i32 / times;
        let mut lines = Vec::new();
        for (number, part) in parts(width, height, most).into_iter().enumerate() {
            let larger = enlarged(picture, part.seen, times);
            let (angle, found) = look(&engine, &larger)?;
            let size = (larger.width, larger.height);
            lines.extend(found.into_iter().map(|line| {
                let words = line.into_iter().map(|word| placed(word, angle, size, part.seen, times));
                (number, words.filter(|word| part.owns(word)).collect())
            }));
        }
        Ok(in_order(lines))
    }

    /// Reads the languages the user reads, else English, else whatever there is: Latin letters come out right in most.
    fn engine() -> Result<OcrEngine> {
        let english = || Language::CreateLanguage(h!("en-US")).and_then(|english| OcrEngine::TryCreateFromLanguage(&english));
        let any = || OcrEngine::AvailableRecognizerLanguages()?.GetAt(0).and_then(|first| OcrEngine::TryCreateFromLanguage(&first));
        OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| english()).or_else(|_| any()).map_err(|_| {
            let message = "Windows has no language installed that it can read pictures in, so nothing was read. The user can add one, such as \
English (United States), in Settings > Time & language > Language & region > Add a language. Until then, use desktop_screenshot.";
            Error::new(ErrorKind::Unsupported, message)
        })
    }

    fn look(engine: &OcrEngine, picture: &Image) -> Result<(f64, Vec<Vec<Found>>)> {
        let start = || -> windows::core::Result<_> {
            let writer = DataWriter::new()?;
            writer.WriteBytes(&picture.bgrx)?;
            let (width, height) = (picture.width as i32, picture.height as i32);
            let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&writer.DetachBuffer()?, BitmapPixelFormat::Bgra8, width, height)?;
            engine.RecognizeAsync(&bitmap)
        };
        let work = start().map_err(failed)?;
        let (done, result) = mpsc::channel();
        work.when(move |read| {
            let _ = done.send(read);
        })
        .map_err(failed)?;
        let result = result.recv_timeout(LONGEST_WAIT).map_err(|_| {
            let _ = work.Cancel();
            Error::new(ErrorKind::Timeout, "Windows took too long to read this picture, so nothing was read. Read a smaller area.")
        })?;
        result.and_then(|read| words(&read)).map_err(failed)
    }

    fn words(result: &OcrResult) -> windows::core::Result<(f64, Vec<Vec<Found>>)> {
        // There is no angle when nothing had to be turned.
        let angle = result.TextAngle().and_then(|angle| angle.Value()).unwrap_or_default();
        let mut lines = Vec::new();
        for line in result.Lines()? {
            let mut words = Vec::new();
            for word in line.Words()? {
                let place = word.BoundingRect()?;
                words.push((word.Text()?.to_string_lossy(), [place.X, place.Y, place.Width, place.Height]));
            }
            lines.push(words);
        }
        Ok((angle, lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
        Rect { left, top, right: left + width, bottom: top + height }
    }

    fn word(text: &str, left: i32, top: i32) -> Word {
        Word { text: text.into(), bounds: rect(left, top, 10 * text.len() as i32, 20) }
    }

    fn texts(lines: &[Vec<Word>]) -> Vec<String> {
        lines.iter().map(|line| line.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ")).collect()
    }

    #[test]
    fn a_word_anywhere_is_whole_in_the_part_that_counts_it() {
        assert_eq!(parts(1920, 1080, 2048), [Part { seen: rect(0, 0, 1920, 1080), own: rect(0, 0, 1920, 1080) }]);
        for (width, height, most) in [(2560, 1440, 2048), (2049, 10, 2048), (7680, 4320, 2048), (5000, 300, 1300), (1301, 1301, 1300)] {
            let parts = parts(width, height, most);
            let shared = SHARED.min(most / 4);
            for part in &parts {
                let seen = part.seen;
                assert!(seen.left >= 0 && seen.top >= 0 && seen.right <= width && seen.bottom <= height, "{part:?}");
                assert!(seen.width() <= most && seen.height() <= most, "{part:?}");
            }
            for x in (0..width).step_by(7) {
                let owners: Vec<_> = parts.iter().filter(|part| part.own.contains(rect(x, height / 2, 1, 1).center())).collect();
                assert_eq!(owners.len(), 1, "{x} of {width}");
                let widest = rect(x - shared / 2 + 1, height / 2, shared - 2, 1).intersect(&rect(0, 0, width, height));
                assert_eq!(owners[0].seen.intersect(&widest), widest, "{x} of {width}");
            }
            let own: i64 = parts.iter().map(|part| i64::from(part.own.width()) * i64::from(part.own.height())).sum();
            assert_eq!(own, i64::from(width) * i64::from(height), "every place counts once");
        }
    }

    #[test]
    fn a_word_on_the_border_is_not_lost_when_its_place_is_a_little_off() {
        let all = parts(2560, 1440, 2048);
        let border = all[0].own.right;
        let owners = |x: i32| all.iter().filter(|part| part.owns(&word("a", x - 5, 700))).count();
        assert_eq!([border - 10, border - 2, border, border + 2, border + 10].map(owners), [1, 2, 2, 2, 1]);
        assert_eq!((owners(1), owners(2559)), (1, 1));
    }

    #[test]
    fn a_larger_picture_keeps_every_place_and_its_colors() {
        // Every pixel has a color of its own.
        let (width, height) = (70_u8, 50_u8);
        let bgrx = (0..height).flat_map(|y| (0..width).flat_map(move |x| [x, y, 200, 0])).collect();
        let picture = Image { width: width.into(), height: height.into(), bgrx };
        let part = rect(5, 3, 60, 40);
        let pixel = |image: &Image, x: usize, y: usize| {
            let start = (y * image.width as usize + x) * 4;
            [image.bgrx[start], image.bgrx[start + 1], image.bgrx[start + 2], image.bgrx[start + 3]]
        };
        let same = enlarged(&picture, part, 1);
        assert_eq!((same.width, same.height, same.bgrx.len()), (300, 300, 300 * 300 * 4));
        assert_eq!(pixel(&same, 0, 0), [5, 3, 200, 255]);
        assert_eq!(pixel(&same, 59, 39), [64, 42, 200, 255]);
        assert_eq!(pixel(&same, 299, 299), [64, 42, 200, 255], "the edge goes on");
        let double = enlarged(&picture, part, 2);
        assert_eq!((double.width, double.height), (300, 300));
        assert_eq!(pixel(&double, 0, 0), [5, 3, 200, 255]);
        assert_eq!(pixel(&double, 119, 79), [64, 42, 200, 255]);
        // Between two pixels, three quarters of the closer one.
        let steps = Image { width: 2, height: 1, bgrx: vec![0, 0, 0, 0, 100, 100, 100, 0] };
        let double = enlarged(&steps, rect(0, 0, 2, 1), 2);
        assert_eq!([0, 1, 2, 3].map(|x| pixel(&double, x, 0)[0]), [0, 25, 75, 100]);
    }

    #[test]
    fn only_a_small_picture_is_made_three_times_as_large() {
        let picture = |width, height| Image { width, height, bgrx: Vec::new() };
        assert_eq!([(60, 24), (900, 100), (100, 900), (101, 101), (1920, 1080)].map(|(w, h)| times(&picture(w, h))), [3, 3, 3, 2, 2]);
    }

    #[test]
    fn places_are_those_in_the_whole_picture() {
        let found = || ("Save".to_owned(), [100.0, 40.0, 80.0, 24.0]);
        assert_eq!(placed(found(), 0.0, (1000, 600), rect(300, 200, 1000, 600), 1).bounds, rect(400, 240, 80, 24));
        assert_eq!(placed(found(), 0.0, (1000, 600), rect(300, 200, 500, 300), 2).bounds, rect(350, 220, 40, 12));
        // A quarter turn clockwise brings what is above the middle to its right.
        let above = ("Top".to_owned(), [490.0, 90.0, 20.0, 20.0]);
        assert_eq!(placed(above, 90.0, (1000, 600), rect(0, 0, 1000, 600), 1).bounds.center(), rect(700, 300, 0, 0).center());
        // The middle of a word moves, its size stays.
        let turned = placed(found(), 5.0, (1000, 600), rect(0, 0, 1000, 600), 1).bounds;
        assert_eq!((turned.width(), turned.height()), (80, 24));
        assert_eq!((turned.center().x, turned.center().y), (163, 22));
    }

    #[test]
    fn a_line_that_goes_on_in_another_part_is_one_line() {
        let lines = vec![
            (1, vec![word("copy", 860, 101), word("now", 910, 102)]),
            (0, vec![word("Save", 800, 100), word("a", 845, 100), word("copy", 859, 100)]),
            (0, vec![word("Title", 10, 20)]),
            (1, vec![word("Below", 860, 140)]),
        ];
        assert_eq!(texts(&in_order(lines)), ["Title", "Save a copy now", "Below"]);
        // Two halves that lie apart are two words, not one read twice.
        let lines = vec![(0, vec![word("Yes", 0, 0)]), (1, vec![word("Yes", 200, 0)])];
        assert_eq!(texts(&in_order(lines)), ["Yes Yes"]);
    }

    #[test]
    fn lines_side_by_side_go_from_left_to_right() {
        let lines =
            vec![(0, vec![word("Right", 500, 98)]), (0, vec![word("Next", 10, 130)]), (0, vec![word("Left", 10, 100)]), (0, Vec::new())];
        assert_eq!(texts(&in_order(lines)), ["Left", "Right", "Next"]);
    }
}
