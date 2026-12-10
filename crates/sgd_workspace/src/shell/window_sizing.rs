//! Port of `Shell/WindowSizing.cs`.
//!
//! Fits the window to the working area of the screen it opens on (QA Linux D11: at scale 2.0 on a 1920x1080 screen
//! the 1040x608 minimum needed 2080x1216 pixels, so the sync button, Settings and Commit were off-screen). The design
//! minimum applies where the screen has room for it; on a smaller working area the minimum and the size shrink to it
//! and the window moves inside it. All values in device-independent pixels.

/// A window's placement in device-independent pixels. C#: `WindowFit`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowFit {
    pub min_width: f64,
    pub min_height: f64,
    pub width: f64,
    pub height: f64,
    pub x: f64,
    pub y: f64,
}

/// C#: `WindowSizing`.
pub struct WindowSizing;

impl WindowSizing {
    pub const MINIMUM_WIDTH: f64 = 1040.0;
    pub const MINIMUM_HEIGHT: f64 = 608.0;

    #[allow(clippy::too_many_arguments)]
    pub fn fit(
        width: f64,
        height: f64,
        x: f64,
        y: f64,
        work_x: f64,
        work_y: f64,
        work_width: f64,
        work_height: f64,
    ) -> WindowFit {
        if work_width <= 0.0 || work_height <= 0.0 {
            return WindowFit {
                min_width: Self::MINIMUM_WIDTH,
                min_height: Self::MINIMUM_HEIGHT,
                width: width.max(Self::MINIMUM_WIDTH),
                height: height.max(Self::MINIMUM_HEIGHT),
                x,
                y,
            };
        }
        let min_width = Self::MINIMUM_WIDTH.min(work_width);
        let min_height = Self::MINIMUM_HEIGHT.min(work_height);
        let fitted_width = width.clamp(min_width, work_width);
        let fitted_height = height.clamp(min_height, work_height);
        let fitted_x = x.clamp(work_x, work_x + work_width - fitted_width);
        let fitted_y = y.clamp(work_y, work_y + work_height - fitted_height);
        WindowFit { min_width, min_height, width: fitted_width, height: fitted_height, x: fitted_x, y: fitted_y }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: WindowSizingTests (the window fits the working area of its screen, QA Linux D11).
    #[test]
    fn a_screen_with_room_keeps_the_design_minimum_and_the_size() {
        let fit = WindowSizing::fit(1270.0, 810.0, 100.0, 80.0, 0.0, 0.0, 1920.0, 1040.0);
        assert_eq!(
            fit,
            WindowFit { min_width: 1040.0, min_height: 608.0, width: 1270.0, height: 810.0, x: 100.0, y: 80.0 }
        );
    }

    #[test]
    fn scale_two_on_a_1920_by_1080_screen_shrinks_the_minimum_and_the_size_to_the_working_area() {
        // 1920x1080 pixels at 2.0 with a 40 px panel: a 960x520 DIP working area.
        let fit = WindowSizing::fit(1270.0, 810.0, 1.0, 20.0, 0.0, 0.0, 960.0, 520.0);
        assert_eq!(fit.min_width, 960.0);
        assert_eq!(fit.min_height, 520.0);
        assert_eq!(fit.width, 960.0);
        assert_eq!(fit.height, 520.0);
        assert_eq!((fit.x, fit.y), (0.0, 0.0));
    }

    #[test]
    fn a_window_partly_off_its_screen_moves_inside_it_and_a_small_one_keeps_its_place() {
        let moved = WindowSizing::fit(1100.0, 700.0, 1800.0, 900.0, 1920.0, 0.0, 1600.0, 860.0);
        assert_eq!((moved.x, moved.y), (1920.0, 860.0 - 700.0));
        let right = WindowSizing::fit(1100.0, 700.0, 3000.0, 50.0, 1920.0, 0.0, 1600.0, 860.0);
        assert_eq!(right.x, 1920.0 + 1600.0 - 1100.0);
        let kept = WindowSizing::fit(1100.0, 700.0, 2000.0, 50.0, 1920.0, 0.0, 1600.0, 860.0);
        assert_eq!((kept.x, kept.y), (2000.0, 50.0));
        // A size below the design minimum grows to it where the screen has room.
        let grown = WindowSizing::fit(900.0, 500.0, 0.0, 0.0, 0.0, 0.0, 1920.0, 1040.0);
        assert_eq!((grown.width, grown.height), (1040.0, 608.0));
    }
}
