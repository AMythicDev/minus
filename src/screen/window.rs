//! Drawing rows from a view position, and the background pass over the whole text.
//!
//! minus never holds the formatted text and never needs to know how many display rows it has:
//! * [`rows_from`] formats just the rows that start at a [`ViewCursor`], reading only the lines
//!   it needs from the [`DataSource`].
//! * [`scan_range`] streams lines one at a time and keeps what only a pass over the whole text
//!   can tell: the longest line and the rows that match a search.
//!
//! Both wrap lines through [`format_line`], so a row found by the scan is the row that is drawn,
//! as long as they are given the same [`RowLayout`].

#[cfg(not(feature = "search"))]
use std::marker::PhantomData;
use std::ops::Range;

#[cfg(feature = "search")]
use regex::Regex;
#[cfg(feature = "search")]
use std::collections::BTreeSet;

#[cfg(feature = "search")]
use super::format_search_rows;
use super::{format_line, is_single_row};
use crate::{LineNumbers, cursor::ViewCursor, minus_core, source::DataSource};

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

    /// Record the rows of line `idx` that match the search term in `matches`
    #[cfg(feature = "search")]
    pub(crate) fn find_matches(&self, line: &str, idx: usize, matches: &mut BTreeSet<ViewCursor>) {
        let Some(term) = self.search_term else {
            return;
        };
        // A row only matches if the line it came from does, unless the pattern looks at where
        // a row starts or ends, which is not where the line does. Not wrapping the lines that
        // can't match is most of the work of a search through a wrapped text.
        if !line_assertions(term.as_str()) && !term.is_match(line) {
            return;
        }
        let rows = format_line(
            line,
            self.digits(),
            idx,
            self.line_numbers,
            self.cols,
            self.line_wrapping,
        );
        for (row, (_, is_match)) in format_search_rows(rows, Some(term)).enumerate() {
            if is_match {
                matches.insert(ViewCursor { line: idx, row });
            }
        }
    }

    /// Push the rows of line `idx` that fall in `range` to `out`, each with its position.
    /// Rows are numbered from the first row of the line the view starts at, and `first_row` is
    /// the number of the row the line starts at. Returns the number of rows of the line, or
    /// [`None`] if it reaches past the end of `range`, which is when nothing after it is needed.
    fn push_rows(
        &self,
        line: &str,
        idx: usize,
        first_row: usize,
        range: &Range<usize>,
        out: &mut Vec<(ViewCursor, String)>,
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

        let mut count = 0;
        for (i, row) in rows.enumerate() {
            let abs = first_row + i;
            if abs >= range.end {
                return None;
            }
            if abs >= range.start {
                out.push((ViewCursor { line: idx, row: i }, row.to_string()));
            }
            count = i + 1;
        }
        Some(count)
    }
}

/// Format `count` rows starting at row `cursor.row` of line `cursor.line`, each with its
/// position
///
/// Reads only the lines on the way, so it needs no scan. The result is shorter than `count`
/// if the text ends first.
pub fn rows_from(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    cursor: ViewCursor,
    count: usize,
) -> Vec<(ViewCursor, String)> {
    let range = cursor.row..cursor.row.saturating_add(count);
    let mut out = Vec::with_capacity(count.min(1024));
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

/// Whether `pattern` may contain an assertion about the position in the text
/// (`^`, `$`, `\b`, `\B`, `\A`, `\z`)
///
/// shortcut: a plain substring check, so an escaped `\$` also counts. That only turns the
/// optimisation off for that pattern.
#[cfg(feature = "search")]
fn line_assertions(pattern: &str) -> bool {
    pattern.contains(['^', '$'])
        || ["\\b", "\\B", "\\A", "\\z"]
            .iter()
            .any(|a| pattern.contains(a))
}

/// What the scan pass learns about the text
#[derive(Debug, Default)]
pub struct ScanStats {
    /// Length in bytes of the longest line
    pub max_line_length: usize,
    /// Rows matching the search term
    #[cfg(feature = "search")]
    pub search_idx: BTreeSet<ViewCursor>,
}

/// Scan lines `from_line..to_line` of `source` into `stats`
///
/// Lines can be scanned in any order and in several calls. Scanning a line again only adds what
/// it still has, so a caller that rescans a line must first forget its matches.
pub fn scan_range(
    source: &dyn DataSource,
    layout: &RowLayout<'_>,
    from_line: usize,
    to_line: usize,
    stats: &mut ScanStats,
) {
    let to_line = to_line.min(layout.line_count);
    let lines = source.lines(from_line..to_line);
    for (idx, line) in (from_line..to_line).zip(lines) {
        stats.max_line_length = stats.max_line_length.max(line.len());
        #[cfg(feature = "search")]
        layout.find_matches(&line, idx, &mut stats.search_idx);
        #[cfg(not(feature = "search"))]
        let _ = idx;
    }
}
