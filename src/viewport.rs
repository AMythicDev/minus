//! Geometry of what is visible on the terminal: the sticky header, the scrollable content
//! below it, and how the upper mark may move.
//!
//! [`Viewport`] is a cheap snapshot of the numbers involved, so all the scrolling rules live (and
//! are testable) in one place instead of being recomputed by each drawing and event code path.

use std::cmp::Ordering;

/// A snapshot of the viewport. Build one with [`PagerState::viewport`](crate::PagerState::viewport)
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    /// Terminal rows, including the prompt row
    pub rows: usize,
    /// Display rows frozen at the top (sticky header), already capped to the terminal height
    pub frozen: usize,
    /// Total display rows of text
    pub row_count: usize,
    /// Display row shown right below the header
    pub upper_mark: usize,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ScrollDir {
    /// Content moves up, new rows appear at the bottom
    Down,
    /// Content moves down, new rows appear at the top
    Up,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScrollAction {
    /// Nothing to draw
    Unchanged,
    /// Redraw the whole screen
    Redraw,
    /// Scroll the terminal by `by` rows in `dir` and draw rows `draw.0..draw.1`
    Scroll {
        dir: ScrollDir,
        by: usize,
        draw: (usize, usize),
    },
}

/// How to get from the current upper mark to a requested one
#[derive(Debug, PartialEq, Eq)]
pub struct ScrollPlan {
    /// The upper mark after clamping the request
    pub mark: usize,
    pub action: ScrollAction,
}

impl Viewport {
    /// Rows excluding the prompt
    pub const fn writable_rows(&self) -> usize {
        self.rows.saturating_sub(1)
    }

    /// Rows available to scrollable content
    pub const fn content_rows(&self) -> usize {
        self.writable_rows().saturating_sub(self.frozen)
    }

    /// Largest valid upper mark
    pub const fn max_upper_mark(&self) -> usize {
        self.frozen.saturating_add(
            self.row_count
                .saturating_sub(self.frozen)
                .saturating_sub(self.content_rows()),
        )
    }

    /// Bring `mark` into the scrollable region
    pub fn clamp(&self, mark: usize) -> usize {
        mark.clamp(self.frozen, self.max_upper_mark())
    }

    /// Whether `mark` has reached the end of the scrollable content
    pub const fn is_at_eof(&self, mark: usize) -> bool {
        let max = self.max_upper_mark();
        max > self.frozen && mark >= max
    }

    /// Map a terminal row (0 is the top) to a display row of the text
    pub fn absolute_row(&self, y: usize) -> Option<usize> {
        if self.row_count == 0 || y >= self.writable_rows() {
            return None;
        }
        let row = if y < self.frozen {
            y
        } else {
            self.upper_mark.saturating_add(y - self.frozen)
        };
        Some(row.min(self.row_count - 1))
    }

    /// Scrolling caused by dragging a selection to terminal row `y`.
    ///
    /// Returns the new upper mark and the row `y` clamped into the content region.
    pub fn drag_scroll(&self, y: usize) -> (usize, usize) {
        let content = self.content_rows();
        if content == 0 {
            return (self.upper_mark, y);
        }
        if y == self.frozen {
            (self.upper_mark.saturating_sub(1).max(self.frozen), y)
        } else if y >= self.frozen + content {
            (
                self.upper_mark.saturating_add(1).min(self.max_upper_mark()),
                self.frozen + content - 1,
            )
        } else {
            (self.upper_mark, y)
        }
    }

    /// Work out how to move to upper mark `new_mark`, clamping it first
    pub fn plan_scroll(&self, new_mark: usize) -> ScrollPlan {
        let mark = self.clamp(new_mark);
        let action = match mark.cmp(&self.upper_mark) {
            Ordering::Equal => ScrollAction::Unchanged,
            // The terminal scroll region would include the header, so redraw everything
            _ if self.frozen > 0 => ScrollAction::Redraw,
            ord => {
                let w = self.writable_rows();
                let visible = w.min(self.row_count);
                let delta = mark.abs_diff(self.upper_mark);
                // A jump bigger than a screen only needs one screenful drawn from the new mark
                let by = delta.min(w);
                if ord == Ordering::Greater {
                    let draw = if delta < w {
                        (self.upper_mark + visible, mark + visible)
                    } else {
                        (mark, mark + by)
                    };
                    ScrollAction::Scroll {
                        dir: ScrollDir::Down,
                        by,
                        draw,
                    }
                } else {
                    ScrollAction::Scroll {
                        dir: ScrollDir::Up,
                        by,
                        draw: (mark, mark + by),
                    }
                }
            }
        };
        ScrollPlan { mark, action }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn vp(rows: usize, frozen: usize, row_count: usize, upper_mark: usize) -> Viewport {
        Viewport {
            rows,
            frozen,
            row_count,
            upper_mark,
        }
    }

    #[test]
    fn bounds_without_header() {
        let v = vp(10, 0, 50, 0);
        assert_eq!(v.content_rows(), 9);
        assert_eq!(v.max_upper_mark(), 41);
        assert_eq!(v.clamp(100), 41);
        assert!(v.is_at_eof(41));
        assert!(!v.is_at_eof(40));
    }

    #[test]
    fn bounds_with_header() {
        let v = vp(10, 2, 50, 2);
        assert_eq!(v.content_rows(), 7);
        assert_eq!(v.max_upper_mark(), 43);
        assert_eq!(v.clamp(0), 2);
        assert_eq!(v.clamp(100), 43);
    }

    #[test]
    fn short_buffer_never_scrolls_or_hits_eof() {
        let v = vp(10, 0, 4, 0);
        assert_eq!(v.max_upper_mark(), 0);
        assert_eq!(v.clamp(3), 0);
        assert!(!v.is_at_eof(0));
    }

    #[test]
    fn absolute_row_skips_header_and_prompt() {
        let v = vp(10, 2, 50, 20);
        assert_eq!(v.absolute_row(0), Some(0));
        assert_eq!(v.absolute_row(1), Some(1));
        assert_eq!(v.absolute_row(2), Some(20));
        assert_eq!(v.absolute_row(8), Some(26));
        assert_eq!(v.absolute_row(9), None, "prompt row");
        assert_eq!(vp(10, 0, 0, 0).absolute_row(0), None);
        assert_eq!(
            vp(10, 0, 3, 0).absolute_row(5),
            Some(2),
            "clamped to last row"
        );
    }

    #[test]
    fn drag_scroll_at_edges() {
        let v = vp(10, 2, 50, 20);
        assert_eq!(v.drag_scroll(2), (19, 2), "top edge scrolls up");
        assert_eq!(v.drag_scroll(9), (21, 8), "bottom edge scrolls down");
        assert_eq!(v.drag_scroll(5), (20, 5), "inside does nothing");
        assert_eq!(
            vp(10, 2, 50, 2).drag_scroll(2).0,
            2,
            "cannot scroll into header"
        );
        assert_eq!(
            vp(10, 0, 50, 41).drag_scroll(9).0,
            41,
            "cannot pass the end"
        );
    }

    #[test]
    fn plan_unchanged() {
        let p = vp(10, 0, 50, 5).plan_scroll(5);
        assert_eq!(
            p,
            ScrollPlan {
                mark: 5,
                action: ScrollAction::Unchanged
            }
        );
        // clamping to the same mark counts as unchanged
        assert_eq!(
            vp(10, 0, 50, 41).plan_scroll(100).action,
            ScrollAction::Unchanged
        );
    }

    #[test]
    fn plan_small_scroll_down_draws_only_new_rows() {
        let p = vp(10, 0, 50, 5).plan_scroll(7);
        assert_eq!(
            p.action,
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by: 2,
                draw: (14, 16)
            }
        );
    }

    #[test]
    fn plan_large_scroll_down_draws_a_screenful() {
        let p = vp(10, 0, 100, 5).plan_scroll(60);
        assert_eq!(
            p.action,
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by: 9,
                draw: (60, 69)
            }
        );
    }

    #[test]
    fn plan_scroll_down_is_clamped_to_end() {
        let p = vp(10, 0, 50, 30).plan_scroll(1000);
        assert_eq!(p.mark, 41);
        assert_eq!(
            p.action,
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by: 9,
                draw: (41, 50)
            }
        );
    }

    #[test]
    fn plan_scroll_up() {
        let p = vp(10, 0, 50, 20).plan_scroll(18);
        assert_eq!(
            p.action,
            ScrollAction::Scroll {
                dir: ScrollDir::Up,
                by: 2,
                draw: (18, 20)
            }
        );
        let p = vp(10, 0, 100, 80).plan_scroll(0);
        assert_eq!(
            p.action,
            ScrollAction::Scroll {
                dir: ScrollDir::Up,
                by: 9,
                draw: (0, 9)
            }
        );
    }

    #[test]
    fn plan_with_header_redraws() {
        let p = vp(10, 2, 50, 5).plan_scroll(8);
        assert_eq!(
            p,
            ScrollPlan {
                mark: 8,
                action: ScrollAction::Redraw
            }
        );
        assert_eq!(vp(10, 2, 50, 5).plan_scroll(0).mark, 2);
    }
}
