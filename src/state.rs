//! Contains types that hold run-time information of the pager.

#![allow(dead_code)]
#[cfg(feature = "search")]
use crate::search::{SearchMode, SearchOpts, next_nth_match};

use crate::{
    LineNumbers, OutputSink,
    error::{MinusError, TermError},
    hooks::{Hook, Hooks},
    input::{self, HashedEventRegister},
    minus_core::{
        self, CommandQueue,
        utils::{
            LinesRowMap,
            display::{self, AppendStyle},
        },
    },
    screen::{self, Screen},
};
use crossterm::terminal;
use parking_lot::Mutex;
#[cfg(feature = "search")]
use std::collections::BTreeSet;
use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
    convert::TryInto,
    sync::{Arc, atomic::AtomicBool},
};

use crate::minus_core::{commands::Command, ev_handler::handle_event};
use crossbeam_channel::Receiver;

#[cfg(feature = "search")]
#[cfg_attr(docsrs, doc(cfg(feature = "search")))]
#[allow(clippy::module_name_repetitions)]
/// Contains information about the current search
pub struct SearchState {
    /// Direction of search
    ///
    /// See [`SearchMode`] for available options
    pub search_mode: SearchMode,
    /// Stores the most recent search term
    pub(crate) search_term: Option<regex::Regex>,
    /// Lines where searches have a match
    /// In order to avoid duplicate entries of lines, we keep it in a [`BTreeSet`]
    pub(crate) search_idx: BTreeSet<usize>,
    /// Index of search item currently in focus
    /// It should be 0 even when no search is in action
    pub(crate) search_mark: usize,
    /// Function to run before running an incremental search.
    ///
    /// If the function returns a `false`, the incremental search is cancelled.
    pub(crate) incremental_search_condition:
        Box<dyn Fn(&SearchOpts) -> bool + Send + Sync + 'static>,
}

#[cfg(feature = "search")]
impl Default for SearchState {
    fn default() -> Self {
        let incremental_search_condition = Box::new(|so: &SearchOpts| {
            so.string.len() > 1
                && so
                    .incremental_search_options
                    .as_ref()
                    .unwrap()
                    .screen
                    .line_count()
                    <= 5000
        });
        Self {
            search_mode: SearchMode::Unknown,
            search_term: None,
            search_idx: BTreeSet::new(),
            search_mark: 0,
            incremental_search_condition,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Selection {
    pub absolute_row: usize,
    pub col: usize,
}

/// Holds all information and configuration about the pager during
/// its run time.
///
/// This type is exposed so that end-applications can implement the
/// [`InputClassifier`](input::InputClassifier) trait which requires the `PagerState` to be passed
/// as a parameter
///
/// Various fields are made public so that their values can be accessed while implementing the
/// trait.
#[derive(Clone, Debug)]
pub(crate) struct HelpState {
    pub(crate) screen: Screen,
    pub(crate) upper_mark: usize,
    pub(crate) left_mark: usize,
    pub(crate) prompt: String,
    pub(crate) follow_output: bool,
    pub(crate) line_numbers: LineNumbers,
    pub(crate) frozen_lines: usize,
}
#[allow(clippy::module_name_repetitions)]
pub struct PagerState {
    /// Configuration for line numbers. See [`LineNumbers`]
    pub line_numbers: LineNumbers,
    /// Any message to display to the user at the prompt
    /// The first element contains the actual message, while the second element tells
    /// whether the message has changed since the last display.
    pub message: Option<String>,
    /// The upper bound of scrolling.
    ///
    /// This is useful for keeping track of the range of lines which are currently being displayed on
    /// the terminal.
    /// When `rows - 1` is added to the `upper_mark`, it gives the lower bound of scroll.
    ///
    /// For example if there are 10 rows is a terminal and the data to display has 50 lines in it
    /// If the `upper_mark` is 15, then the first row of the terminal is the 16th line of the data
    /// and last row is the 24th line of the data.
    pub upper_mark: usize,
    /// The left mark of scrolling
    ///
    /// When this is `> 0`, this amount of text will be truncated from the left side
    pub left_mark: usize,
    /// Number of logical lines at the top of the buffer that stay fixed (sticky)
    /// while the remaining content scrolls beneath them.
    ///
    /// A wrapped logical line is frozen as a whole, so all of its display rows stay
    /// in the header. The effective header is capped at `rows - 1` (the terminal
    /// height excluding the prompt row).
    ///
    /// A value of `0` disables the sticky header and keeps the default behaviour.
    pub frozen_lines: usize,
    /// Direction of search
    ///
    /// See [`SearchMode`] for available options
    ///
    /// **WARNING: This item has been deprecated in favour of [`SearchState::search_mode`] availlable
    /// by the [`PagerState::search_state`] field. Any new code should prefer using it instead of this one.**
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, cfg(feature = "search"))]
    pub search_mode: SearchMode,
    /// Available rows in the terminal
    pub rows: usize,
    /// Available columns in the terminal
    pub cols: usize,
    /// This variable helps in scrolling more than one line at a time
    /// It keeps track of all the numbers that have been entered by the user
    /// until any of `j`, `k`, `G`, `Up` or `Down` is pressed
    pub prefix_num: String,
    /// Describes whether minus is running and in which mode
    pub running: &'static Mutex<crate::RunMode>,
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, cfg(feature = "search"))]
    pub search_state: SearchState,
    pub screen: Screen,
    pub selection: Option<Selection>,
    /// The prompt displayed at the bottom wrapped to available terminal width
    pub(crate) prompt: String,
    /// The input classifier to be called when a input is detected
    pub(crate) input_classifier: Box<dyn input::InputClassifier + Sync + Send>,
    /// Functions to run when the pager quits
    pub(crate) exit_callbacks: Vec<Box<dyn FnMut() + Send + Sync + 'static>>,
    /// Callbacks for hooks
    pub(crate) hooks: Hooks,
    /// The prompt that should be displayed to the user, formatted with the
    /// current search index and number of matches (if the search feature is enabled),
    /// and the current numbers inputted to scroll
    pub(crate) displayed_prompt: String,
    /// Whether to show the prompt on the screen
    pub(crate) show_prompt: bool,
    /// Do we want to page if there is no overflow
    #[cfg(feature = "static_output")]
    pub(crate) run_no_overflow: bool,
    pub(crate) lines_to_row_map: LinesRowMap,
    /// Value for follow mode.
    /// See [`follow_output`](crate::pager::Pager::follow_output) for more info on follow mode.
    pub(crate) follow_output: bool,
    pub(crate) selection_anchor: Option<Selection>,
    /// Saved state while help screen is active.
    pub(crate) help_state: Option<HelpState>,
    /// The output sink configured for the pager.
    pub output_sink: Arc<Mutex<Box<dyn OutputSink>>>,
}

impl PagerState {
    pub(crate) fn new() -> Result<Self, TermError> {
        #[cfg(not(test))]
        let default_sink: Box<dyn OutputSink> = Box::new(std::io::stdout());
        #[cfg(test)]
        let default_sink: Box<dyn OutputSink> = Box::new(Vec::new());

        let output_sink = Arc::new(Mutex::new(default_sink));
        let is_tty = output_sink.lock().is_tty();

        let (cols, rows) = if cfg!(test) {
            // In tests, set  number of columns to 80 and rows to 10
            (80, 10)
        } else if is_tty {
            // If a proper terminal is present, get size and set it
            let size = terminal::size()?;
            (size.0 as usize, size.1 as usize)
        } else {
            // For other cases beyond control
            (1, 1)
        };

        let prompt = std::env::current_exe()
            .unwrap_or_else(|_| std::path::PathBuf::from("minus"))
            .file_name()
            .map_or_else(
                || std::ffi::OsString::from("minus"),
                std::ffi::OsStr::to_os_string,
            )
            .into_string()
            .unwrap_or_else(|_| String::from("minus"));

        let mut state = Self {
            line_numbers: LineNumbers::Disabled,
            upper_mark: 0,
            prompt,
            running: &minus_core::RUNMODE,
            left_mark: 0,
            frozen_lines: 0,
            input_classifier: Box::<HashedEventRegister<RandomState>>::default(),
            exit_callbacks: Vec::with_capacity(5),
            hooks: Hooks::new(),
            message: None,
            screen: Screen::default(),
            selection: None,
            displayed_prompt: String::new(),
            show_prompt: true,
            #[cfg(feature = "static_output")]
            run_no_overflow: false,
            #[cfg(feature = "search")]
            search_mode: SearchMode::default(),
            #[cfg(feature = "search")]
            search_state: SearchState::default(),
            // Just to be safe in tests, keep at 1x1 size
            cols,
            rows,
            prefix_num: String::new(),
            lines_to_row_map: LinesRowMap::new(),
            follow_output: false,
            selection_anchor: None,
            help_state: None,
            output_sink,
        };

        state.hooks.add_callback(
            Hook::PostPagerExit,
            1,
            Box::new(|_| {
                std::process::exit(0);
            }),
        );

        state.format_prompt();
        Ok(state)
    }

    /// Generate the initial [`PagerState`]
    ///
    /// [`init_core`](crate::minus_core::init::init_core) calls this functions for creating the
    /// `PagerState`.
    ///
    /// This function creates a default [`PagerState`] and fetches all events present in the receiver
    /// to create the initial state. This is done before starting the pager so that
    /// the optimizationss can be applied.
    ///
    /// # Errors
    /// This function will return an error if it could not create the default [`PagerState`] or fails
    /// to process the events
    pub(crate) fn generate_initial_state(rx: &Receiver<Command>) -> Result<Self, MinusError> {
        let mut ps = Self::new()?;
        let mut command_queue = CommandQueue::new_zero();
        rx.try_iter().for_each(|ev| {
            handle_event(
                ev,
                &mut ps,
                &mut command_queue,
                &Arc::new(AtomicBool::new(false)),
            );
        });
        Ok(ps)
    }

    pub(crate) fn reformat_display(&mut self) {
        let format_result = screen::format_lines_into(
            &mut self.screen.formatted_lines,
            &self.screen.orig_text,
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        );

        #[cfg(feature = "search")]
        {
            self.search_state.search_idx = format_result.append_search_idx;
            self.search_state.search_mark =
                next_nth_match(&self.search_state.search_idx, self.upper_mark, 0).unwrap_or(0);
        }
        self.lines_to_row_map = format_result.lines_to_row_map;
        self.screen.max_line_length = format_result.max_line_length;

        self.screen.unterminated = format_result.num_unterminated;
        self.format_prompt();
    }

    /// Reformat the inputted prompt to how it should be displayed
    pub(crate) fn format_prompt(&mut self) {
        const PROMPT_SPEC: &str = "\x1b[2;40;37m";
        const SEARCH_SPEC: &str = "\x1b[30;44m";
        const INPUT_SPEC: &str = "\x1b[30;43m";
        const MSG_SPEC: &str = "\x1b[30;1;41m";
        const RESET: &str = "\x1b[0m";
        const FOLLOW_MODE_SPEC: &str = "\x1b[1m";

        // Allocate the string. Add extra space in case for the
        // ANSI escape things if we do have characters typed and search showing
        let mut format_string = String::with_capacity(self.cols + (SEARCH_SPEC.len() * 5) + 4);

        // Get the string that will contain the search index/match indicator
        #[cfg(feature = "search")]
        let mut search_str = String::new();
        #[cfg(feature = "search")]
        if !self.search_state.search_idx.is_empty() {
            search_str.push(' ');
            search_str.push_str(&(self.search_state.search_mark + 1).to_string());
            search_str.push('/');
            search_str.push_str(&self.search_state.search_idx.len().to_string());
            search_str.push(' ');
        }

        // And get the string that will contain the prefix_num
        let mut prefix_str = String::new();
        if !self.prefix_num.is_empty() {
            prefix_str.push(' ');
            prefix_str.push_str(&self.prefix_num);
            prefix_str.push(' ');
        }

        // And lastly, the string that contains the prompt or msg
        let prompt_str = self.message.as_ref().unwrap_or(&self.prompt);

        #[cfg(feature = "search")]
        let search_len = search_str.len();
        #[cfg(not(feature = "search"))]
        let search_len = 0;

        let follow_mode_str: &str = if self.follow_output { "[F]" } else { "" };

        // Calculate how much extra padding in the middle we need between
        // the prompt/message and the indicators on the right
        // NOTE: Count chars of prompt_str as they can be non-ASCII
        let prefix_len = prefix_str.len();
        let indicators_len = search_len + prefix_len + follow_mode_str.len();
        let available_space = self.cols.saturating_sub(indicators_len);
        let extra_space = available_space.saturating_sub(prompt_str.chars().count());

        let byte_idx = prompt_str.char_indices().nth(available_space);

        // The if-case is especially frequent under non-tty conditions
        let dsp_prompt: &str = if extra_space == 0
            && let Some((idx, _)) = byte_idx
        {
            &prompt_str[..idx]
        } else {
            prompt_str
        };

        // push the prompt/msg
        if self.message.is_some() {
            format_string.push_str(MSG_SPEC);
        } else {
            format_string.push_str(PROMPT_SPEC);
        }
        format_string.push_str(dsp_prompt);
        format_string.push_str(&" ".repeat(extra_space));

        // add the prefix_num if it exists
        if prefix_len > 0 {
            format_string.push_str(INPUT_SPEC);
            format_string.push_str(&prefix_str);
        }

        // and add the search indicator stuff if it exists
        #[cfg(feature = "search")]
        if search_len > 0 {
            format_string.push_str(SEARCH_SPEC);
            format_string.push_str(&search_str);
        }

        // add follow-mode indicator
        if !follow_mode_str.is_empty() {
            format_string.push_str(FOLLOW_MODE_SPEC);
            format_string.push_str(follow_mode_str);
        }

        format_string.push_str(RESET);

        self.displayed_prompt = format_string;
    }

    /// Enter help mode, displaying the help table screen.
    pub(crate) fn show_help(&mut self) {
        if self.help_state.is_some() {
            return;
        }
        let help_text = self.input_classifier.format_help().unwrap_or_default();

        let saved = HelpState {
            screen: std::mem::take(&mut self.screen),
            upper_mark: self.upper_mark,
            left_mark: self.left_mark,
            prompt: std::mem::take(&mut self.prompt),
            follow_output: self.follow_output,
            line_numbers: self.line_numbers,
            frozen_lines: self.frozen_lines,
        };

        self.screen = Screen::default();
        self.screen.orig_text = help_text;
        self.screen.line_count = self.screen.orig_text.lines().count();
        self.screen.line_wrapping = false;
        self.upper_mark = 0;
        self.left_mark = 0;
        self.follow_output = false;
        self.line_numbers = LineNumbers::Disabled;
        self.frozen_lines = 0;
        self.prompt = "HELP -- Press q, Enter, or Alt-h to return to pager".to_string();
        self.message = None;
        self.help_state = Some(saved);
        self.reformat_display();
    }

    /// Exit help mode, restoring the original document and scroll position.
    pub(crate) fn exit_help(&mut self) {
        if let Some(saved) = self.help_state.take() {
            self.screen = saved.screen;
            self.upper_mark = saved.upper_mark;
            self.left_mark = saved.left_mark;
            self.prompt = saved.prompt;
            self.follow_output = saved.follow_output;
            self.line_numbers = saved.line_numbers;
            self.frozen_lines = saved.frozen_lines;
            self.message = None;
            self.reformat_display();
        }
    }

    pub(crate) fn run_hooks(&mut self, hook: crate::hooks::Hook) {
        let mut hooks = std::mem::take(&mut self.hooks);
        hooks.run_hooks(hook, self);
        self.hooks = hooks;
    }

    /// Runs the exit callbacks
    pub(crate) fn exit(&mut self) {
        for func in &mut self.exit_callbacks {
            func();
        }
    }

    /// Number of display rows occupied by the frozen sticky header.
    ///
    /// Logical lines are mapped through [`LinesRowMap`] so wrapped frozen lines stay
    /// together, then the result is capped to the terminal height minus the prompt.
    pub(crate) fn frozen_rows(&self) -> usize {
        if self.frozen_lines == 0 {
            return 0;
        }
        let row_count = self.screen.formatted_lines_count();
        let frozen = self
            .lines_to_row_map
            .get(self.frozen_lines)
            .copied()
            .unwrap_or(row_count);
        frozen.min(row_count).min(self.rows.saturating_sub(1))
    }

    /// Number of display rows available to scrollable content.
    pub(crate) fn content_rows(&self) -> usize {
        self.rows
            .saturating_sub(1)
            .saturating_sub(self.frozen_rows())
    }

    /// Largest valid upper mark for the current viewport and frozen header.
    pub(crate) fn max_upper_mark(&self) -> usize {
        let row_count = self.screen.formatted_lines_count();
        let frozen = self.frozen_rows();
        frozen.saturating_add(
            row_count
                .saturating_sub(frozen)
                .saturating_sub(self.content_rows()),
        )
    }

    /// Whether `upper_mark` has reached the end of the scrollable content.
    pub(crate) fn is_at_eof(&self, upper_mark: usize) -> bool {
        let frozen = self.frozen_rows();
        let max_upper = self.max_upper_mark();
        max_upper > frozen && upper_mark >= max_upper
    }

    pub(crate) fn selection_from_coordinates(&self, x: u16, y: u16) -> Option<Selection> {
        let writable_rows = self.rows.saturating_sub(1);
        let row_count = self.screen.formatted_lines_count();
        let y = usize::from(y);

        if row_count == 0 || y >= writable_rows {
            return None;
        }

        let frozen = self.frozen_rows();
        let absolute_row = if y < frozen {
            y
        } else {
            self.upper_mark.saturating_add(y - frozen)
        }
        .min(row_count - 1);
        let mut col = usize::from(x).saturating_sub(self.line_number_padding());
        if !self.screen.line_wrapping {
            col = col.saturating_add(self.left_mark);
        }

        Some(Selection { absolute_row, col })
    }

    pub(crate) const fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
    }

    pub(crate) fn extract_selection(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let lines = self.screen.orig_text.lines().collect::<Vec<_>>();
        let start_line = self.lines_to_row_map.row_to_line(start.absolute_row)?;
        let end_line = self.lines_to_row_map.row_to_line(end.absolute_row)?;

        let mut selected: Vec<String> = Vec::with_capacity(end_line.saturating_sub(start_line) + 1);
        for line_idx in start_line..=end_line {
            let line = *lines.get(line_idx)?;
            let line_len = visible_chars(line).count();
            let start_col = if line_idx == start_line {
                self.selection_col_in_line(start, line_idx, line)
                    .min(line_len)
            } else {
                0
            };
            let end_col = if line_idx == end_line {
                self.selection_col_in_line(end, line_idx, line)
                    .saturating_add(1)
                    .min(line_len)
            } else {
                line_len
            };

            selected.push(
                visible_chars(line)
                    .skip(start_col)
                    .take(end_col.saturating_sub(start_col))
                    .collect(),
            );
        }

        Some(selected.join("\n"))
    }

    pub(crate) fn render_rows_for_display(&self, start: usize, end: usize) -> Vec<Cow<'_, str>> {
        (start..end)
            .filter_map(|absolute_row| self.render_row_for_display(absolute_row))
            .collect()
    }

    fn render_row_for_display(&self, absolute_row: usize) -> Option<Cow<'_, str>> {
        let raw_row = self.screen.formatted_lines.get(absolute_row)?;
        let Some((start_col, end_col)) = self.selection_bounds_for_row(absolute_row) else {
            return Some(if self.screen.line_wrapping {
                raw_row.into()
            } else {
                self.crop_row_for_horizontal_scroll(raw_row)
            });
        };

        let prefix_width = self.line_number_padding();
        if self.screen.line_wrapping {
            return Some(highlight_visible_range(
                Cow::Borrowed(raw_row),
                prefix_width.saturating_add(start_col),
                prefix_width.saturating_add(end_col),
            ));
        }

        let row = self.crop_row_for_horizontal_scroll(raw_row);
        let visible_start = start_col.saturating_sub(self.left_mark);
        let visible_end = end_col.saturating_sub(self.left_mark);
        Some(highlight_visible_range(
            row,
            prefix_width.saturating_add(visible_start),
            prefix_width.saturating_add(visible_end),
        ))
    }

    fn crop_row_for_horizontal_scroll<'a>(&self, row: &'a str) -> Cow<'a, str> {
        let (first_end, second_start, second_end) = display::get_horizontal_scroll_bounds(
            row,
            self.cols,
            self.left_mark,
            self.line_numbers.is_on(),
            self.screen.line_count(),
        );

        if self.left_mark < row.len() {
            if self.line_numbers.is_on() {
                format!("{}{}", &row[..first_end], &row[second_start..second_end]).into()
            } else {
                row[second_start..second_end].into()
            }
        } else {
            Cow::Borrowed("")
        }
    }

    const fn line_number_padding(&self) -> usize {
        if self.line_numbers.is_on() {
            minus_core::utils::digits(self.screen.line_count()) + LineNumbers::EXTRA_PADDING + 2
        } else {
            0
        }
    }

    fn selection_bounds_for_row(&self, absolute_row: usize) -> Option<(usize, usize)> {
        let (start, end) = self.normalized_selection()?;

        if absolute_row < start.absolute_row || absolute_row > end.absolute_row {
            return None;
        }

        let start_col = if absolute_row == start.absolute_row {
            start.col
        } else {
            0
        };
        let end_col = if absolute_row == end.absolute_row {
            end.col.saturating_add(1)
        } else {
            usize::MAX
        };
        Some((start_col, end_col))
    }

    fn normalized_selection(&self) -> Option<(Selection, Selection)> {
        let s_start = self.selection_anchor?;
        let s_end = self.selection?;

        Some(
            if s_start.absolute_row > s_end.absolute_row
                || (s_start.absolute_row == s_end.absolute_row && s_start.col > s_end.col)
            {
                (s_end, s_start)
            } else {
                (s_start, s_end)
            },
        )
    }

    fn selection_col_in_line(&self, selection: Selection, line_idx: usize, line: &str) -> usize {
        if !self.screen.line_wrapping {
            return selection.col;
        }

        let Some(&line_start_row) = self.lines_to_row_map.get(line_idx) else {
            return selection.col;
        };
        let row_in_line = selection.absolute_row.saturating_sub(line_start_row);
        let cols_avail = self.wrapped_cols_available();
        let wrapped_rows = textwrap::wrap(line, cols_avail.max(1));
        let preceding_chars = match wrapped_rows.get(row_in_line) {
            // Borrowed rows are slices of `line`; their offset skips dropped break whitespace.
            Some(Cow::Borrowed(row)) => {
                visible_chars(&line[..row.as_ptr() as usize - line.as_ptr() as usize]).count()
            }
            // shortcut: owned rows (inserted hyphens) can't be located, so sum visible lengths
            _ => wrapped_rows
                .iter()
                .take(row_in_line)
                .map(|row| visible_chars(row).count())
                .sum(),
        };

        preceding_chars.saturating_add(selection.col)
    }

    const fn wrapped_cols_available(&self) -> usize {
        if self.line_numbers.is_on() {
            let padding = minus_core::utils::digits(self.screen.line_count())
                + LineNumbers::EXTRA_PADDING
                + 1;
            self.cols.saturating_sub(padding + 2)
        } else {
            self.cols
        }
    }

    pub(crate) fn append_str(&mut self, text: &str) -> AppendStyle {
        let old_lc = self.screen.line_count();
        let old_lc_dgts = minus_core::utils::digits(old_lc);
        let mut append_result = self.screen.push_screen_buf(
            text,
            self.line_numbers,
            self.cols.try_into().unwrap(),
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        );
        let new_lc = self.screen.line_count();
        let new_lc_dgts = minus_core::utils::digits(new_lc);
        #[cfg(feature = "search")]
        {
            let mut append_search_idx = append_result.append_search_idx;
            self.search_state.search_idx.append(&mut append_search_idx);
        }
        self.lines_to_row_map.append(
            &mut append_result.lines_to_row_map,
            append_result.clean_append,
        );

        if self.line_numbers.is_on() && (new_lc_dgts != old_lc_dgts && old_lc_dgts != 0) {
            self.reformat_display();
            return AppendStyle::FullRedraw;
        }

        let total_rows = self.screen.formatted_lines_count();
        AppendStyle::PartialUpdate((total_rows - append_result.rows_formatted, total_rows))
    }
}

/// Iterate over the characters of `line` that are shown on screen, skipping `\x1b[...` escapes.
fn visible_chars(line: &str) -> impl Iterator<Item = char> + '_ {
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

fn highlight_visible_range(line: Cow<str>, start: usize, end: usize) -> Cow<str> {
    const REVERSE: &str = "\x1b[7m";
    const RESET: &str = "\x1b[27m";

    if start >= end {
        return line;
    }

    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + REVERSE.len() + RESET.len());
    let mut byte_idx = 0;
    let mut visible_idx = 0;
    let mut highlighted = false;

    while byte_idx < bytes.len() {
        if bytes[byte_idx] == b'\x1b' && bytes.get(byte_idx + 1) == Some(&b'[') {
            let esc_start = byte_idx;
            byte_idx += 2;
            while byte_idx < bytes.len() {
                let byte = bytes[byte_idx];
                byte_idx += 1;
                if (0x40..=0x7e).contains(&byte) {
                    break;
                }
            }
            out.push_str(&line[esc_start..byte_idx]);
            continue;
        }

        if !highlighted && visible_idx == start {
            out.push_str(REVERSE);
            highlighted = true;
        }
        if highlighted && visible_idx == end {
            out.push_str(RESET);
            highlighted = false;
        }

        let ch = line[byte_idx..].chars().next().unwrap();
        out.push(ch);
        visible_idx += 1;
        byte_idx += ch.len_utf8();
    }

    if highlighted {
        out.push_str(RESET);
    }

    out.into()
}

#[cfg(test)]
mod tests {
    use super::{PagerState, Selection};
    use crate::LineNumbers;
    use std::fmt::Write as _;

    #[test]
    fn frozen_lines_use_logical_lines_and_clamp_to_viewport() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 5;
        ps.screen.orig_text = (0..9).fold("abcdefghij\n".to_string(), |mut text, i| {
            let _ = writeln!(text, "l{i}");
            text
        });
        ps.reformat_display();
        ps.frozen_lines = 1;

        // The first logical line wraps into two display rows and stays whole.
        assert_eq!(ps.frozen_rows(), 2);
        assert_eq!(ps.content_rows(), 7);
        assert_eq!(ps.max_upper_mark(), 4);

        ps.upper_mark = 4;
        // Rows inside the frozen header map to themselves.
        assert_eq!(
            ps.selection_from_coordinates(0, 1),
            Some(Selection {
                absolute_row: 1,
                col: 0,
            })
        );
        // Content rows are offset by the frozen header.
        assert_eq!(
            ps.selection_from_coordinates(0, 2),
            Some(Selection {
                absolute_row: 4,
                col: 0,
            })
        );
        assert_eq!(
            ps.selection_from_coordinates(0, 8),
            Some(Selection {
                absolute_row: 10,
                col: 0,
            })
        );
        assert_eq!(ps.selection_from_coordinates(0, 9), None);

        // The frozen header is capped to rows - 1 even when more lines are requested.
        ps.rows = 5;
        ps.frozen_lines = 100;
        assert_eq!(ps.frozen_rows(), 4);
        assert_eq!(ps.content_rows(), 0);
    }

    #[test]
    fn show_help_saves_and_restores_frozen_lines() {
        let mut ps = PagerState::new().unwrap();
        ps.screen.orig_text = "a\nb\nc\nd\n".to_string();
        ps.reformat_display();
        ps.frozen_lines = 2;

        ps.show_help();
        assert_eq!(ps.frozen_lines, 0);
        assert_eq!(ps.frozen_rows(), 0);

        ps.exit_help();
        assert_eq!(ps.frozen_lines, 2);
        assert_eq!(ps.frozen_rows(), 2);
    }

    #[test]
    fn eof_detection_accounts_for_frozen_rows() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..8).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "line {i}");
            text
        });
        ps.reformat_display();
        ps.frozen_lines = 2;

        // content rows = 2, max upper mark = 2 + (8 - 2 - 2) = 6
        assert!(!ps.is_at_eof(5));
        assert!(ps.is_at_eof(6));

        ps.frozen_lines = 0;
        // content rows = 4, max upper mark = 8 - 4 = 4
        assert!(!ps.is_at_eof(3));
        assert!(ps.is_at_eof(4));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn extract_selection_uses_logical_text_coordinates() {
        let mut ps = PagerState::new().unwrap();
        ps.line_numbers = LineNumbers::Enabled;
        ps.screen.line_wrapping = false;
        ps.left_mark = 3;
        ps.screen.orig_text = "abcdefghij\nklmnopqrst\nuvwxyz\n".to_string();
        ps.reformat_display();

        let padding = ps.line_number_padding() as u16;
        ps.selection_anchor = ps.selection_from_coordinates(padding + 1, 0);
        ps.selection = ps.selection_from_coordinates(padding + 1, 2);

        assert_eq!(
            ps.extract_selection().as_deref(),
            Some("efghij\nklmnopqrst\nuvwxy")
        );
    }

    #[test]
    fn extract_selection_across_wrapped_rows() {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 6;
        ps.screen.orig_text = "abcdefghi\njklmnop\n".to_string();
        ps.reformat_display();
        ps.selection_anchor = Some(Selection {
            absolute_row: 0,
            col: 2,
        });
        ps.selection = Some(Selection {
            absolute_row: 2,
            col: 3,
        });

        assert_eq!(ps.extract_selection().as_deref(), Some("cdefghi\njklm"));
    }

    #[test]
    fn format_prompt_truncates_long_message_to_available_width() {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 20;
        let long_msg = "Help: q:quit | j/k:scroll | Space:page";
        ps.message = Some(long_msg.to_string());
        ps.format_prompt();

        // Should truncate message to fit 20 cols
        assert!(ps.displayed_prompt.contains(&long_msg[..20]));

        // With follow mode [F] (3 chars), prompt should truncate to 17 chars
        ps.follow_output = true;
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains(&long_msg[..17]));
        assert!(ps.displayed_prompt.contains("[F]"));
    }
}
