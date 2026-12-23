//! Waits until the screen stops changing, instead of a fixed pause.

use std::time::{Duration, Instant};

use crate::platform::{Image, Rect, Screen};
use crate::{Cancel, Result};

#[derive(Debug, Clone, Copy)]
pub struct Calm {
    /// How long nothing may change.
    pub quiet: Duration,
    /// Give up after this long, for example on a page with a moving picture.
    pub limit: Duration,
}

impl Default for Calm {
    fn default() -> Self {
        Self { quiet: Duration::from_millis(60), limit: Duration::from_millis(1500) }
    }
}

const BETWEEN_LOOKS: Duration = Duration::from_millis(12);
/// No text cursor is larger, not even a block cursor on a screen with large text.
const SPOT_WIDTH: i32 = 40;
const SPOT_HEIGHT: i32 = 100;

/// Whether the area became calm before the limit. A blinking text cursor counts as calm: a tiny
/// change starts the wait again only the first time it is seen at a place.
pub fn settle(screen: &dyn Screen, area: Rect, calm: Calm, cancel: &Cancel) -> Result<bool> {
    cancel.check()?;
    if area.is_empty() {
        return Ok(true);
    }
    let started = Instant::now();
    let mut shown = screen.capture(area)?;
    let mut since = Instant::now();
    let mut spots: Vec<Rect> = Vec::new();
    loop {
        let quiet = since.elapsed();
        if quiet >= calm.quiet {
            return Ok(true);
        }
        if started.elapsed() >= calm.limit {
            return Ok(false);
        }
        cancel.sleep(BETWEEN_LOOKS.min(calm.quiet - quiet))?;
        let now = screen.capture(area)?;
        let Some(changed) = difference(&shown, &now) else { continue };
        shown = now;
        if changed.width() > SPOT_WIDTH || changed.height() > SPOT_HEIGHT {
            spots.clear();
        } else if spots.iter().any(|spot| !spot.intersect(&changed).is_empty()) {
            continue;
        } else {
            spots.push(changed);
        }
        since = Instant::now();
    }
}

/// The smallest box around everything that differs, within the image.
fn difference(before: &Image, now: &Image) -> Option<Rect> {
    if before.width != now.width || before.height != now.height || before.bgrx.len() != now.bgrx.len() {
        return Some(Rect { left: 0, top: 0, right: i32::MAX, bottom: i32::MAX });
    }
    if now.width == 0 || before.bgrx == now.bgrx {
        return None;
    }
    let row = now.width as usize * 4;
    let mut found: Option<Rect> = None;
    for (y, (a, b)) in before.bgrx.chunks_exact(row).zip(now.bgrx.chunks_exact(row)).enumerate() {
        if a == b {
            continue;
        }
        let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
        let differs = |x: &usize| a[*x] != b[*x];
        let columns = 0..now.width as usize;
        let (Some(left), Some(last)) = (columns.clone().find(differs), columns.rev().find(differs)) else { continue };
        let y = y as i32;
        let line = Rect { left: left as i32, top: y, right: last as i32 + 1, bottom: y + 1 };
        found = Some(match found {
            None => line,
            Some(all) => Rect { left: all.left.min(line.left), top: all.top, right: all.right.max(line.right), bottom: line.bottom },
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Paint, rect};
    use crate::{Error, ErrorKind};

    const AREA: Rect = Rect { left: 0, top: 0, right: 200, bottom: 120 };

    fn calm(quiet: u64, limit: u64) -> Calm {
        Calm { quiet: Duration::from_millis(quiet), limit: Duration::from_millis(limit) }
    }

    fn painted(paint: Paint) -> Fake {
        Fake::with(|d| d.paint = Some(paint))
    }

    fn fill(image: &mut Image, area: Rect, colour: u8) {
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let at = ((y * image.width as i32 + x) * 4) as usize;
                image.bgrx[at..at + 4].fill(colour);
            }
        }
    }

    /// The answer, and how many looks it took.
    fn wait(fake: &Fake, calm: Calm) -> (bool, usize) {
        let answer = settle(fake, AREA, calm, &Cancel::new()).unwrap();
        (answer, fake.change(|d| d.captures))
    }

    #[test]
    fn a_still_screen_is_calm_after_the_quiet_time() {
        let started = Instant::now();
        assert!(wait(&Fake::default(), calm(50, 5000)).0);
        assert!(started.elapsed() >= Duration::from_millis(50) && started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn it_waits_for_the_changes_to_end() {
        let fake = Fake::with(|d| d.frames = (0..12).collect());
        let (answer, looks) = wait(&fake, calm(40, 5000));
        assert!(answer && looks > 12, "{looks} looks");
    }

    #[test]
    fn a_screen_that_never_rests_ends_at_the_limit() {
        let fake = painted(Box::new(|image, _, n| image.bgrx.fill(n as u8)));
        let started = Instant::now();
        assert!(!wait(&fake, calm(60, 200)).0);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_blinking_text_cursor_is_calm() {
        let fake = painted(Box::new(|image, _, n| {
            if n % 2 == 1 {
                fill(image, rect(50, 40, 2, 30), 200);
            }
        }));
        assert!(wait(&fake, calm(60, 3000)).0);
    }

    #[test]
    fn a_text_cursor_that_fades_is_calm() {
        let fake = painted(Box::new(|image, _, n| fill(image, rect(50, 40, 2, 30), n as u8 * 7)));
        assert!(wait(&fake, calm(60, 3000)).0);
    }

    #[test]
    fn tiny_changes_at_new_places_are_not_calm() {
        let fake = painted(Box::new(|image, _, n| fill(image, rect(0, 40, 6 * (n as i32 % 30), 10), 200)));
        assert!(!wait(&fake, calm(40, 500)).0);
    }

    #[test]
    fn a_large_change_that_comes_back_is_not_calm() {
        let fake = painted(Box::new(|image, _, n| {
            if n % 2 == 1 {
                fill(image, rect(20, 20, 100, 20), 200);
            }
        }));
        assert!(!wait(&fake, calm(60, 250)).0);
    }

    #[test]
    fn it_ends_at_once_when_cancelled() {
        let cancel = Cancel::new();
        let inside = cancel.clone();
        let fake = painted(Box::new(move |image, _, n| {
            image.bgrx.fill(n as u8);
            if n == 3 {
                inside.cancel();
            }
        }));
        assert_eq!(settle(&fake, AREA, calm(60, 20_000), &cancel), Err(Error::stopped()));
        assert_eq!(settle(&fake, AREA, calm(60, 20_000), &cancel).unwrap_err().kind, ErrorKind::Stopped);
        assert_eq!(fake.change(|d| d.captures), 4);
    }

    #[test]
    fn an_area_without_size_needs_no_waiting() {
        let fake = Fake::default();
        assert_eq!(settle(&fake, Rect::default(), calm(60, 100), &Cancel::new()), Ok(true));
        assert_eq!(fake.change(|d| d.captures), 0);
    }

    #[test]
    fn the_box_around_a_change_is_exact() {
        let image = |spots: &[Rect]| {
            let mut image = Image { width: 200, height: 120, bgrx: vec![0; 200 * 120 * 4] };
            spots.iter().for_each(|spot| fill(&mut image, *spot, 9));
            image
        };
        let blank = image(&[]);
        assert_eq!(difference(&blank, &image(&[])), None);
        assert_eq!(difference(&blank, &image(&[rect(0, 0, 1, 1)])), Some(rect(0, 0, 1, 1)));
        assert_eq!(difference(&blank, &image(&[rect(199, 119, 1, 1)])), Some(rect(199, 119, 1, 1)));
        assert_eq!(difference(&blank, &image(&[rect(10, 5, 3, 7), rect(60, 50, 2, 2)])), Some(rect(10, 5, 52, 47)));
    }
}
