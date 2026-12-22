//! Contains types that hold run-time information of the pager.

#![allow(dead_code)]
#[cfg(feature = "search")]
use crate::search::{SearchMode, SearchOpts, next_nth_match};

use crate::{
    LineNumbers, OutputSink,
    error::{MinusError, TermError},
    hooks::Hooks,
    input::{self, HashedEventRegister},
    minus_core::{
        self, CommandQueue,
        utils::{
            LinesRowMap,
            display::{self},
        },
    },
    screen::{self, RowLayout, ScanStats, Screen, format_row_range, scan_lines},
    source::{DataSource, InMemorySource},
    viewport::Viewport,
};
use crossterm::terminal;
use parking_lot::Mutex;
#[cfg(feature = "search")]
use std::collections::BTreeSet;
use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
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
pub(crate) struct HelpState {
    pub(crate) screen: Screen,
    pub(crate) upper_mark: usize,
    pub(crate) left_mark: usize,
    pub(crate) prompt: String,
    pub(crate) follow_output: bool,
    pub(crate) line_numbers: LineNumbers,
    pub(crate) frozen_lines: usize,
    /// The data source the pager had before help was shown; restored on exit
    pub(crate) data_source: Box<dyn DataSource>,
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
    /// The data source: the single storage of the text being paged. Mutation happens only
    /// through the event loop, via [`Command::SetDataSource`](crate::minus_core::commands::Command::SetDataSource).
    pub(crate) data_source: Box<dyn DataSource>,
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
            data_source: Box::new(InMemorySource::new()),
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

        // The default strategy is ProcessQuit: exit the whole application when the pager
        // exits. Not installed in test builds — process::exit would kill the test binary.
        #[cfg(not(test))]
        state.hooks.add_callback(
            crate::hooks::Hook::PostPagerExit,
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

    /// Scan the source from scratch and drop every cached row
    ///
    /// Call this whenever something changes how the whole text is laid out: the terminal size,
    /// line numbers, wrapping, the search term or the data source itself.
    pub(crate) fn reformat_display(&mut self) {
        self.screen.line_count = self.data_source.line_count();
        self.screen.row_count = 0;
        self.screen.max_line_length = 0;
        self.lines_to_row_map = LinesRowMap::new();
        #[cfg(feature = "search")]
        self.search_state.search_idx.clear();

        self.scan(0, 0);
        self.screen.window.invalidate();
        self.screen.header.invalidate();

        #[cfg(feature = "search")]
        {
            self.search_state.search_mark =
                next_nth_match(&self.search_state.search_idx, self.upper_mark, 0).unwrap_or(0);
        }
        self.format_prompt();
    }

    /// Pick up what was appended to the source since the last scan
    ///
    /// Only the lines from the last one on are scanned again (the last line may have been
    /// unterminated and grown), and cached rows are only dropped when they overlap them. A
    /// source that shrank, or one whose line number gutter got wider, needs a full
    /// [`reformat_display`](Self::reformat_display) instead.
    pub(crate) fn refresh_from_source(&mut self) {
        let old_count = self.screen.line_count;
        let new_count = self.data_source.line_count();
        let gutter_changed = self.line_numbers.is_on()
            && minus_core::utils::digits(new_count) != minus_core::utils::digits(old_count);
        if new_count < old_count || gutter_changed {
            self.reformat_display();
            return;
        }

        // The open last line may have grown, so the scan resumes at it
        let (from_line, first_row) = if self.screen.unterminated > 0 {
            (
                old_count.saturating_sub(1),
                self.screen.row_count - self.screen.unterminated,
            )
        } else {
            (old_count, self.screen.row_count)
        };

        self.screen.line_count = new_count;
        self.scan(from_line, first_row);

        if self.screen.window.end() > first_row {
            self.screen.window.invalidate();
        }
        if self.screen.header.end() > first_row {
            self.screen.header.invalidate();
        }
        self.format_prompt();
    }

    /// Scan lines `from_line..` of the source into the row map and the screen's statistics.
    /// `from_row` is the display row `from_line` starts at.
    fn scan(&mut self, from_line: usize, from_row: usize) {
        let layout = RowLayout::new(
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            self.screen.line_count,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        );
        let mut stats = ScanStats {
            row_count: self.screen.row_count,
            max_line_length: self.screen.max_line_length,
            last_line_row: from_row,
            #[cfg(feature = "search")]
            search_idx: std::mem::take(&mut self.search_state.search_idx),
        };
        scan_lines(
            self.data_source.as_ref(),
            &layout,
            from_line,
            from_row,
            &mut self.lines_to_row_map,
            &mut stats,
        );

        self.screen.row_count = stats.row_count;
        self.screen.max_line_length = stats.max_line_length;
        #[cfg(feature = "search")]
        {
            self.search_state.search_idx = stats.search_idx;
        }

        // An open last line is the only one new data can merge into. Remember its rows and
        // content so the diff check can spot appends that don't change the line count.
        let count = self.screen.line_count;
        let open = count > 0 && !self.data_source.last_line_terminated();
        self.screen.unterminated = if open {
            self.screen.row_count - stats.last_line_row
        } else {
            0
        };
        self.screen.tail_line = if open {
            self.data_source.line(count - 1).map(Cow::into_owned)
        } else {
            None
        };
    }

    /// Format the rows `start..end` into the cache unless it already holds them
    ///
    /// Everything that reads rows to draw them calls this first, then reads them back with
    /// [`Screen::row`]. A range inside the sticky header is served from the header's own
    /// cache; any other range gets a window of one extra page on each side so scrolling by
    /// a few rows stays cheap.
    pub(crate) fn ensure_rows(&mut self, start: usize, end: usize) {
        let row_count = self.screen.row_count;
        let range = start..end.min(row_count);
        let frozen = self.frozen_rows();
        let in_header = range.end <= frozen;

        let (cache, wanted) = if in_header {
            (&self.screen.header, 0..frozen)
        } else {
            let page = self.rows.max(1);
            (
                &self.screen.window,
                range.start.saturating_sub(page)..range.end.saturating_add(page).min(row_count),
            )
        };
        if cache.covers(&range) {
            return;
        }

        let layout = RowLayout::new(
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            self.screen.line_count,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        );
        let rows = format_row_range(
            self.data_source.as_ref(),
            &layout,
            &self.lines_to_row_map,
            row_count,
            wanted.clone(),
        );
        let cache = if in_header {
            &mut self.screen.header
        } else {
            &mut self.screen.window
        };
        cache.set(wanted.start, rows);
    }

    /// Every formatted row, for tests that check the layout of the whole text
    #[cfg(test)]
    pub(crate) fn all_rows(&self) -> Vec<String> {
        format_row_range(
            self.data_source.as_ref(),
            &self.row_layout(),
            &self.lines_to_row_map,
            self.screen.row_count,
            0..self.screen.row_count,
        )
    }

    /// Checks whether the data source changed since the last formatting
    ///
    /// This is the diff the dynamic loop runs on every poll: a complete source short-circuits,
    /// a line-count change means new lines, and an open tail is the only thing that can change
    /// without a line-count change (appends merge into it), so its raw content is compared
    /// against the [`Screen::tail_line`] snapshot.
    pub(crate) fn source_changed(&self, src: &dyn DataSource) -> bool {
        if src.is_complete() {
            return false;
        }
        let new_count = src.line_count();
        if new_count != self.screen.line_count {
            return true;
        }
        if self.screen.unterminated > 0 {
            // Terminating the tail leaves its text as it was, so check that as well
            return src.last_line_terminated()
                || src.line(new_count - 1).as_deref() != self.screen.tail_line.as_deref();
        }
        false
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

        // The help screen gets its own complete source; the pager's source is restored on exit
        let mut help_source = InMemorySource::from(help_text);
        help_source.finish();

        let saved = HelpState {
            screen: std::mem::take(&mut self.screen),
            upper_mark: self.upper_mark,
            left_mark: self.left_mark,
            prompt: std::mem::take(&mut self.prompt),
            follow_output: self.follow_output,
            line_numbers: self.line_numbers,
            frozen_lines: self.frozen_lines,
            data_source: std::mem::replace(&mut self.data_source, Box::new(help_source)),
        };

        self.screen = Screen::default();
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
            self.data_source = saved.data_source;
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

    /// How the current text turns into rows
    const fn row_layout(&self) -> RowLayout<'_> {
        RowLayout::new(
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            self.screen.line_count,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        )
    }

    /// The first display row of line `line`, if there is such a line
    pub(crate) fn row_of_line(&self, line: usize) -> Option<usize> {
        self.lines_to_row_map
            .row_of_line(self.data_source.as_ref(), &self.row_layout(), line)
    }

    /// The line that display row `row` belongs to, if there are any lines
    pub(crate) fn line_of_row(&self, row: usize) -> Option<usize> {
        self.lines_to_row_map
            .line_of_row(self.data_source.as_ref(), &self.row_layout(), row)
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
        let frozen = self.row_of_line(self.frozen_lines).unwrap_or(row_count);
        frozen.min(row_count).min(self.rows.saturating_sub(1))
    }

    /// Snapshot of the viewport geometry. All scrolling rules live in [`Viewport`]
    pub(crate) fn viewport(&self) -> Viewport {
        Viewport {
            rows: self.rows,
            frozen: self.frozen_rows(),
            row_count: self.screen.formatted_lines_count(),
            upper_mark: self.upper_mark,
        }
    }

    /// Number of display rows available to scrollable content.
    pub(crate) fn content_rows(&self) -> usize {
        self.viewport().content_rows()
    }

    /// Largest valid upper mark for the current viewport and frozen header.
    pub(crate) fn max_upper_mark(&self) -> usize {
        self.viewport().max_upper_mark()
    }

    /// Whether `upper_mark` has reached the end of the scrollable content.
    pub(crate) fn is_at_eof(&self, upper_mark: usize) -> bool {
        self.viewport().is_at_eof(upper_mark)
    }

    pub(crate) fn selection_from_coordinates(&self, x: u16, y: u16) -> Option<Selection> {
        let absolute_row = self.viewport().absolute_row(usize::from(y))?;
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
        let start_line = self.line_of_row(start.absolute_row)?;
        let end_line = self.line_of_row(end.absolute_row)?;

        let mut selected: Vec<String> = Vec::with_capacity(end_line.saturating_sub(start_line) + 1);
        for line_idx in start_line..=end_line {
            // Only the selected lines are read from the source
            let line = self.data_source.line(line_idx)?;
            let line_len = screen::visible_chars(&line).count();
            let start_col = if line_idx == start_line {
                self.selection_col_in_line(start, line_idx, &line)
                    .min(line_len)
            } else {
                0
            };
            let end_col = if line_idx == end_line {
                self.selection_col_in_line(end, line_idx, &line)
                    .saturating_add(1)
                    .min(line_len)
            } else {
                line_len
            };

            selected.push(
                screen::visible_chars(&line)
                    .skip(start_col)
                    .take(end_col.saturating_sub(start_col))
                    .collect(),
            );
        }

        Some(selected.join("\n"))
    }

    /// The rows `start..end` ready to be written to the terminal, with the selection highlighted
    /// and horizontal scrolling applied. Formats them first if they aren't cached.
    pub(crate) fn render_rows_for_display(
        &mut self,
        start: usize,
        end: usize,
    ) -> Vec<Cow<'_, str>> {
        self.ensure_rows(start, end);
        (start..end)
            .filter_map(|absolute_row| self.render_row_for_display(absolute_row))
            .collect()
    }

    fn render_row_for_display(&self, absolute_row: usize) -> Option<Cow<'_, str>> {
        let raw_row = self.screen.row(absolute_row)?;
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
            LineNumbers::gutter_width(minus_core::utils::digits(self.screen.line_count()))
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

        let Some(line_start_row) = self.row_of_line(line_idx) else {
            return selection.col;
        };
        let row_in_line = selection.absolute_row.saturating_sub(line_start_row);
        let cols_avail = if self.line_numbers.is_on() {
            LineNumbers::wrap_cols(
                self.cols,
                minus_core::utils::digits(self.screen.line_count()),
            )
        } else {
            self.cols
        };
        let preceding_chars = screen::wrapped_row_start_chars(line, cols_avail, row_in_line);

        preceding_chars.saturating_add(selection.col)
    }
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
    use crate::{LineNumbers, source::InMemorySource};
    use std::fmt::Write as _;

    #[test]
    fn frozen_lines_use_logical_lines_and_clamp_to_viewport() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 5;
        ps.data_source = Box::new((0..9).fold(
            InMemorySource::from("abcdefghij\n"),
            |mut text, i| {
                let _ = writeln!(text, "l{i}");
                text
            },
        ));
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
        ps.data_source = Box::new(InMemorySource::from("a\nb\nc\nd\n"));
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
        ps.data_source = Box::new((0..8).fold(InMemorySource::new(), |mut text, i| {
            let _ = writeln!(text, "line {i}");
            text
        }));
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
        ps.data_source = Box::new(InMemorySource::from("abcdefghij\nklmnopqrst\nuvwxyz\n"));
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
        ps.data_source = Box::new(InMemorySource::from("abcdefghi\njklmnop\n"));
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

    fn numbered_source(lines: usize) -> InMemorySource {
        let mut source = InMemorySource::new();
        for i in 0..lines {
            source.append(&format!("line {i}\n"));
        }
        source
    }

    #[test]
    fn window_serves_the_viewport_with_a_margin_and_follows_scrolling() {
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(numbered_source(1000));
        ps.reformat_display();
        assert_eq!(ps.screen.formatted_lines_count(), 1000);
        // Nothing is formatted until it is asked for
        assert_eq!(ps.screen.row(0), None);

        // 10 terminal rows: the 9 viewport rows plus a page of margin below
        ps.ensure_rows(0, 9);
        assert_eq!(ps.screen.row(0), Some("line 0"));
        assert_eq!(ps.screen.row(18), Some("line 18"));
        assert_eq!(ps.screen.row(19), None);

        // Scrolling inside the margin reuses the window as it is
        ps.ensure_rows(5, 14);
        assert_eq!(ps.screen.window.len(), 19);

        // A jump replaces the window instead of growing it
        ps.ensure_rows(500, 509);
        assert_eq!(ps.screen.row(0), None);
        assert_eq!(ps.screen.row(490), Some("line 490"));
        assert_eq!(ps.screen.row(518), Some("line 518"));
        assert_eq!(ps.screen.window.len(), 29);

        // Past the end it is clamped to the rows that exist
        ps.ensure_rows(995, 1005);
        assert_eq!(ps.screen.row(999), Some("line 999"));
        assert_eq!(ps.screen.row(1000), None);
    }

    #[test]
    fn cached_rows_stay_bounded_for_a_huge_source() {
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(numbered_source(100_000));
        ps.reformat_display();
        assert_eq!(ps.screen.formatted_lines_count(), 100_000);

        for mark in [0, 50_000, 99_990, 10, 70_000] {
            ps.upper_mark = mark;
            let rows = ps.render_rows_for_display(mark, mark + 9);
            assert_eq!(rows.len(), 9);
            // viewport plus a page of margin on each side, never more
            assert!(ps.screen.window.len() <= 9 + 2 * ps.rows, "at {mark}");
        }
    }

    #[test]
    fn sticky_header_has_its_own_cache() {
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(numbered_source(1000));
        ps.frozen_lines = 2;
        ps.reformat_display();

        ps.ensure_rows(0, 2);
        ps.ensure_rows(500, 507);
        // Scrolling the content doesn't evict the header
        assert_eq!(ps.screen.row(1), Some("line 1"));
        assert_eq!(ps.screen.row(500), Some("line 500"));
    }

    /// A fresh full scan of the same source, to compare an incrementally refreshed state with
    fn full_rescan(ps: &PagerState, source: &std::sync::Arc<Mutex<InMemorySource>>) -> PagerState {
        let mut fresh = PagerState::new().unwrap();
        fresh.cols = ps.cols;
        fresh.line_numbers = ps.line_numbers;
        fresh.data_source = Box::new(source.clone());
        fresh.reformat_display();
        fresh
    }

    use parking_lot::Mutex;

    #[test]
    fn incremental_refresh_matches_a_full_rescan() {
        // Chunks that end mid-line, merge into the open last line, wrap, and grow the number
        // of digits in the line number gutter (9 -> 10 and 99 -> 100 lines)
        for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
            let source = std::sync::Arc::new(Mutex::new(InMemorySource::new()));
            let mut ps = PagerState::new().unwrap();
            ps.cols = 15;
            ps.line_numbers = line_numbers;
            ps.data_source = Box::new(source.clone());
            ps.reformat_display();

            let mut state = 7_u64;
            for step in 0..300 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let chunk = match state >> 61 {
                    0 => "x".to_string(),
                    1 => "a few words that need wrapping\n".to_string(),
                    2 => "\n".to_string(),
                    3 => format!("tail {step} "),
                    _ => format!("line {step}\n"),
                };
                source.lock().append(&chunk);

                if ps.source_changed(ps.data_source.as_ref()) {
                    ps.refresh_from_source();
                }
                // Read the rows now and then so the window caches have something to drop
                if step % 7 == 0 {
                    ps.ensure_rows(0, 8);
                }

                let fresh = full_rescan(&ps, &source);
                assert_eq!(ps.screen.row_count, fresh.screen.row_count, "step {step}");
                assert_eq!(ps.screen.line_count, fresh.screen.line_count);
                assert_eq!(ps.screen.unterminated, fresh.screen.unterminated);
                assert_eq!(ps.screen.max_line_length, fresh.screen.max_line_length);
                assert_eq!(ps.all_rows(), fresh.all_rows(), "step {step}");
            }
        }
    }

    #[test]
    fn refresh_only_drops_rows_it_changed() {
        let source = std::sync::Arc::new(Mutex::new(numbered_source(1000)));
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source.clone());
        ps.reformat_display();
        ps.ensure_rows(0, 9);

        // New lines far below the cached rows leave them alone
        source.lock().append("new line\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        assert_eq!(ps.screen.formatted_lines_count(), 1001);
        assert_eq!(ps.screen.row(0), Some("line 0"));

        // More whole lines don't touch rows that are already formatted
        ps.ensure_rows(995, 1001);
        source.lock().append("par");
        ps.refresh_from_source();
        assert_eq!(ps.screen.row(995), Some("line 995"));

        // The open last line is the only row that can change, and the window holding it is
        // dropped when it does
        ps.ensure_rows(995, 1002);
        assert_eq!(ps.screen.row(1001), Some("par"));
        source.lock().append("tial\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        assert_eq!(ps.screen.row(995), None);
        ps.ensure_rows(995, 1002);
        assert_eq!(ps.screen.row(1001), Some("partial"));
    }

    #[test]
    fn refresh_falls_back_to_a_full_scan_when_the_source_shrinks() {
        let source = std::sync::Arc::new(Mutex::new(numbered_source(50)));
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source.clone());
        ps.reformat_display();

        source.lock().replace("only\n");
        ps.refresh_from_source();
        assert_eq!(ps.all_rows(), ["only"]);
        assert_eq!(ps.screen.line_count, 1);
    }

    #[test]
    fn source_changed_tracks_appends() {
        use parking_lot::Mutex;
        use std::sync::Arc;

        let mut ps = PagerState::new().unwrap();
        // The shared Arc<Mutex<InMemorySource>> pattern a dynamic feed uses
        let source = Arc::new(Mutex::new(InMemorySource::new()));
        ps.data_source = Box::new(source.clone());

        // Nothing formatted yet: any append is a line-count change
        assert!(!ps.source_changed(ps.data_source.as_ref()));
        source.lock().append("abc\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));

        ps.reformat_display();
        // Idle with a terminated tail: nothing can change without growing the count
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Appending a new line grows the count
        source.lock().append("def");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.reformat_display();
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Appending into the open tail without a newline changes only the tail
        source.lock().append("ghi");
        assert!(ps.source_changed(ps.data_source.as_ref()));

        // Terminating the tail changes it too
        source.lock().append("\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.reformat_display();
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Terminating a tail whose text stays the same is a change too
        source.lock().append("jkl");
        ps.refresh_from_source();
        assert!(!ps.source_changed(ps.data_source.as_ref()));
        source.lock().append("\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        assert_eq!(ps.screen.unterminated, 0);

        // A complete source short-circuits the check
        source.lock().finish();
        assert!(!ps.source_changed(ps.data_source.as_ref()));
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
