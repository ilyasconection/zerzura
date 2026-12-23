//! How everything Zerzura shows looks and moves. Every system draws with its own tools but takes the
//! numbers from here, so the sign and the questions are the same everywhere.
//! Sizes are for a screen at 100% and grow with its scale.

use std::time::Duration;

/// The stop button.
pub const SIGN_SIZE: f32 = 26.0;
/// Between the stop button and the edges of the work area.
pub const SIGN_MARGIN: f32 = 10.0;

/// The card with a question sits right above the stop button, with the same right edge.
pub const CARD_WIDTH: f32 = 256.0;
pub const CARD_GAP: f32 = 8.0;
pub const CARD_RADIUS: f32 = 10.0;
pub const CARD_PADDING: f32 = 10.0;
pub const ROW_HEIGHT: f32 = 28.0;
pub const ROW_GAP: f32 = 4.0;
pub const ROW_RADIUS: f32 = 6.0;
pub const QUESTION_TEXT: f32 = 13.0;
pub const ROW_TEXT: f32 = 12.0;

/// Coming in: fades in while it rises this far. Going away is only a quicker fade.
pub const RISE: f32 = 8.0;
pub const APPEAR: Duration = Duration::from_millis(180);
pub const VANISH: Duration = Duration::from_millis(120);
pub const HOVER: Duration = Duration::from_millis(80);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub card: Color,
    pub border: Color,
    pub text: Color,
    pub quiet: Color,
    pub row: Color,
    pub row_hover: Color,
    /// Around the row that has the keyboard.
    pub focus: Color,
}

pub const LIGHT: Palette = Palette {
    card: Color(255, 255, 255),
    border: Color(221, 225, 230),
    text: Color(27, 31, 38),
    quiet: Color(98, 106, 117),
    row: Color(244, 246, 248),
    row_hover: Color(232, 236, 240),
    focus: Color(22, 92, 97),
};

pub const DARK: Palette = Palette {
    card: Color(32, 35, 41),
    border: Color(58, 63, 72),
    text: Color(241, 243, 246),
    quiet: Color(161, 168, 179),
    row: Color(43, 47, 55),
    row_hover: Color(54, 59, 69),
    focus: Color(95, 184, 190),
};

/// How far a movement is, from 0 to 1, when this much of its time has passed: quick at first, then gentle.
pub fn eased(passed: Duration, whole: Duration) -> f32 {
    if passed >= whole {
        return 1.0;
    }
    let left = 1.0 - passed.as_secs_f32() / whole.as_secs_f32();
    1.0 - left * left * left
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        let light = |Color(r, g, b): Color| {
            let part = |value: u8| {
                let value = f32::from(value) / 255.0;
                if value <= 0.03928 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
        };
        let (a, b) = (light(a) + 0.05, light(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_easy_to_read_in_both_themes() {
        for palette in [LIGHT, DARK] {
            for behind in [palette.card, palette.row, palette.row_hover] {
                assert!(contrast(palette.text, behind) >= 7.0);
                assert!(contrast(palette.quiet, behind) >= 4.5, "{palette:?}");
            }
        }
    }

    #[test]
    fn a_movement_starts_and_ends_exactly_and_never_goes_back() {
        let at = |ms| eased(Duration::from_millis(ms), APPEAR);
        assert_eq!((at(0), at(180), at(900)), (0.0, 1.0, 1.0));
        assert!((0..180).all(|ms| at(ms) < at(ms + 1)));
        assert_eq!(eased(Duration::ZERO, Duration::ZERO), 1.0);
    }
}
