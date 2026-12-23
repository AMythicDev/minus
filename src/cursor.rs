//! A view position that is a line and a row inside it instead of an absolute display row.
//!
//! The absolute row of a line is the sum of the row spans of every line before it, so it is
//! only known once those lines are scanned. A [`ViewCursor`] needs no scan: moving it reads
//! only the lines it passes over, and `G` or `10000G` cost the same on any file size.

use crate::{screen::RowLayout, source::DataSource};

/// The first visible row is row `row` of line `line`, both counted from 0
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewCursor {
    pub line: usize,
    pub row: usize,
}

impl ViewCursor {
    pub const TOP: Self = Self { line: 0, row: 0 };

    /// The cursor `n` rows further down, and the number of rows it actually moved
    ///
    /// Stops at the last row of the last line.
    pub(crate) fn forward(
        self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        n: usize,
    ) -> (Self, usize) {
        let count = layout.line_count;
        let mut left = n;
        let mut at = self;
        let lines = source.lines(self.line..count);
        for text in lines {
            let span = layout.row_span(&text, at.line);
            let room = span.saturating_sub(at.row);
            if left < room {
                at.row += left;
                return (at, n);
            }
            if at.line + 1 >= count {
                at.row = span.saturating_sub(1);
                return (at, n - left + room.saturating_sub(1));
            }
            left -= room;
            at = Self {
                line: at.line + 1,
                row: 0,
            };
        }
        (at, n - left)
    }

    /// The cursor `n` rows further up, and the number of rows it actually moved
    pub(crate) fn backward(
        self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        n: usize,
    ) -> (Self, usize) {
        if n <= self.row {
            return (
                Self {
                    row: self.row - n,
                    ..self
                },
                n,
            );
        }
        let mut left = n - self.row;
        let mut line = self.line;
        while line > 0 && left > 0 {
            line -= 1;
            let text = source.line(line).unwrap_or_default();
            let span = layout.row_span(&text, line);
            if span >= left {
                return (
                    Self {
                        line,
                        row: span - left,
                    },
                    n,
                );
            }
            left -= span;
        }
        (Self::TOP, n - left)
    }

    /// The last cursor that still fills `content_rows` rows, or the top if the text is shorter
    pub(crate) fn end(
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        content_rows: usize,
    ) -> Self {
        let Some(last) = layout.line_count.checked_sub(1) else {
            return Self::TOP;
        };
        let span = layout.row_span(&source.line(last).unwrap_or_default(), last);
        Self {
            line: last,
            row: span.saturating_sub(1),
        }
        .backward(source, layout, content_rows.saturating_sub(1))
        .0
    }

    /// Number of rows from `self` down to `to`, which must not be before it
    pub(crate) fn rows_between(
        self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        to: Self,
    ) -> usize {
        if self.line == to.line {
            return to.row.saturating_sub(self.row);
        }
        let mut rows = 0;
        for (idx, text) in (self.line..to.line).zip(source.lines(self.line..to.line)) {
            rows += layout.row_span(&text, idx);
        }
        (rows + to.row).saturating_sub(self.row)
    }

    /// Line `line`, or the last line if there are fewer
    pub(crate) fn at_line(layout: &RowLayout<'_>, line: usize) -> Self {
        Self {
            line: line.min(layout.line_count.saturating_sub(1)),
            row: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ViewCursor;
    use crate::{
        LineNumbers,
        minus_core::utils::LinesRowMap,
        screen::{RowLayout, ScanStats, format_row_range, rows_from, scan_lines},
        source::{DataSource, InMemorySource},
    };

    const TEXT: &str = "short\n\
        a line that is quite a bit longer than twenty columns\n\
        \n\
        ▲▼ multibyte characters also wrap when they have to\n\
        中文字符也会换行中文字符也会换行中文字符也会换行\n\
        e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}\n\
        x\n\
        one very long line one very long line one very long line one very long line one very long line one very long line\n\
        last";

    fn layout(source: &dyn DataSource, cols: usize, wrapping: bool) -> RowLayout<'static> {
        RowLayout::new(
            LineNumbers::Disabled,
            cols,
            wrapping,
            source.line_count(),
            #[cfg(feature = "search")]
            None,
        )
    }

    /// Every row of the text, and the cursor of each of them
    fn dense(source: &dyn DataSource, layout: &RowLayout<'_>) -> (Vec<String>, Vec<ViewCursor>) {
        let mut map = LinesRowMap::new();
        let mut stats = ScanStats::default();
        scan_lines(source, layout, 0, 0, &mut map, &mut stats);
        let rows = format_row_range(source, layout, &map, stats.row_count, 0..stats.row_count);
        let cursors = (0..layout.line_count)
            .flat_map(|line| {
                let span = layout.row_span(&source.line(line).unwrap(), line);
                (0..span).map(move |row| ViewCursor { line, row })
            })
            .collect();
        (rows, cursors)
    }

    #[test]
    fn walks_agree_with_a_dense_row_list() {
        for (cols, wrapping) in [(20, true), (7, true), (200, true), (20, false)] {
            let source = InMemorySource::from(TEXT);
            let layout = layout(&source, cols, wrapping);
            let (rows, cursors) = dense(&source, &layout);
            assert_eq!(rows.len(), cursors.len());

            for (at, &cursor) in cursors.iter().enumerate() {
                for n in [0, 1, 2, 5, 13, 40, 1000] {
                    let (down, moved) = cursor.forward(&source, &layout, n);
                    let want = (at + n).min(cursors.len() - 1);
                    assert_eq!(down, cursors[want], "forward {n} from row {at}");
                    assert_eq!(moved, want - at);

                    let (up, moved) = cursor.backward(&source, &layout, n);
                    let want = at.saturating_sub(n);
                    assert_eq!(up, cursors[want], "backward {n} from row {at}");
                    assert_eq!(moved, at - want);
                }
            }
        }
    }

    #[test]
    fn rows_from_any_cursor_match_the_dense_rows() {
        for (cols, wrapping) in [(20, true), (7, true), (20, false)] {
            let source = InMemorySource::from(TEXT);
            let layout = layout(&source, cols, wrapping);
            let (rows, cursors) = dense(&source, &layout);
            for (at, &cursor) in cursors.iter().enumerate() {
                for count in [0, 1, 4, 1000] {
                    let want = &rows[at..(at + count).min(rows.len())];
                    assert_eq!(rows_from(&source, &layout, cursor, count), want);
                }
            }
        }
    }

    #[test]
    fn rows_between_counts_the_rows_walked() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, true);
        let (_, cursors) = dense(&source, &layout);
        for (a, &from) in cursors.iter().enumerate() {
            for (b, &to) in cursors.iter().enumerate().skip(a) {
                assert_eq!(from.rows_between(&source, &layout, to), b - a);
            }
        }
    }

    #[test]
    fn end_fills_the_screen() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, true);
        let (_, cursors) = dense(&source, &layout);
        for content in [1, 3, 9, 1000] {
            let want = cursors[cursors.len().saturating_sub(content)];
            assert_eq!(ViewCursor::end(&source, &layout, content), want);
        }
    }

    #[test]
    fn empty_source_stays_at_the_top() {
        let source = InMemorySource::new();
        let layout = layout(&source, 20, true);
        assert_eq!(ViewCursor::end(&source, &layout, 5), ViewCursor::TOP);
        assert_eq!(
            ViewCursor::TOP.forward(&source, &layout, 3),
            (ViewCursor::TOP, 0)
        );
        assert_eq!(
            ViewCursor::TOP.backward(&source, &layout, 3),
            (ViewCursor::TOP, 0)
        );
        assert_eq!(ViewCursor::at_line(&layout, 9), ViewCursor::TOP);
    }

    #[test]
    fn at_line_clamps_to_the_last_line() {
        let source = InMemorySource::from("a\nb\nc\n");
        let layout = layout(&source, 20, true);
        assert_eq!(
            ViewCursor::at_line(&layout, 1),
            ViewCursor { line: 1, row: 0 }
        );
        assert_eq!(
            ViewCursor::at_line(&layout, 99),
            ViewCursor { line: 2, row: 0 }
        );
    }
}
