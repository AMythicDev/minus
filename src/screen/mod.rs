//! Provides functions for getting analysis of the text data inside minus.
//!
//! This module is still a work is progress and is subject to change.
use crate::{
    LineNumbers,
    minus_core::{self, utils::LinesRowMap},
    source::DataSource,
};
#[cfg(feature = "search")]
use regex::Regex;

use std::{borrow::Cow, fmt};

#[cfg(feature = "search")]
use {crate::search, std::collections::BTreeSet};

// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
//  TYPES TO BETTER DESCRIBE THE PURPOSE OF STRINGS
// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
pub type Row = String;
pub type Rows = Vec<String>;
pub type Line<'a> = &'a str;
pub type TextBlock<'a> = &'a str;

pub(crate) struct FormattedRow<'a> {
    pub(crate) row: Cow<'a, str>,
    show_line_numbers: bool,
    line_number: Option<usize>,
    padding: usize,
}

impl FormattedRow<'_> {
    fn raw_row(&self) -> &str {
        &self.row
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
        f.write_str(self.raw_row())
    }
}

#[cfg(feature = "search")]
pub(crate) struct SearchFormattedRow<'a, 'b> {
    row: FormattedRow<'a>,
    search_term: Option<&'b Regex>,
    is_match: bool,
}

#[cfg(feature = "search")]
impl fmt::Display for SearchFormattedRow<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.row.fmt_prefix(f)?;

        if self.is_match {
            write!(
                f,
                "{}",
                search::highlight_matches_args(self.row.raw_row(), self.search_term.unwrap())
            )
        } else {
            f.write_str(self.row.raw_row())
        }
    }
}

// ||||||||||||||||||||||||||||||||||||||||||||||
//  SCREEN TYPE AND ITS REKATED FUNCTIONS
// ||||||||||||||||||||||||||||||||||||||||||||||

/// Stores all the data for the terminal
///
/// This can be used by applications to get a basic analysis of the data that minus has captured
/// while formattng it for terminal display.
///
/// Most of the functions of this type are cheap as minus does a lot of caching of the analysis
/// behind the scenes
#[derive(Clone, Debug)]
pub struct Screen {
    pub(crate) formatted_lines: Rows,
    pub(crate) line_count: usize,
    pub(crate) max_line_length: usize,
    /// Unterminated lines
    /// Keeps track of the number of lines at the last of [`Self::formatted_lines`] which are not
    /// terminated by a newline
    pub(crate) unterminated: usize,
    /// Raw content of the source's last line as of the last formatting, when that line was
    /// unterminated. The diff check compares this against the source to detect appends that
    /// merge into the open tail without a line-count change.
    pub(crate) tail_line: Option<String>,
    /// Whether to Line wrap lines
    ///
    /// Its negation gives the state of whether horizontal scrolling is allowed.
    pub(crate) line_wrapping: bool,
}

impl Screen {
    /// Get the actual number of physical rows that the text that will actually occupy on the
    /// terminal
    #[must_use]
    pub const fn formatted_lines_count(&self) -> usize {
        self.formatted_lines.len()
    }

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
            formatted_lines: Vec::with_capacity(1024),
            line_count: 0,
            max_line_length: 0,
            unterminated: 0,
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

pub(crate) trait AppendableBuffer {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display;
}

impl AppendableBuffer for Rows {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        self.push(row.to_string());
    }
}

impl AppendableBuffer for &mut Rows {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        self.push(row.to_string());
    }
}

pub(crate) struct ReusableRows<'a> {
    rows: &'a mut Rows,
    used: usize,
}

impl<'a> ReusableRows<'a> {
    pub(crate) const fn new(rows: &'a mut Rows) -> Self {
        Self { rows, used: 0 }
    }

    pub(crate) fn finish(self) {
        self.rows.truncate(self.used);
    }
}

impl AppendableBuffer for &mut ReusableRows<'_> {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        if self.used == self.rows.len() {
            self.rows.push(String::new());
        }

        let slot = &mut self.rows[self.used];
        slot.clear();
        fmt::write(slot, format_args!("{row}")).unwrap();
        self.used += 1;
    }
}

pub(crate) struct FormatOpts<'a, B>
where
    B: AppendableBuffer,
{
    /// Buffer to insert the text into
    pub buffer: B,
    /// The full text to format, exactly as the source holds it
    pub text: TextBlock<'a>,
    /// Status of line numbers
    pub line_numbers: LineNumbers,
    /// The number of lines already formatted before `text`. For a full reformat this is 0.
    pub lines_count: usize,
    /// This is equal to the number of lines in [`Screen::formatted_lines`]. This is used to
    /// calculate the search index of the rows of the line.
    pub formatted_lines_count: usize,
    /// Actual number of columns available for displaying
    pub cols: usize,
    /// Search term if a search is active
    #[cfg(feature = "search")]
    pub search_term: Option<&'a regex::Regex>,

    /// Value of [`Screen::line_wrapping`]
    pub line_wrapping: bool,
}

/// Contains the formatted rows along with some basic information about the text formatted
///
/// The basic information includes things like the number of lines formatted or the length of
/// longest line encountered. These are tracked as each line is being formatted hence we refer to
/// them as **tracking variables**.
#[derive(Debug)]
pub(crate) struct FormatResult {
    // **Tracking variables**
    //
    /// Number of rows that have been formatted from `text`.
    pub rows_formatted: usize,
    /// Number of rows that are unterminated
    pub num_unterminated: usize,
    /// If search is active, this contains the indices where search matches in the incoming text have been found
    #[cfg(feature = "search")]
    pub append_search_idx: BTreeSet<usize>,
    /// Map of where first row of each line is placed inside in [`Screen::formatted_lines`]
    pub lines_to_row_map: LinesRowMap,
    /// The length of longest line encountered in the formatted text block
    pub max_line_length: usize,
}

/// Makes the text that will be displayed.
#[allow(clippy::too_many_lines)]
pub(crate) fn format_text_block<B>(mut opts: FormatOpts<'_, B>) -> FormatResult
where
    B: AppendableBuffer,
{
    // Formatting a text block not only requires us to format each line according to the terminal
    // configuration and the main applications's preference but also gather some basic information
    // about the text that we formatted. The basic information that we gather is supplied along
    // with the formatted lines in the FormatResult's tracking variables.
    //
    // This is a high level overview of how the text formatting works.
    //
    // For a text block, we hae a couple of things to care about:-
    // * Each line is formatted using the using the `formatted_line()` function.
    //   After a line has been formatted using the `formatted_line()` function, calling `.len()` on
    //   the returned vector will give the number of rows that it would span on the terminal.
    //   For less confusion, we call this *row span of that line*.
    // * Formatting of the lines between the first line and last line ie. *middle lines*, is actually
    //   rather simple: we simply format them
    // * The last is also similar to the middle lines except for one exception:-
    //
    //      If it isn't terminated by a \n then we need to find how many rows it
    //      will span in the terminal and set it to the `unterminated` count.
    //
    //   More on this is described in the unterminated section.
    //
    // * We also have more things to take care like `append_search_idx` but most of these
    //   either documented in their respective section or self-understanable so not discussed here.
    //
    // Now the good stuff...
    // * We split the entire text block into two parts: rest_lines and last_line.
    // * Next we format the rest_lines, and all update the tracking variables.
    // * Next we format the last line and keep it separate to calculate unterminated.
    // * If there's exactly one line to format, it will automatically behave as last_line and there
    //   will be no rest_lines.
    // * After all the formatting is done, we return the format results.

    // Merging appends into the last line is the source's job, so the text arrives already
    // merged and this function only formats it.
    let to_format = opts.text.to_string();

    let lines = to_format
        .lines()
        .enumerate()
        .collect::<Vec<(usize, &str)>>();

    let to_format_size = lines.len();

    let mut fr = FormatResult {
        rows_formatted: 0,
        num_unterminated: 0,
        #[cfg(feature = "search")]
        append_search_idx: BTreeSet::new(),
        lines_to_row_map: LinesRowMap::new(),
        max_line_length: 0,
    };

    let line_number_digits = minus_core::utils::digits(opts.lines_count + to_format_size);

    // Return if we have nothing to format
    if lines.is_empty() {
        return fr;
    }

    // Number of rows that have been formatted so far
    // Whenever a line is formatted, this will be incremented to te number of rows that the formatted line has occupied
    let mut formatted_row_count = opts.formatted_lines_count;

    let (last_idx, last_line_text) = lines.last().copied().unwrap();
    for (idx, line) in lines.iter().take(lines.len().saturating_sub(1)) {
        fr.lines_to_row_map.insert(formatted_row_count);
        fr.max_line_length = fr.max_line_length.max(line.len());

        let rows = format_line(
            line,
            line_number_digits,
            opts.lines_count + idx,
            opts.line_numbers,
            opts.cols,
            opts.line_wrapping,
        );

        #[cfg(feature = "search")]
        let rows = format_search_rows(rows, opts.search_term);

        #[cfg(feature = "search")]
        {
            formatted_row_count += collect_rows(
                &mut opts.buffer,
                rows,
                formatted_row_count,
                &mut fr.append_search_idx,
            );
        }

        #[cfg(not(feature = "search"))]
        {
            formatted_row_count += collect_rows(&mut opts.buffer, rows);
        }
    }

    let last_line = format_line(
        last_line_text,
        line_number_digits,
        opts.lines_count + last_idx,
        opts.line_numbers,
        opts.cols,
        opts.line_wrapping,
    );
    #[cfg(feature = "search")]
    let last_line = format_search_rows(last_line, opts.search_term);

    let last_line_rows = last_line.size_hint().1.unwrap();

    fr.lines_to_row_map.insert(formatted_row_count);
    fr.max_line_length = fr.max_line_length.max(last_line_text.len());

    #[cfg(feature = "search")]
    {
        formatted_row_count += collect_rows(
            &mut opts.buffer,
            last_line,
            formatted_row_count,
            &mut fr.append_search_idx,
        );
    }

    #[cfg(not(feature = "search"))]
    {
        formatted_row_count += collect_rows(&mut opts.buffer, last_line);
    }

    // Calculate number of rows which are part of last line and are left unterminated  due to absence of \n
    fr.num_unterminated = if opts.text.ends_with('\n') {
        // If the last line ends with \n, then the line is complete so nothing is left as unterminated
        0
    } else {
        last_line_rows
    };
    fr.rows_formatted = formatted_row_count - opts.formatted_lines_count;

    fr
}

/// Wrap `line` into display rows. The single place where wrapping happens, so the formatter and
/// [`wrapped_row_start_chars`] can't disagree.
fn wrap_line(line: &str, cols: usize) -> Vec<Cow<'_, str>> {
    textwrap::wrap(line, cols.max(1))
}

/// Number of visible characters in `line` that come before display row `row` of its wrapped form.
///
/// Inverse of the wrapping done by [`format_line`]: it accounts for whitespace dropped at breaks
/// and ignores escape sequences.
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
pub(crate) fn visible_chars(line: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = line.chars().peekable();
    std::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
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
    line: Line<'_>,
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
        let cols_avail = if line_numbers {
            LineNumbers::wrap_cols(cols, len_line_number)
        } else {
            cols
        };
        carry_sgr(wrap_line(line, cols_avail))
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
    })
}

#[cfg(feature = "search")]
pub(crate) fn format_search_rows<'a: 'b, 'b>(
    rows: impl Iterator<Item = FormattedRow<'b>> + 'b,
    search_term: Option<&'a Regex>,
) -> impl Iterator<Item = (SearchFormattedRow<'b, 'a>, bool)> + 'b {
    rows.map(move |row| {
        let is_match = search_term.is_some_and(|st| st.is_match(row.raw_row()));
        (
            SearchFormattedRow {
                row,
                search_term,
                is_match,
            },
            is_match,
        )
    })
}

#[cfg(feature = "search")]
fn collect_rows<B, I, D>(
    buffer: &mut B,
    rows: I,
    formatted_idx: usize,
    search_idx: &mut BTreeSet<usize>,
) -> usize
where
    B: AppendableBuffer,
    I: IntoIterator<Item = (D, bool)>,
    D: fmt::Display,
{
    let mut row_count = 0;
    for (wrap_idx, (row, is_match)) in rows.into_iter().enumerate() {
        if is_match {
            search_idx.insert(formatted_idx + wrap_idx);
        }
        buffer.push_fmt(row);
        row_count = wrap_idx + 1;
    }
    row_count
}

#[cfg(not(feature = "search"))]
fn collect_rows<B, I, D>(buffer: &mut B, rows: I) -> usize
where
    B: AppendableBuffer,
    I: IntoIterator<Item = D>,
    D: fmt::Display,
{
    let mut row_count = 0;
    for row in rows {
        buffer.push_fmt(row);
        row_count += 1;
    }
    row_count
}

/// Formats every line of `source` into `buffer`
pub(crate) fn format_lines_into(
    buffer: &mut Rows,
    source: &dyn DataSource,
    line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
    #[cfg(feature = "search")] search_term: Option<&regex::Regex>,
) -> FormatResult {
    // Rebuild the text the source holds: every line except the last is followed by a newline,
    // while the last one's terminator follows [`DataSource::last_line_terminated`]. Feeding the
    // result to [`format_text_block`] keeps its unterminated tracking intact. The source itself
    // owns merging appends into the last line, so no attachment logic is needed here.
    let count = source.line_count();
    let mut text = String::new();
    for idx in 0..count {
        if let Some(line) = source.line(idx) {
            text.push_str(&line);
        }
        if idx + 1 < count || source.last_line_terminated() {
            text.push('\n');
        }
    }

    let mut reusable_rows = ReusableRows::new(buffer);
    let format_opts = FormatOpts {
        buffer: &mut reusable_rows,
        text: &text,
        line_numbers,
        formatted_lines_count: 0,
        lines_count: 0,
        cols,
        #[cfg(feature = "search")]
        search_term,
        line_wrapping,
    };
    let fr = format_text_block(format_opts);
    reusable_rows.finish();
    fr
}

#[cfg(test)]
mod tests;
