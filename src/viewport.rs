//! Geometry of what is visible on the terminal: the sticky header and the scrollable content
//! below it, and how the terminal can be scrolled to show a move of the view.
//!
//! [`Viewport`] is a cheap snapshot of the numbers involved, so the rules live (and are
//! testable) in one place instead of being recomputed by each drawing and event code path. It
//! knows nothing about the text: where the view is, is a [`ViewCursor`](crate::ViewCursor) kept
//! by [`PagerState`](crate::PagerState).

/// A snapshot of the viewport. Build one with [`PagerState::viewport`](crate::PagerState::viewport)
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    /// Terminal rows, including the prompt row
    pub rows: usize,
    /// Display rows frozen at the top (sticky header), already capped to the terminal height
    pub frozen: usize,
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
    /// Scroll the terminal by `by` rows in `dir` and draw only the `by` rows that came in
    Scroll { dir: ScrollDir, by: usize },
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

    /// How to show a view that moved by `moved` rows (negative is up)
    pub const fn scroll_action(&self, moved: isize) -> ScrollAction {
        let by = moved.unsigned_abs();
        if by == 0 {
            ScrollAction::Unchanged
        // The terminal scroll region would include the header, and a jump of a screen or more
        // leaves nothing to reuse
        } else if self.frozen > 0 || by >= self.writable_rows() {
            ScrollAction::Redraw
        } else if moved > 0 {
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by,
            }
        } else {
            ScrollAction::Scroll {
                dir: ScrollDir::Up,
                by,
            }
        }
    }

    /// Scrolling caused by dragging a selection to terminal row `y`.
    ///
    /// Returns how many rows to scroll the view (negative is up) and `y` clamped into the
    /// content region. The caller clamps the move to the text.
    pub const fn drag_scroll(&self, y: usize) -> (isize, usize) {
        let content = self.content_rows();
        if content == 0 {
            return (0, y);
        }
        if y == self.frozen {
            (-1, y)
        } else if y >= self.frozen + content {
            (1, self.frozen + content - 1)
        } else {
            (0, y)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn vp(rows: usize, frozen: usize) -> Viewport {
        Viewport { rows, frozen }
    }

    #[test]
    fn row_budget() {
        assert_eq!(vp(10, 0).writable_rows(), 9);
        assert_eq!(vp(10, 0).content_rows(), 9);
        assert_eq!(vp(10, 2).content_rows(), 7);
        assert_eq!(vp(10, 20).content_rows(), 0, "header can't eat the prompt");
        assert_eq!(vp(0, 0).content_rows(), 0);
    }

    #[test]
    fn drag_scroll_at_edges() {
        let v = vp(10, 2);
        assert_eq!(v.drag_scroll(2), (-1, 2), "top edge scrolls up");
        assert_eq!(v.drag_scroll(9), (1, 8), "bottom edge scrolls down");
        assert_eq!(v.drag_scroll(5), (0, 5), "inside does nothing");
        assert_eq!(vp(10, 0).drag_scroll(0), (-1, 0));
        assert_eq!(vp(1, 0).drag_scroll(3), (0, 3), "no content rows");
    }

    #[test]
    fn scroll_action_uses_the_terminal_scroll_for_small_moves() {
        let v = vp(10, 0);
        assert_eq!(v.scroll_action(0), ScrollAction::Unchanged);
        assert_eq!(
            v.scroll_action(2),
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by: 2
            }
        );
        assert_eq!(
            v.scroll_action(-8),
            ScrollAction::Scroll {
                dir: ScrollDir::Up,
                by: 8
            }
        );
    }

    #[test]
    fn scroll_action_redraws_for_a_screenful_or_a_header() {
        assert_eq!(vp(10, 0).scroll_action(9), ScrollAction::Redraw);
        assert_eq!(vp(10, 0).scroll_action(-100), ScrollAction::Redraw);
        assert_eq!(vp(10, 2).scroll_action(1), ScrollAction::Redraw);
        assert_eq!(vp(10, 2).scroll_action(0), ScrollAction::Unchanged);
    }
}
