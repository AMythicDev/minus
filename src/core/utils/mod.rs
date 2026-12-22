use crate::{screen::RowLayout, source::DataSource};

pub mod display;
pub mod term;

/// Return the number of digits in `num`
pub const fn digits(num: usize) -> usize {
    (if num == 0 { 0 } else { num.ilog10() as usize }) + 1
}

/// Distance in lines between two checkpoints of the [`LinesRowMap`]
const STRIDE: usize = 1024;

/// Maps between lines and the display rows they occupy
///
/// Due to line wrapping, each line may or may not occupy exactly one row on the terminal, so
/// the row a line starts at has to be tracked. Remembering it for every line would cost
/// memory proportional to the number of lines, so only every [`STRIDE`]-th line is recorded.
/// A lookup starts at the closest recorded line and wraps the lines after it, which are at
/// most `STRIDE - 1`. When wrapping is off every line is one row and nothing is recorded.
#[derive(Debug, Default)]
pub struct LinesRowMap {
    /// First row of lines `0`, `STRIDE`, `2 * STRIDE`, ...
    checkpoints: Vec<usize>,
}

impl LinesRowMap {
    pub const fn new() -> Self {
        Self {
            checkpoints: Vec::new(),
        }
    }

    /// Note that `line` starts at `row`. Lines must be recorded in order, starting right after
    /// the last one kept by [`truncate`](Self::truncate).
    pub(crate) fn record(&mut self, line: usize, row: usize) {
        if line.is_multiple_of(STRIDE) {
            debug_assert_eq!(self.checkpoints.len(), line / STRIDE);
            self.checkpoints.push(row);
        }
    }

    /// Forget every line from `line` on
    pub fn truncate(&mut self, line: usize) {
        self.checkpoints.truncate(line.div_ceil(STRIDE));
    }

    /// The first display row of line `line`, or [`None`] if there is no such line
    pub(crate) fn row_of_line(
        &self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        line: usize,
    ) -> Option<usize> {
        if line >= layout.line_count {
            return None;
        }
        if !layout.line_wrapping {
            return Some(line);
        }

        let checkpoint = line / STRIDE;
        let mut row = *self.checkpoints.get(checkpoint)?;
        let mut lines = source.lines(checkpoint * STRIDE..line);
        for idx in checkpoint * STRIDE..line {
            row += layout.row_span(&lines.next().unwrap_or_default(), idx);
        }
        Some(row)
    }

    /// The line that display row `row` belongs to and the row that line starts at
    ///
    /// A row past the end of the text belongs to the last line. Returns [`None`] if there are
    /// no lines.
    pub(crate) fn locate_row(
        &self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        row: usize,
    ) -> Option<(usize, usize)> {
        let count = layout.line_count;
        let last = count.checked_sub(1)?;
        if !layout.line_wrapping {
            let line = row.min(last);
            return Some((line, line));
        }

        let checkpoint = self
            .checkpoints
            .partition_point(|&start| start <= row)
            .saturating_sub(1);
        let mut first_row = *self.checkpoints.get(checkpoint)?;
        let mut lines = source.lines(checkpoint * STRIDE..count);
        for idx in checkpoint * STRIDE..count {
            let span = layout.row_span(&lines.next().unwrap_or_default(), idx);
            if row < first_row + span || idx == last {
                return Some((idx, first_row));
            }
            first_row += span;
        }
        None
    }

    /// The line that display row `row` belongs to, see [`locate_row`](Self::locate_row)
    pub(crate) fn line_of_row(
        &self,
        source: &dyn DataSource,
        layout: &RowLayout<'_>,
        row: usize,
    ) -> Option<usize> {
        self.locate_row(source, layout, row).map(|(line, _)| line)
    }

    /// Number of checkpoints kept
    #[cfg(test)]
    pub(crate) const fn checkpoints(&self) -> usize {
        self.checkpoints.len()
    }
}
