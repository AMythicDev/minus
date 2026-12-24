//! Provides functions for getting analysis of the text data inside minus.
//!
//! This module is still a work is progress and is subject to change.
use crate::{LineNumbers, minus_core};
#[cfg(feature = "search")]
use regex::Regex;

use std::{borrow::Cow, fmt};

#[cfg(feature = "search")]
use crate::search;

mod layout;
pub(crate) use layout::{RowLayout, ScanStats, rows_from, scan_range};

// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
//  TYPES TO BETTER DESCRIBE THE PURPOSE OF STRINGS
// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
pub type Row = String;
pub type Rows = Vec<String>;
pub type Line<'a> = &'a str;
pub type TextBlock<'a> = &'a str;

/// One wrapped row of a line, that is only turned into text when it is displayed
///
/// The line number gutter is kept apart from the text: a search matches and highlights the text
/// alone, and counting the rows of a line never has to build any string.
pub(crate) struct FormattedRow<'a> {
    pub(crate) row: Cow<'a, str>,
    show_line_numbers: bool,
    line_number: Option<usize>,
    padding: usize,
    /// Highlight what this matches when the row is displayed
    #[cfg(feature = "search")]
    highlight: Option<&'a Regex>,
}

// `'a` only appears in the search term, so without the feature it could be elided
#[cfg_attr(not(feature = "search"), allow(clippy::elidable_lifetime_names))]
impl<'a> FormattedRow<'a> {
    fn raw_row(&self) -> &str {
        &self.row
    }

    /// Highlight the matches of `term` in the text when the row is displayed
    #[cfg(feature = "search")]
    pub(crate) const fn highlighting(mut self, term: Option<&'a Regex>) -> Self {
        self.highlight = term;
        self
    }

    /// Whether `term` matches the text of the row, not counting the line number
    #[cfg(feature = "search")]
    pub(crate) fn is_match(&self, term: &Regex) -> bool {
        term.is_match(self.raw_row())
    }

    fn fmt_prefix(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.show_line_numbers {
            return Ok(());
        }

        match self.line_number {
            Some(line_number) => {
                let line_number = line_number + 1;
                let number_width = minus_core::utils::digits(line_number) + 1;
                let left_padding = self.padding.saturating_sub(number_width);

                write!(f, "{:left_padding$}", "")?;
                if cfg!(not(test)) {
                    write!(f, "{}", crossterm::style::Attribute::Bold)?;
                }
                write!(f, "{line_number}.")?;
                if cfg!(not(test)) {
                    write!(f, "{}", crossterm::style::Attribute::Reset)?;
                }
                f.write_str(" ")
            }
            None => write!(f, "{:>width$} ", "", width = self.padding),
        }
    }
}

impl fmt::Display for FormattedRow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_prefix(f)?;

        #[cfg(feature = "search")]
        if let Some(term) = self.highlight
            && self.is_match(term)
        {
            return write!(
                f,
                "{}",
                search::highlight_matches_args(self.raw_row(), term)
            );
        }
        f.write_str(self.raw_row())
    }
}

// ||||||||||||||||||||||||||||||||||||||||||||||
//  SCREEN TYPE AND ITS REKATED FUNCTIONS
// ||||||||||||||||||||||||||||||||||||||||||||||

/// What the scan has learned about the text being paged
///
/// This can be used by applications to get a basic analysis of the data that minus has captured
/// while it scans the text in the background. Nothing in it is needed to draw the screen, and
/// the numbers grow while the scan is running.
#[derive(Clone, Debug)]
pub struct Screen {
    /// Number of lines the source had when it was last scanned
    pub(crate) line_count: usize,
    /// Length of the longest line seen by the scan, which grows while it runs
    pub(crate) max_line_length: usize,
    /// Raw content of the source's last line as of the last scan, when that line was
    /// unterminated. The diff check compares this against the source to detect appends that
    /// merge into the open tail without a line-count change.
    pub(crate) tail_line: Option<String>,
    /// Whether to Line wrap lines
    ///
    /// Its negation gives the state of whether horizontal scrolling is allowed.
    pub(crate) line_wrapping: bool,
}

impl Screen {
    /// Get the number of [`Lines`](std::str::Lines) in the text.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.line_count
    }

    /// Get the length of the longest [Line] in the text.
    #[must_use]
    pub const fn get_max_line_length(&self) -> usize {
        self.max_line_length
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            line_wrapping: true,
            line_count: 0,
            max_line_length: 0,
            tail_line: None,
        }
    }
}

// |||||||||||||||||||||||||||||||
// TEXT FORMATTING FUNCTIONS
// |||||||||||||||||||||||||||||||

// minus has a very interesting but simple text model that you must go through to understand how minus works.
//
// # Text Block
// A text block in minus is just a bunch of text that may contain newlines (`\n`) between them.
// [`PagerState::lines`] is nothing but just a giant text block.
//
// # Line
// A line is text that must not contain any newlines inside it but may or may not end with a newline.
// Don't confuse this with Rust's [Lines](std::str::Lines) which is similar to minus's Lines terminolagy but only
// differs for the fact that they don't end with a newline. Although the Rust's Lines is heavily used inside minus
// as an important building block.
//
// # Row
// A row is part of a line that fits perfectly inside one row of terminal. Out of the three text types, only row
// is dependent on the terminal conditions. If the terminal gets resized, each row will grow or shrink to hold
// more or less text inside it.
//
// # Termination
// # Termination of Line
// A line is called terminated when it ends with a newline character, otherwise it is called unterminated.
// You may ask why is this important? Because minus supports completing a line in multiple steps, if we don't care
// whether a line is terminated or not, we won't know that the data coming right now is part of the current line or
// it is for a new line.
//
// # Termination of block
// A block is terminated if the last line of the block is terminated i.e it ends with a newline character.
//
// # Unterminated rows
// It is 0 in most of the cases. The only case when it has a non-zero value is a line or block of text is unterminated
// In this case, it is equal to the number of rows that the last line of the block or a the line occupied.
//
// Whenever new data comes while a line or block is unterminated minus cleans up the number of unterminated rows
// on the terminal i.e the entire last line. Then it merges the incoming data to the last line and then reprints
// them on the terminal.
//
// Why this complex approach?
// Simple! printing an entire page on the terminal is slow and this approach allows minus to reprint only the
// parts that are required without having to redraw everything
//
// [`PagerState::lines`]: crate::state::PagerState::lines

/// Columns a wrapped row of text can use next to the line number gutter, if there is one
const fn text_cols(line_numbers: bool, len_line_number: usize, cols: usize) -> usize {
    if line_numbers {
        LineNumbers::wrap_cols(cols, len_line_number)
    } else {
        cols
    }
}

/// Whether `line` is known to take exactly one row, so there is no need to wrap it to count rows
///
/// A character is never wider than the number of bytes it takes, and escape sequences take no
/// width at all, so a line with no more bytes than there are columns always fits. A line that
/// is longer in bytes may still fit, it is just not known without wrapping it.
pub(crate) fn is_single_row(
    line: &str,
    show_line_numbers: LineNumbers,
    len_line_number: usize,
    cols: usize,
    line_wrapping: bool,
) -> bool {
    !line_wrapping
        || line.len() <= text_cols(show_line_numbers.is_on(), len_line_number, cols).max(1)
}

/// Wrap `line` into display rows. The single place where wrapping happens, so the formatter and
/// [`wrapped_row_start_chars`] can't disagree.
fn wrap_line(line: &str, cols: usize) -> Vec<Cow<'_, str>> {
    let cols = cols.max(1);
    if !line.contains("\x1b_G") {
        return textwrap::wrap(line, cols);
    }
    // textwrap only knows CSI sequences, so it would count a kitty graphics command as text
    // and could break it. Wrap the line with each command swapped for a zero width mark, then
    // put the commands back.
    let (mut masked, mut seqs, mut rest) = (String::new(), Vec::new(), line);
    while let Some(start) = rest.find("\x1b_G") {
        masked.push_str(&rest[..start]);
        let seq = &rest[start..];
        let end = seq.find("\x1b\\").map_or(seq.len(), |e| e + 2);
        seqs.push(&seq[..end]);
        masked.push(APC_MARK);
        rest = &seq[end..];
    }
    masked.push_str(rest);
    let mut seqs = seqs.into_iter();
    // shortcut: a U+2060 already in the text of such a line gets mixed up with the marks
    textwrap::wrap(&masked, cols)
        .iter()
        .map(|row| {
            let mut out = String::with_capacity(row.len());
            for c in row.chars() {
                match (c == APC_MARK).then(|| seqs.next()).flatten() {
                    Some(seq) => out.push_str(seq),
                    None => out.push(c),
                }
            }
            Cow::Owned(out)
        })
        .collect()
}

/// Stands in for a kitty graphics command while a line is wrapped: a word joiner has no width
const APC_MARK: char = '\u{2060}';

/// Whether `rest`, which starts with `ESC _`, is a command that takes no width. Returns the
/// number of bytes it takes.
pub(crate) fn apc_len(rest: &str) -> Option<usize> {
    rest.starts_with("\x1b_")
        .then(|| rest.find("\x1b\\").map_or(rest.len(), |e| e + 2))
}

/// Number of visible characters in `line` that come before display row `row` of its wrapped form.
///
/// Inverse of the wrapping done by [`format_line`]: it accounts for whitespace dropped at breaks
/// and ignores escape sequences.
#[cfg(any(feature = "clipboard", test))]
pub(crate) fn wrapped_row_start_chars(line: &str, cols: usize, row: usize) -> usize {
    let rows = wrap_line(line, cols);
    match rows.get(row) {
        // Borrowed rows are slices of `line`, so their offset skips dropped break whitespace.
        Some(Cow::Borrowed(r)) => {
            visible_chars(&line[..r.as_ptr() as usize - line.as_ptr() as usize]).count()
        }
        // shortcut: owned rows can't be located, so sum visible lengths; off by dropped break
        // whitespace. textwrap's default options never produce them.
        _ => rows
            .iter()
            .take(row)
            .map(|r| visible_chars(r).count())
            .sum(),
    }
}

/// Iterate over the characters of `line` that are shown on screen, skipping `\x1b[...` escapes.
#[cfg(any(feature = "clipboard", test))]
pub(crate) fn visible_chars(line: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = line.chars().peekable();
    std::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
            if c == '\x1b' && chars.peek() == Some(&'_') {
                // kitty graphics command: up to the string terminator
                let mut prev = c;
                for c in chars.by_ref() {
                    if prev == '\x1b' && c == '\\' {
                        break;
                    }
                    prev = c;
                }
                continue;
            }
            if c == '\u{10EEEE}' {
                // Image cell: it is followed by the marks for its row and column. It copies
                // as a space, like it takes one column.
                chars.next();
                chars.next();
                return Some(' ');
            }
            if c != '\x1b' || chars.peek() != Some(&'[') {
                return Some(c);
            }
            chars.next();
            for c in chars.by_ref() {
                if ('\x40'..='\x7e').contains(&c) {
                    break;
                }
            }
        }
    })
}

/// Make every wrapped row self-contained for SGR styling: reopen the styles still active at
/// the start of a row and reset at its end, so redrawing a single row keeps its colours.
fn carry_sgr(rows: Vec<Cow<'_, str>>) -> Vec<Cow<'_, str>> {
    let mut active = String::new();
    rows.into_iter()
        .map(|row| {
            if active.is_empty() && !row.contains('\x1b') {
                return row;
            }
            let mut out = active.clone();
            out.push_str(&row);
            let mut rest = &*row;
            while let Some(start) = rest.find("\x1b[") {
                let seq = &rest[start..];
                let Some(end) = seq.find(|c: char| c.is_ascii_alphabetic()) else {
                    break;
                };
                if seq.as_bytes()[end] == b'm' {
                    match &seq[2..end] {
                        "" | "0" => active.clear(),
                        _ => active.push_str(&seq[..=end]),
                    }
                }
                rest = &seq[end + 1..];
            }
            if !active.is_empty() {
                out.push_str("\x1b[0m");
            }
            Cow::Owned(out)
        })
        .collect()
}

pub(crate) fn format_line(
    line: &str,
    len_line_number: usize,
    line_number: usize,
    show_line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
) -> impl Iterator<Item = FormattedRow<'_>> {
    assert!(
        !line.contains('\n'),
        "Newlines found in appending line {line:?}",
    );
    let line_numbers = matches!(
        show_line_numbers,
        LineNumbers::Enabled | LineNumbers::AlwaysOn
    );

    // NOTE: Only relevant when line numbers are active
    // Padding is the space that the actual line text will be shifted to accommodate for
    // line numbers. This is equal to:-
    // LineNumbers::EXTRA_PADDING + len_line_number + 1 (for '.') + 1 (for 1 space)
    //
    // We reduce this from the number of available columns as this space cannot be used for
    // actual line display when wrapping the lines
    let padding = LineNumbers::gutter_width(len_line_number) - 1;

    // Wrap the line and return an iterator over all the rows
    let enumerated_rows = if line_wrapping {
        carry_sgr(wrap_line(
            line,
            text_cols(line_numbers, len_line_number, cols),
        ))
    } else {
        vec![Cow::from(line)]
    }
    .into_iter()
    .enumerate();

    enumerated_rows.map(move |(i, row)| FormattedRow {
        row,
        show_line_numbers: line_numbers,
        line_number: if line_numbers && i == 0 {
            Some(line_number)
        } else {
            None
        },
        padding,
        #[cfg(feature = "search")]
        highlight: None,
    })
}

#[cfg(test)]
mod tests;
