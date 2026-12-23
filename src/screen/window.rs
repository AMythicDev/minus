//! The scan pass and the bounded window of formatted rows.
//!
//! minus never holds the whole formatted text. Instead:
//! * [`scan_lines`] streams the lines of a [`DataSource`] one at a time and keeps only numbers:
//!   the first display row of every line ([`LinesRowMap`]), the total row count, the longest
//!   line, the rows matching a search and how many rows the open last line occupies.
//! * [`format_row_range`] formats just the lines covering a range of display rows.
//! * [`WindowCache`] holds the rows of the part of the text around the viewport.
//!
//! Both passes wrap lines through [`format_line`], so the row counts of the scan and the rows of
//! the window always agree, as long as they are given the same [`RowLayout`].

#[cfg(not(feature = "search"))]
use std::marker::PhantomData;
use std::{fmt, ops::Range};

#[cfg(feature = "search")]
use regex::Regex;
#[cfg(feature = "search")]
use std::collections::BTreeSet;

#[cfg(feature = "search")]
use super::format_search_rows;
use super::{format_line, is_single_row};
use crate::{
    LineNumbers,
    cursor::ViewCursor,
    minus_core::{self, utils::LinesRowMap},
    source::DataSource,
};

/// Everything besides the text that decides how lines turn into rows
#[derive(Clone, Copy)]
pub struct RowLayout<'a> {
    pub line_numbers: LineNumbers,
    pub cols: usize,
    pub line_wrapping: bool,
    /// Number of lines the layout is computed for. It sets the width of the line number gutter
    /// and bounds the lines that are read, so a source that grows meanwhile can't make the
    /// scan and the window disagree.
    pub line_count: usize,
    #[cfg(feature = "search")]
    pub search_term: Option<&'a Regex>,
    #[cfg(not(feature = "search"))]
    _marker: PhantomData<&'a ()>,
}

// `'a` only appears in the search term, so without the feature it could be elided
#[cfg_attr(not(feature = "search"), allow(clippy::elidable_lifetime_names))]
impl<'a> RowLayout<'a> {
    pub const fn new(
        line_numbers: LineNumbers,
        cols: usize,
        line_wrapping: bool,
        line_count: usize,
        #[cfg(feature = "search")] search_term: Option<&'a Regex>,
    ) -> Self {
        Self {
            line_numbers,
            cols,
            line_wrapping,
            line_count,
            #[cfg(feature = "search")]
            search_term,
            #[cfg(not(feature = "search"))]
            _marker: PhantomData,
        }
    }
}

impl RowLayout<'_> {
    /// Number of display rows `line` (line number `idx`) occupies
    pub(crate) fn row_span(&self, line: &str, idx: usize) -> usize {
        if self.is_single_row(line) {
            return 1;
        }
        format_line(
            line,
            self.digits(),
            idx,
            self.line_numbers,
            self.cols,
            self.line_wrapping,
        )
        .count()
    }

    fn is_single_row(&self, line: &str) -> bool {
        is_single_row(
            line,
            self.line_numbers,
            self.digits(),
            self.cols,
            self.line_wrapping,
        )
    }

    const fn digits(&self) -> usize {
        minus_core::utils::digits(self.line_count)
    }

    /// Count the rows of line `idx`, recording the rows matching the search term in `matches`
    fn count_rows(
        &self,
        line: &str,
        idx: usize,
        first_row: usize,
        #[cfg(feature = "search")] matches: &mut BTreeSet<usize>,
    ) -> usize {
        // Without a search term there is nothing to look for in the rows, and a line that fits
        // is one row. With one, the row's text is needed to see if it matches.
        #[cfg(feature = "search")]
        let can_skip = self.search_term.is_none();
        #[cfg(not(feature = "search"))]
        let can_skip = true;
        if can_skip && self.is_single_row(line) {
            return 1;
        }

        let rows = format_line(
            line,
            self.digits(),
            idx,
            self.line_numbers,
            self.cols,
            self.line_wrapping,
        );

        #[cfg(feature = "search")]
        {
            let mut count = 0;
            for (i, (_, is_match)) in format_search_rows(rows, self.search_term).enumerate() {
                if is_match {
                    matches.insert(first_row + i);
                }
                count = i + 1;
            }
            count
        }
        #[cfg(not(feature = "search"))]
        {
            let _ = first_row;
            rows.count()
        }
    }

    /// Push the rows of line `idx` that fall in `range` to `out`. `first_row` is the display
    /// row the line starts at. Returns the number of rows of the line, or [`None`] if it
    /// reaches past the end of `range`, which is when nothing after it is needed.
    fn push_rows(
        &self,
        line: &str,
        idx: usize,
        first_row: usize,
        range: &Range<usize>,
        out: &mut Vec<String>,
    ) -> Option<usize> {
        let rows = format_line(
            line,
            self.digits(),
            idx,
            self.line_numbers,
            self.cols,
            self.line_wrapping,
        );
        #[cfg(feature = "search")]
        let rows = format_search_rows(rows, self.search_term).map(|(row, _)| row);

        push_in_range(rows, first_row, range, out)
    }
}

fn push_in_range<D: fmt::Display>(
    rows: impl Iterator<Item = D>,
    first_row: usize,
    range: &Range<usize>,
    out: &mut Vec<String>,
) -> Option<usize> {
    let mut count = 0;
    for (i, row) in rows.enumerate() {
        let abs = first_row + i;
        if abs >= range.end {
            return None;
        }
        if abs >= range.start {
            out.push(row.to_string());
        }
        count = i + 1;
    }
    Some(count)
}

/// What the scan pass learns about the text
#[derive(Debug, Default)]
pub struct ScanStats {
    /// Total number of display rows
    pub row_count: usize,
    /// Length in bytes of the longest line
    pub max_line_length: usize,
    /// Display row the last scanned line starts at
    pub last_line_row: usize,
    /// Rows matching the search term
    #[cfg(feature = "search")]
    pub search_idx: BTreeSet<usize>,
}

/// Scan lines `from_line..layout.line_count` of `source`
///
/// `from_row` is the display row `from_line` starts at. `map` and `stats` describe the text up
/// to there and are extended to cover the rest. Everything at or after `from_line` is replaced,
/// so the scan can resume at the open last line of a source that grew. Pass `0` and `0` with
/// fresh state for a full scan.
///
/// Only one line is held at a time.
#[cfg(test)]
pub fn scan_lines(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    from_line: usize,
    from_row: usize,
    map: &mut LinesRowMap,
    stats: &mut ScanStats,
) {
    scan_range(
        source,
        layout,
        from_line,
        layout.line_count,
        from_row,
        map,
        stats,
    );
}

/// Like [`scan_lines`] but stops before line `to_line`, so a scan can be done in slices
///
/// A later call resumes with `from_line = to_line` and `from_row = stats.row_count`.
pub fn scan_range(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    from_line: usize,
    to_line: usize,
    from_row: usize,
    map: &mut LinesRowMap,
    stats: &mut ScanStats,
) {
    let to_line = to_line.min(layout.line_count);
    let mut row = from_row;
    stats.last_line_row = from_row;
    map.truncate(from_line);
    #[cfg(feature = "search")]
    drop(stats.search_idx.split_off(&row));

    let mut lines = source.lines(from_line..to_line);
    for idx in from_line..to_line {
        let line = lines.next().unwrap_or_default();
        map.record(idx, row);
        stats.last_line_row = row;
        stats.max_line_length = stats.max_line_length.max(line.len());
        row += layout.count_rows(
            &line,
            idx,
            row,
            #[cfg(feature = "search")]
            &mut stats.search_idx,
        );
    }
    stats.row_count = row;
}

/// Format the display rows `range` of the text
///
/// Only the lines that cover the range are read from `source`. `map` and `row_count` must come
/// from a [`scan_lines`] with the same layout. The result is shorter than `range` if the range
/// reaches past the text.
pub fn format_row_range(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    map: &LinesRowMap,
    row_count: usize,
    range: Range<usize>,
) -> Vec<String> {
    let range = range.start..range.end.min(row_count);
    let mut out = Vec::with_capacity(range.len());
    let Some((first_line, mut first_row)) = (!range.is_empty())
        .then(|| map.locate_row(source, layout, range.start))
        .flatten()
    else {
        return out;
    };

    let mut lines = source.lines(first_line..layout.line_count);
    for idx in first_line..layout.line_count {
        if first_row >= range.end {
            break;
        }
        let line = lines.next().unwrap_or_default();
        match layout.push_rows(&line, idx, first_row, &range, &mut out) {
            Some(span) => first_row += span,
            None => break,
        }
    }
    out
}

/// Format `count` rows starting at row `cursor.row` of line `cursor.line`
///
/// Reads only the lines on the way, so it needs no scan. The result is shorter than `count`
/// if the text ends first.
pub fn rows_from(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    cursor: ViewCursor,
    count: usize,
) -> Vec<String> {
    let range = cursor.row..cursor.row.saturating_add(count);
    let mut out = Vec::with_capacity(count);
    // Rows are counted from the first row of `cursor.line`
    let mut first_row = 0;
    let mut lines = source.lines(cursor.line..layout.line_count);
    for idx in cursor.line..layout.line_count {
        let line = lines.next().unwrap_or_default();
        match layout.push_rows(&line, idx, first_row, &range, &mut out) {
            Some(span) => first_row += span,
            None => break,
        }
    }
    out
}

/// A contiguous run of formatted rows kept around the viewport
#[derive(Clone, Debug, Default)]
pub struct WindowCache {
    /// Display row of the first cached row
    start: usize,
    rows: Vec<String>,
}

impl WindowCache {
    /// Whether every row of `range` is cached
    pub(crate) fn covers(&self, range: &Range<usize>) -> bool {
        range.is_empty() || (range.start >= self.start && range.end <= self.end())
    }

    /// Display row right after the last cached row
    pub(crate) const fn end(&self) -> usize {
        self.start + self.rows.len()
    }

    /// The cached row at display row `row`
    pub(crate) fn row(&self, row: usize) -> Option<&str> {
        self.rows
            .get(row.checked_sub(self.start)?)
            .map(String::as_str)
    }

    pub(crate) fn set(&mut self, start: usize, rows: Vec<String>) {
        self.start = start;
        self.rows = rows;
    }

    pub(crate) fn invalidate(&mut self) {
        self.start = 0;
        self.rows.clear();
    }

    /// Number of cached rows
    #[cfg(test)]
    pub(crate) const fn len(&self) -> usize {
        self.rows.len()
    }
}
