#![cfg_attr(docsrs, doc(cfg(feature = "search")))]
//! Text searching functionality
//!
//! Text searching inside minus is quite advanced than other terminal pagers. It is highly
//! inspired by modern text editors and hence provides features like:-
//! - [Keybindings](../index.html#key-bindings-available-at-search-prompt) similar to modern text editors
//! - Incremental search
//! - Full regex support for writing advanced search queries
//!   and more...
//!
//! # Incremental Search
//! minus supports incrementally searching the text. This means that you can view the search
//! matches inside the text match as soon as you start typing the query.
//!
//! It is also significant because minus caches a lot of results from each incremental search run
//! and then reuses those results when the search query is confirmed by pressing `Enter`. This
//! approach eliminates the need to re run the search of text after confirming the query.
//!
//! Running Incremental search can be controlled by a function. The function should take reference
//! to [`SearchOpts`] and `&str` containing the currently entered query as arguments and return a bool
//! as output. This way we can impose a condition so that incremental search does not get really
//! resource intensive for really vague queries This also allows applications can control whether
//! they want incremental search to run. By default minus uses a default condition where incremental
//! search runs only when length of search query is greater than 1 and number of screen lines (lines
//! obtained after taking care of wrapping, mapped to a single row on the terminal) is greater than
//! 5000.
//!
//! Applications can override this condition with the help of
//! [`Pager::set_incremental_search_condition`](crate::pager::Pager::set_incremental_search_condition) function.
//!
//! Here is a an example to demonstrate on its usage. Here we set the condition to run incremental
//! search only when the length of the search query is greater than 1.
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|_, line: &str| line.len() > 1)).unwrap();
//! ```
//! To completely disable incremental search, set the condition to false
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|_, _| false)).unwrap();
//! ```
//! Similarly to always run incremental search, set the condition to true
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|_, _| true)).unwrap();
//! ```

use crate::cursor::ViewCursor;
use crate::minus_core::utils::{display, term};
use crate::screen::{RowLayout, Screen, rows_from};
use crate::source::DataSource;
use crate::{LineNumbers, PagerState};
use crate::error::MinusError;
use crossterm::{
    cursor,
    style::Attribute,
    terminal::{Clear, ClearType},
};
use regex::Regex;
use rustyline::completion::Completer;
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::Hinter;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Editor, Helper, error::ReadlineError};
use std::{
    borrow::Cow,
    convert::TryInto,
    fmt,
    io::Write,
    sync::{LazyLock, Mutex},
};

static INVERT: LazyLock<String> = LazyLock::new(|| Attribute::Reverse.to_string());
static NORMAL: LazyLock<String> = LazyLock::new(|| Attribute::NoReverse.to_string());
static ANSI_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("[\\u001b\\u009b]\\[[()#;?]*(?:[0-9]{1,4}(?:;[0-9]{0,4})*)?[0-9A-ORZcf-nqry=><]")
        .unwrap()
});


#[derive(Clone, Copy, Debug, Default, Eq)]
#[cfg_attr(docsrs, doc(cfg(feature = "search")))]
#[allow(clippy::module_name_repetitions)]
/// Defines modes in which the search can run
pub enum SearchMode {
    /// Find matches from or after the current page
    Forward,
    /// Find matches before the current page
    Reverse,
    /// No search active
    #[default]
    Unknown,
}

impl PartialEq for SearchMode {
    fn eq(&self, other: &Self) -> bool {
        core::mem::discriminant(self) == core::mem::discriminant(other)
    }
}

/// Options controlling the behaviour of search overall
///
/// Although it isn't much important for most use cases but it alongside [`IncrementalSearchOpts`] are the key components
/// when applications want to customize the incremental seaech condition.
///
/// Most of the fields have self-explanatory names so it should be very easy to get started using
/// this
#[allow(clippy::module_name_repetitions)]
pub struct SearchOpts<'a> {
    /// Direction of search. See [`SearchMode`].
    pub search_mode: SearchMode,
    /// Number of rows available in the terminal
    pub rows: u16,
    /// Number of cols available in the terminal
    pub cols: u16,
    /// Options specifically controlling incremental search
    pub incremental_search_options: Option<IncrementalSearchOpts<'a>>,
    compiled_regex: Option<Regex>,
}

/// Options to control incremental search
pub struct IncrementalSearchOpts<'a> {
    /// Current status of line numbering
    pub line_numbers: LineNumbers,
    /// Value of [`PagerState::view`] before starting of search prompt
    pub initial_view: ViewCursor,
    /// Reference to [`PagerState::screen`]
    pub screen: &'a Screen,
    /// The data source of the pager
    pub source: &'a dyn DataSource,
    /// Value of [`PagerState::left_mark`] before starting of search prompt
    pub initial_left_mark: usize,
    /// Rows available to scrollable content: terminal rows minus the prompt and the frozen header
    content_rows: usize,
    /// Rows of the sticky header that stay on screen
    frozen_rows: usize,
    /// The first and last views the pager can be at, which a match is brought into
    views: (ViewCursor, ViewCursor),
    /// How the text of [`Self::screen`] is laid out into rows
    layout: RowLayout<'a>,
}

impl<'a> From<&'a PagerState> for IncrementalSearchOpts<'a> {
    fn from(ps: &'a PagerState) -> Self {
        Self {
            line_numbers: ps.line_numbers,
            initial_view: ps.view,
            screen: &ps.screen,
            source: ps.data_source.as_ref(),
            initial_left_mark: ps.left_mark,
            content_rows: ps.content_rows(),
            frozen_rows: ps.frozen_rows(),
            views: (ps.first_view(), ps.last_view()),
            layout: ps.layout(),
        }
    }
}

impl IncrementalSearchOpts<'_> {
    /// `count` formatted rows from `from`, formatted from the source
    fn rows(&self, from: ViewCursor, count: usize) -> Vec<String> {
        rows_from(self.source, &self.layout, from, count)
            .into_iter()
            .map(|(_, row)| row)
            .collect()
    }
}

#[allow(clippy::fallible_impl_from)]
impl<'a> From<&'a PagerState> for SearchOpts<'a> {
    fn from(ps: &'a PagerState) -> Self {
        Self {
            rows: ps.rows.try_into().unwrap(),
            cols: ps.cols.try_into().unwrap(),
            incremental_search_options: Some(IncrementalSearchOpts::from(ps)),
            compiled_regex: None,
            search_mode: ps.search_state.search_mode,
        }
    }
}

/// Return type of [`fetch_input`]
pub(crate) struct FetchInputResult {
    /// Original search query
    pub(crate) string: String,
    /// Cached pre-compiled [`Regex`] if available
    pub(crate) compiled_regex: Option<Regex>,
}

impl FetchInputResult {
    /// Create an empty `FetchInputResult` with string set to empty string and
    /// `incremental_search_cache` and `compiled_regex` set to `None`.
    const fn new_empty() -> Self {
        Self {
            string: String::new(),
            compiled_regex: None,
        }
    }
}

fn line_matches_query(line: &str, query: &Regex) -> bool {
    let stripped = ANSI_REGEX.replace_all(line, "");
    query.is_match(stripped.as_ref())
}

/// The first row matching `query` at or after `from`, wrapping around to the start of the text
fn first_match(
    iso: &IncrementalSearchOpts<'_>,
    layout: &RowLayout<'_>,
    query: &Regex,
    from: ViewCursor,
) -> Option<ViewCursor> {
    let count = layout.line_count;
    let start = from.line.min(count.saturating_sub(1));
    let ranges = [start..count, 0..start + 1];
    for (part, range) in ranges.into_iter().enumerate() {
        let first = range.start;
        for (idx, line) in range.clone().zip(iso.source.lines(range)) {
            // Skip all lines that don't have any match
            if !line_matches_query(&line, query) {
                continue;
            }
            let mut matches = Vec::new();
            layout.find_matches(&line, idx, &mut matches);
            // Rows of the view's own line that are above it come last, in the wrap-around
            let found = if part == 0 && idx == first {
                matches.iter().find(|&&at| at >= from)
            } else {
                matches.first()
            };
            if let Some(&found) = found {
                return Some(found);
            }
        }
    }
    None
}

/// The rows of the page the search would jump to, if the query matches anything
fn incremental_preview(iso: &IncrementalSearchOpts<'_>, query: &Regex) -> Option<Vec<String>> {
    if iso.content_rows == 0 {
        return None;
    }
    let layout = RowLayout {
        search_term: Some(query),
        ..iso.layout
    };
    let found = first_match(iso, &layout, query, iso.initial_view)?;
    // A match inside the sticky header can't be scrolled to, and one near the end can only be
    // shown with the page that ends the text
    let (first, last) = iso.views;
    let view = found.max(first).min(last);
    Some(
        rows_from(iso.source, &layout, view, iso.content_rows)
            .into_iter()
            .map(|(_, row)| row)
            .collect(),
    )
}

/// Runs the incremental search
///
/// It will return if `Ok(SomeIncrementalSearchCache)` if there was a successful run of incremental
/// search otherwise it will return `Ok(None)`.
///
/// # Errors
/// This function will returns a `Err(MinusError)` if any operation on the terminal failed to
/// execute.
fn run_incremental_search<'a, F, O>(
    out: &mut O,
    so: &'a SearchOpts<'a>,
    line: &'a str,
    incremental_search_condition: F,
) -> crate::Result<()>
where
    O: Write,
    F: Fn(&'a SearchOpts, &'a str) -> bool,
{
    let Some(iso) = so.incremental_search_options.as_ref() else {
        return Ok(());
    };
    // Check if we can continue forward with incremental search
    let should_proceed = so.compiled_regex.is_some() && incremental_search_condition(so, line);

    // **Screen resetting**:
    // This is an important bit when running incremental search.It reset the terminal screen to
    // display the lines from the same location and in the same way as before the search even
    // started. Basically print it exactly how it looked before pressing `/` or `?`,
    let reset_screen = |out: &mut O| -> crate::Result {
        draw_preview(out, iso, so, iso.rows(iso.initial_view, iso.content_rows))
    };

    // If the query prior to the current one had a successful incremental search run and now the
    // current query isn't a valid regex or the incremental search condition has returned false
    // then
    if !should_proceed {
        return reset_screen(out);
    }

    let query = so.compiled_regex.as_ref().unwrap();

    match incremental_preview(iso, query) {
        Some(visible_lines) => draw_preview(out, iso, so, visible_lines),
        None => reset_screen(out),
    }
}

/// Draw the sticky header followed by `page` as the whole screen
fn draw_preview(
    out: &mut impl Write,
    iso: &IncrementalSearchOpts<'_>,
    so: &SearchOpts<'_>,
    page: Vec<String>,
) -> crate::Result {
    let writable = usize::from(so.rows).saturating_sub(1);
    let rows: Vec<Cow<str>> = iso
        .rows(ViewCursor::TOP, iso.frozen_rows)
        .into_iter()
        .chain(page)
        .take(writable)
        .map(|row| {
            if iso.screen.line_wrapping {
                Cow::Owned(row)
            } else {
                Cow::Owned(
                    display::crop_for_horizontal_scroll(
                        &row,
                        usize::from(so.cols),
                        iso.initial_left_mark,
                        iso.line_numbers.is_on(),
                        iso.layout.line_count,
                    )
                    .into_owned(),
                )
            }
        })
        .collect();

    term::move_cursor(out, 0, 0, false)?;
    term::clear_entire_screen(out, false)?;
    display::write_raw_lines(out, &rows, Some("\r"))?;
    Ok(())
}

// HACK: GET the bare `Write` trait to be `Send` + `Sync` without leaving the lock
struct ThreadSafeWriter<'a>(*mut (dyn Write + 'a));

unsafe impl Send for ThreadSafeWriter<'_> {}
unsafe impl Sync for ThreadSafeWriter<'_> {}

impl Write for ThreadSafeWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        unsafe { (*self.0).write(buf) }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        unsafe { (*self.0).flush() }
    }
}

struct SearchHelper<'a> {
    out: Mutex<ThreadSafeWriter<'a>>,
    search_opts: Mutex<SearchOpts<'a>>,
    incremental_search_condition: &'a (dyn Fn(&SearchOpts, &str) -> bool + Send + Sync),
}

impl Helper for SearchHelper<'_> {}

impl Highlighter for SearchHelper<'_> {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        let mut out = self.out.lock().unwrap();
        let mut so = self.search_opts.lock().unwrap();

        so.compiled_regex = Regex::new(line).ok();

        let _ = run_incremental_search(&mut *out, &so, line, self.incremental_search_condition);

        let _ = term::move_cursor(&mut *out, 0, so.rows, false);
        let _ = out.flush();
        drop(out);
        drop(so);

        Cow::Borrowed(line)
    }

    fn highlight_char(&self, _line: &str, _pos: usize, _forced: CmdKind) -> bool {
        true
    }
}

impl Validator for SearchHelper<'_> {
    fn validate(&self, _ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        Ok(ValidationResult::Valid(None))
    }
    fn validate_while_typing(&self) -> bool {
        false
    }
}

impl Hinter for SearchHelper<'_> {
    type Hint = String;
    fn hint(&self, _line: &str, _pos: usize, _ctx: &Context<'_>) -> Option<String> {
        None
    }
}

impl Completer for SearchHelper<'_> {
    type Candidate = String;
}

/// Fetch the search query
///
/// Uses rustyline for prompt input.
#[cfg(feature = "search")]
pub(crate) fn fetch_input(
    out: &mut impl std::io::Write,
    ps: &PagerState,
) -> Result<FetchInputResult, MinusError> {
    // Set the search character to show at column 0
    let search_char = if ps.search_state.search_mode == SearchMode::Forward {
        "/"
    } else {
        "?"
    };

    // Initial setup
    // - Place the cursor at the beginning of prompt line
    // - Clear the prompt
    // - Show the cursor
    term::move_cursor(out, 0, ps.rows.try_into().unwrap(), false)?;
    write!(out, "{}{}", Clear(ClearType::CurrentLine), cursor::Show)?;
    crossterm::execute!(out, crossterm::event::DisableMouseCapture)?;
    out.flush()?;

    let mut readline = Editor::<SearchHelper<'_>, _>::new().unwrap();
    let search_opts = SearchOpts::from(ps);
    let writer_ptr: *mut dyn std::io::Write = std::ptr::from_mut(out);
    readline.set_helper(Some(SearchHelper {
        out: Mutex::new(ThreadSafeWriter(writer_ptr)),
        search_opts: Mutex::new(search_opts),
        incremental_search_condition: &*ps.search_state.incremental_search_condition,
    }));

    let prompt = readline.readline(search_char);

    // Teardown: almost opposite of setup
    let helper = readline.helper_mut().unwrap();
    let mut out_lock = helper.out.lock().unwrap();
    term::move_cursor(&mut *out_lock, 0, ps.rows.try_into().unwrap(), false)?;
    write!(
        &mut *out_lock,
        "{}{}",
        Clear(ClearType::CurrentLine),
        cursor::Hide
    )?;
    crossterm::execute!(&mut *out_lock, crossterm::event::EnableMouseCapture)?;
    out_lock.flush()?;
    drop(out_lock);

    match prompt {
        Ok(str) => {
            let mut so = helper.search_opts.lock().unwrap();
            Ok(FetchInputResult {
                compiled_regex: so.compiled_regex.take(),
                string: str,
            })
        }
        Err(ReadlineError::Io(e)) => Err(MinusError::from(e)),
        Err(ReadlineError::Errno(_) | ReadlineError::Signal(_)) => todo!(),
        Err(ReadlineError::Interrupted | ReadlineError::Eof | _) => {
            Ok(FetchInputResult::new_empty())
        }
    }
}

pub(crate) fn highlight_matches_args<'a, 'b>(
    line: &'a str,
    query: &'b Regex,
) -> HighlightMatchesArgs<'a, 'b> {
    let stripped_str = ANSI_REGEX.replace_all(line, "");
    let is_match = query.is_match(&stripped_str);
    HighlightMatchesArgs {
        line,
        query,
        is_match,
    }
}

fn highlight_line_matches_ansi(line: &str, query: &regex::Regex) -> String {
    let stripped_str = ANSI_REGEX.replace_all(line, "");

    // if it doesn't match, don't even try. Just return.
    if !query.is_match(&stripped_str) {
        return line.to_string();
    }

    // sum_width is used to calculate the total width of the ansi escapes
    // up to the point in the original string where it is being used
    let mut sum_width = 0;

    // find all ansi escapes in the original string, and map them
    // to a Vec<(usize, &str)> where
    //   .0 == the start index in the STRIPPED string
    //   .1 == the escape sequence itself
    let escapes = ANSI_REGEX
        .find_iter(line)
        .map(|escape| {
            let start = escape.start();
            let as_str = escape.as_str();
            let ret = (start - sum_width, as_str);
            sum_width += as_str.len();
            ret
        })
        .collect::<Vec<_>>();

    // The matches of the term you're looking for, so that you can easily determine where
    // the invert attributes will be placed
    let matches = query
        .find_iter(&stripped_str)
        .flat_map(|c| [c.start(), c.end()])
        .collect::<Vec<_>>();

    // Highlight all the instances of the search term in the stripped string
    // by inverting their background/foreground colors
    let mut inverted = query
        .replace_all(&stripped_str, |caps: &regex::Captures| {
            format!("{}{}{}", *INVERT, &caps[0], *NORMAL)
        })
        .to_string();

    // inserted_escs_len == the total length of the ascii escapes which have been re-inserted
    // into the stripped string at the point where it is being checked.
    let mut inserted_escs_len = 0;
    for esc in escapes {
        let match_count = matches.iter().take_while(|m| **m <= esc.0).count();
        // Find how many invert|normal markers appear before this escape

        // find the number of invert strings and number of uninvert strings that have been
        // inserted up to this point in the string
        let num_invert = match_count / 2;
        let num_normal = match_count - num_invert;

        // calculate the index which this escape should be re-inserted at by adding
        // its position in the stripped string to the total length of the ansi escapes
        // (both highlighting and the ones from the original string).
        // TODO: Add more docs to this
        let mut pos = if match_count % 2 == 1 {
            // INFO: Its safe to unwrap here
            matches.get(match_count).unwrap()
                + NORMAL.len()
                + inserted_escs_len
                + (num_invert * INVERT.len())
                + (num_normal * NORMAL.len())
        } else {
            esc.0 + inserted_escs_len + (num_invert * INVERT.len()) + (num_normal * NORMAL.len())
        };

        if match_count % 2 == 1 {
            pos = pos.saturating_sub(1);
        }

        // insert the escape back in
        inverted.insert_str(pos, esc.1);

        // increment the length of the escapes inserted back in
        inserted_escs_len += esc.1.len();
    }

    inverted
}

pub(crate) struct HighlightMatchesArgs<'a, 'b> {
    line: &'a str,
    query: &'b Regex,
    is_match: bool,
}

impl fmt::Display for HighlightMatchesArgs<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.is_match {
            return f.write_str(self.line);
        }

        if !ANSI_REGEX.is_match(self.line) {
            let mut last = 0;
            for matched in self.query.find_iter(self.line) {
                f.write_str(&self.line[last..matched.start()])?;
                write!(f, "{}{}{}", *INVERT, matched.as_str(), *NORMAL)?;
                last = matched.end();
            }
            return f.write_str(&self.line[last..]);
        }

        f.write_str(&highlight_line_matches_ansi(self.line, self.query))
    }
}

#[cfg(test)]
mod tests {
    #[allow(clippy::trivial_regex)]
    mod highlighting {
        use crate::search::{INVERT, NORMAL, highlight_matches_args};
        use crossterm::style::Attribute;
        use regex::Regex;

        fn highlight_line_matches(line: &str, query: &Regex) -> (String, bool) {
            let h = highlight_matches_args(line, query);
            (h.to_string(), h.is_match)
        }

        // generic escape code
        const ESC: &str = "\x1b[34m";
        const NONE: &str = "\x1b[0m";

        mod consistent {
            use super::*;

            #[test]
            fn test_highlight_matches() {
                let line = "Integer placerat tristique nisl. placerat non mollis, magna orci dolor, placerat at vulputate neque nulla lacinia eros.".to_string();
                let pat = Regex::new(r"\W\w+t\W").unwrap();
                let result = format!(
                    "Integer{inverse} placerat {noinverse}tristique nisl.\
{inverse} placerat {noinverse}non mollis, magna orci dolor,\
{inverse} placerat {noinverse}at vulputate neque nulla lacinia \
eros.",
                    inverse = Attribute::Reverse,
                    noinverse = Attribute::NoReverse
                );

                assert_eq!(highlight_line_matches(&line, &pat).0, result);
            }

            #[test]
            fn no_match() {
                let orig = "no match";
                let res = highlight_line_matches(orig, &Regex::new("test").unwrap());
                assert_eq!(res.0, orig.to_string());
            }

            #[test]
            fn single_match_no_esc() {
                let res = highlight_line_matches("this is a test", &Regex::new(" a ").unwrap());
                assert_eq!(res.0, format!("this is{} a {}test", *INVERT, *NORMAL));
            }

            #[test]
            fn multi_match_no_esc() {
                let res = highlight_line_matches("test another test", &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!("{i}test{n} another {i}test{n}", i = *INVERT, n = *NORMAL)
                );
            }

            // NOTE: esc_pair means a single pair of ESC and NONE

            #[test]
            fn esc_pair_outside_match() {
                let res = highlight_line_matches(
                    &format!("{ESC}color{NONE} and test"),
                    &Regex::new("test").unwrap(),
                );
                assert_eq!(
                    res.0,
                    format!("{}color{} and {}test{}", ESC, NONE, *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_end_in_match() {
                let orig = format!("this {ESC}is a te{NONE}st");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!("this {}is a {}test{}{}", ESC, *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_start_in_match() {
                let orig = format!("this is a te{ESC}st again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!("this is a {}test{}{ESC} again{}", *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_around_match() {
                let orig = format!("this is {ESC}a test again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!("this is {}a {}test{} again{}", ESC, *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_within_match() {
                let orig = format!("this is a t{ESC}es{NONE}t again");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!("this is a {}test{}{ESC}{NONE} again", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn multi_escape_match() {
                let orig = format!("this {ESC}is a te{NONE}st again {ESC}yeah{NONE} test");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap());
                assert_eq!(
                    res.0,
                    format!(
                        "this {e}is a {i}test{n}{nn} again {e}yeah{nn} {i}test{n}",
                        e = ESC,
                        i = *INVERT,
                        n = *NORMAL,
                        nn = NONE
                    )
                );
            }
        }
    }

    mod incremental_preview_header {
        use crate::{
            PagerState,
            search::{SearchMode, SearchOpts, run_incremental_search},
        };
        use regex::Regex;

        /// 20 lines "line00".."line19", 7 rows (6 writable), first line frozen
        fn preview(query: &str, frozen_lines: usize, initial_upper_mark: usize) -> String {
            let mut ps = PagerState::new().unwrap();
            ps.rows = 7;
            ps.frozen_lines = frozen_lines;
            ps.search_state.search_mode = SearchMode::Forward;
            ps.data_source = Box::new(crate::source::InMemorySource::from(
                (0..20).fold(String::new(), |t, i| t + &format!("line{i:02}\n")),
            ));
            ps.reformat_display();
            ps.set_mark(initial_upper_mark);

            let mut so = SearchOpts::from(&ps);
            so.compiled_regex = Some(Regex::new(query).unwrap());
            let mut out = Vec::new();
            run_incremental_search(&mut out, &so, "", |_, _| true).unwrap();
            String::from_utf8(out).unwrap()
        }

        fn rows(out: &str) -> Vec<&str> {
            Regex::new(r"line\d\d")
                .unwrap()
                .find_iter(out)
                .map(|m| m.as_str())
                .collect()
        }

        #[test]
        fn header_stays_while_previewing() {
            // 1 header row + 5 content rows starting at the match
            assert_eq!(
                rows(&preview("line10", 1, 1)),
                ["line00", "line10", "line11", "line12", "line13", "line14"]
            );
        }

        #[test]
        fn no_header_unchanged() {
            assert_eq!(
                rows(&preview("line10", 0, 0)),
                ["line10", "line11", "line12", "line13", "line14", "line15"]
            );
        }

        #[test]
        fn match_inside_header_starts_below_it() {
            assert_eq!(
                rows(&preview("line00", 2, 2)),
                ["line00", "line01", "line02", "line03", "line04", "line05"]
            );
        }

        #[test]
        fn header_stays_when_no_incremental_match() {
            // A query without matches resets the screen to how it looked before searching
            assert_eq!(
                rows(&preview("zzz", 1, 5)),
                ["line00", "line05", "line06", "line07", "line08", "line09"]
            );
        }
    }
}
