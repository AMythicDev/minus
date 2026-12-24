//! Contains types that hold run-time information of the pager.

#[cfg(feature = "search")]
use crate::{
    minus_core::commands::IncrementalSearchCondition,
    search::{SearchMode, SearchOpts},
};

#[cfg(feature = "search")]
use crate::scan::SEARCH_SPINNER;
use crate::{
    LineNumbers, OutputSink,
    cursor::ViewCursor,
    error::{MinusError, TermError},
    hooks::Hooks,
    input::HashedEventRegister,
    minus_core::{
        self, CommandQueue,
        utils::display::{self},
    },
    scan::{ScanCtx, ScanJob},
    screen::{RowLayout, Screen, rows_from},
    source::{DataSource, InMemorySource},
};
use crossterm::terminal;
use parking_lot::Mutex;
#[cfg(feature = "search")]
use std::fmt::Write as _;
use std::{
    borrow::Cow,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use crate::minus_core::{
    commands::{Command, IoCommand},
    ev_handler::handle_event,
};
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
    /// The rows where the search term matches, as far as the scan has got, sorted. Each is the
    /// position the view has to be at to show that row at the top.
    pub(crate) search_idx: Vec<ViewCursor>,
    /// How many matches are kept, [`MAX_MATCHES`] unless a test wants fewer
    pub(crate) max_matches: usize,
    /// Whether the scan stopped keeping matches at `max_matches`
    pub(crate) matches_capped: bool,
    /// The match the view last jumped to
    pub(crate) current_match: Option<ViewCursor>,
    /// Its number among the matches, once the scan has found them all
    pub(crate) current_index: Option<usize>,
    /// Function to run before running an incremental search.
    ///
    /// If the function returns a `false`, the incremental search is cancelled.
    pub(crate) incremental_search_condition: IncrementalSearchCondition,
}

#[cfg(feature = "search")]
impl Default for SearchState {
    fn default() -> Self {
        let incremental_search_condition = Box::new(|so: &SearchOpts, line: &str| {
            line.len() > 1
                // TODO: Do perf tests after [pr:#159] and check if this can be lifted off
                && so
                    .incremental_search_options
                    .as_ref()
                    .unwrap()
                    .source
                    .line_count()
                    <= 5000
        });
        Self {
            search_mode: SearchMode::Unknown,
            search_term: None,
            search_idx: Vec::new(),
            max_matches: MAX_MATCHES,
            matches_capped: false,
            current_match: None,
            current_index: None,
            incremental_search_condition,
        }
    }
}

/// One end of a mouse selection: a row of the text and a column in it
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Selection {
    pub cursor: ViewCursor,
    pub col: usize,
}

/// Most search matches that are kept, so a pattern that matches everything in a huge text
/// can't use memory in proportion to it: 16 MB at 16 bytes a match
#[cfg(feature = "search")]
pub(crate) const MAX_MATCHES: usize = 1_000_000;

/// What the pager saves while the help screen is shown, to put back when it is closed
pub(crate) struct HelpState {
    pub(crate) screen: Screen,
    pub(crate) view: ViewCursor,
    pub(crate) left_mark: usize,
    pub(crate) prompt: String,
    pub(crate) follow_output: bool,
    pub(crate) line_numbers: LineNumbers,
    pub(crate) frozen_lines: usize,
    /// The data source the pager had before help was shown; restored on exit
    pub(crate) data_source: Box<dyn DataSource>,
}
/// Holds all information and configuration about the pager during
/// its run time.
#[allow(clippy::module_name_repetitions, clippy::struct_excessive_bools)]
pub struct PagerState {
    /// Configuration for line numbers. See [`LineNumbers`]
    pub line_numbers: LineNumbers,
    /// Any message to display to the user at the prompt
    /// The first element contains the actual message, while the second element tells
    /// whether the message has changed since the last display.
    pub message: Option<String>,
    /// Where the view is: the first row on screen is row `view.row` of line `view.line`
    /// (both counted from 0), right below the sticky header if there is one.
    ///
    /// It is a line and not a display row, because the display row of a line depends on how
    /// every line before it wraps and is only known after reading them all. A line is known
    /// at once. Move it with [`InputEvent::Scroll`](crate::input::InputEvent::Scroll),
    /// [`GoToLine`](crate::input::InputEvent::GoToLine) and
    /// [`GoToEnd`](crate::input::InputEvent::GoToEnd).
    pub view: ViewCursor,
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
    /// through the event loop, via [`Command::SetDataSource`].
    pub(crate) data_source: Box<dyn DataSource>,
    pub selection: Option<Selection>,
    /// The prompt displayed at the bottom wrapped to available terminal width
    pub(crate) prompt: String,
    /// Callbacks to run when inputs from user are received
    pub(crate) input_register: HashedEventRegister,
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
    /// The scan in progress, if any
    pub(crate) scan_job: Option<ScanJob>,
    /// Value for follow mode.
    /// See [`follow_output`](crate::pager::Pager::follow_output) for more info on follow mode.
    pub(crate) follow_output: bool,
    pub(crate) selection_anchor: Option<Selection>,
    /// Saved state while help screen is active.
    pub(crate) help_state: Option<HelpState>,
    /// Images that the text refers to with placeholders
    #[cfg(feature = "kitty_graphics")]
    pub(crate) images: Vec<crate::kitty::Image>,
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
            view: ViewCursor::TOP,
            prompt,
            running: &minus_core::RUNMODE,
            left_mark: 0,
            frozen_lines: 0,
            input_register: HashedEventRegister::default(),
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
            #[cfg(feature = "search")]
            search_state: SearchState::default(),
            // Just to be safe in tests, keep at 1x1 size
            cols,
            rows,
            prefix_num: String::new(),
            scan_job: None,
            follow_output: false,
            selection_anchor: None,
            help_state: None,
            #[cfg(feature = "kitty_graphics")]
            images: Vec::new(),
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

    /// Scan the whole source and wait for it
    ///
    /// Call this whenever something changes how the text is laid out: the terminal size, line
    /// numbers, wrapping, the search term or the data source itself. The dynamic event loop
    /// uses [`begin_rescan`](Self::begin_rescan) instead so the pager stays responsive.
    pub(crate) fn reformat_display(&mut self) {
        self.begin_rescan();
        self.finish_scan();
    }

    /// Run the scan in progress to its end
    pub(crate) fn finish_scan(&mut self) {
        self.step_scan(None, &mut CommandQueue::new_zero());
    }

    /// Something changed how the text is laid out: rescan it and redraw the display
    pub(crate) fn relayout(&mut self, command_queue: &mut CommandQueue) {
        self.begin_rescan();
        command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
    }

    /// Whether anything needs the whole text to be read
    ///
    /// With wrapping on and no search term nothing does: every row is drawn straight from the
    /// source, so there is no scan at all.
    const fn needs_scan(&self) -> bool {
        #[cfg(feature = "search")]
        if self.search_state.search_term.is_some() {
            return true;
        }
        !self.screen.line_wrapping
    }

    /// Remember the end of the source as it is now, to see later what changed
    fn snapshot_source(&mut self) {
        let count = self.data_source.line_count();
        self.screen.line_count = count;
        let open = count > 0 && !self.data_source.last_line_terminated();
        self.screen.tail_line = if open {
            self.data_source.line(count - 1)
        } else {
            None
        };
    }

    /// Start scanning the source from scratch
    ///
    /// Nothing is scanned yet: [`step_scan`](Self::step_scan) does the work in slices. The
    /// view doesn't move, as it doesn't depend on the scan.
    pub(crate) fn begin_rescan(&mut self) {
        self.snapshot_source();
        self.screen.max_line_length = 0;
        #[cfg(feature = "search")]
        {
            self.search_state.search_idx.clear();
            self.search_state.matches_capped = false;
            self.search_state.current_match = None;
            self.search_state.current_index = None;
        }
        let count = self.screen.line_count;
        self.scan_job = None;
        if self.needs_scan() && count > 0 {
            // Start at the view's line, so what is after it is found first
            let start = self.view.line.min(count - 1);
            // The lines before the view come last, and the view's own line is read once more
            // as a match can be on a row of it above the view
            #[cfg_attr(not(feature = "search"), allow(unused_mut))]
            let mut job = ScanJob::new(start..count, Some(0..start + 1), count);
            #[cfg(feature = "search")]
            {
                job.search.searching = self.search_state.search_term.is_some();
            }
            self.scan_job = Some(job);
        }
        self.format_prompt();
    }

    /// Like [`begin_rescan`](Self::begin_rescan), and move to the first match of the search
    /// term at or after the view once it is found
    #[cfg(feature = "search")]
    pub(crate) fn begin_search_rescan(&mut self) {
        self.begin_rescan();
        if let Some(job) = &mut self.scan_job {
            job.search.jump = true;
        }
    }

    /// Pick up what was appended to the source since the last scan
    ///
    /// Only the lines from the last one on are scanned again (the last line may have been
    /// unterminated and grown). A source that shrank, or one whose line number gutter got
    /// wider while a search is on (the rows wrap differently), needs a full rescan instead.
    /// Like [`begin_rescan`](Self::begin_rescan) this only starts the job.
    #[cfg(any(feature = "dynamic_output", test))]
    pub(crate) fn refresh_from_source(&mut self) {
        let old_count = self.screen.line_count;
        let new_count = self.data_source.line_count();
        // The rows are only looked at while searching, and their width depends on the gutter
        #[cfg(feature = "search")]
        let gutter_changed = self.line_numbers.is_on()
            && self.search_state.search_term.is_some()
            && minus_core::utils::digits(new_count) != minus_core::utils::digits(old_count);
        #[cfg(not(feature = "search"))]
        let gutter_changed = false;
        if new_count < old_count || gutter_changed {
            self.begin_rescan();
            return;
        }

        // The open last line may have grown, so the scan resumes at it
        let resume = if self.screen.tail_line.is_some() {
            old_count.saturating_sub(1)
        } else {
            old_count
        };
        self.snapshot_source();
        if !self.needs_scan() {
            return;
        }
        #[cfg(feature = "search")]
        {
            let idx = &mut self.search_state.search_idx;
            idx.truncate(idx.partition_point(|at| at.line < resume));
        }
        self.scan_job = Some(ScanJob::new(resume..new_count, None, new_count));
        self.format_prompt();
    }

    /// Whether the source growing from `old_count` lines can change what is on screen
    ///
    /// It can if the page reaches the old last line (which may have grown or been completed),
    /// or if the width of the line numbers changed. A page holds at most one line per row, so
    /// one that ends before the old last line can't.
    #[cfg(any(feature = "dynamic_output", test))]
    pub(crate) fn growth_is_on_screen(&self, old_count: usize) -> bool {
        let digits = minus_core::utils::digits;
        let gutter =
            self.line_numbers.is_on() && digits(self.data_source.line_count()) != digits(old_count);
        gutter || self.view.line + self.content_rows() >= old_count
    }

    /// Scan for up to `budget` (everything when `None`) and queue the redraws that are due
    ///
    /// Returns whether the job is finished.
    pub(crate) fn step_scan(
        &mut self,
        budget: Option<Duration>,
        command_queue: &mut CommandQueue,
    ) -> bool {
        let Some(mut job) = self.scan_job.take() else {
            return true;
        };
        let mut ctx = ScanCtx {
            source: self.data_source.as_ref(),
            line_numbers: self.line_numbers,
            cols: self.cols,
            #[cfg(feature = "search")]
            view: self.view,
            screen: &mut self.screen,
            #[cfg(feature = "search")]
            search: &mut self.search_state,
        };
        let (done, jump) = job.step(&mut ctx, budget, command_queue);
        self.view = jump.unwrap_or(self.view);
        self.scan_job = (!done).then_some(job);
        self.format_prompt();
        done
    }

    /// Checks whether the data source changed since the last scan
    ///
    /// This is the diff the dynamic loop runs on every poll: a complete source short-circuits,
    /// a line-count change means new lines, and an open tail is the only thing that can change
    /// without a line-count change (appends merge into it), so its raw content is compared
    /// against the [`Screen::tail_line`] snapshot.
    #[cfg(any(feature = "dynamic_output", test))]
    pub(crate) fn source_changed(&self, src: &dyn DataSource) -> bool {
        if src.is_complete() {
            return false;
        }
        let new_count = src.line_count();
        if new_count != self.screen.line_count {
            return true;
        }
        if self.screen.tail_line.is_some() {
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
        if let Some(job) = self.scan_job.as_ref().filter(|job| job.search.searching) {
            // The matches are not all known until the scan is done: show that it is looking
            // and then the result, instead of numbers that would change
            let frame = SEARCH_SPINNER[job.search.ticks % SEARCH_SPINNER.len()];
            write!(search_str, " searching {frame} ").unwrap();
        } else if !self.search_state.search_idx.is_empty() {
            let at = self
                .search_state
                .current_index
                .map_or_else(|| "?".to_string(), |at| (at + 1).to_string());
            let total = if self.search_state.matches_capped {
                format!("{}+", self.search_state.max_matches)
            } else {
                self.search_state.search_idx.len().to_string()
            };
            write!(search_str, " {at}/{total} ").unwrap();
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
        let help_text = self.input_register.format_help();

        // The help screen gets its own complete source; the pager's source is restored on exit
        let help_source = InMemorySource::from(help_text);
        help_source.finish();

        let mut help = HelpState {
            screen: Screen {
                line_wrapping: false,
                ..Screen::default()
            },
            view: ViewCursor::TOP,
            left_mark: 0,
            prompt: "HELP -- Press q, Enter, or Alt-h to return to pager".to_string(),
            follow_output: false,
            line_numbers: LineNumbers::Disabled,
            frozen_lines: 0,
            data_source: Box::new(help_source),
        };
        self.swap_help(&mut help);
        self.message = None;
        self.help_state = Some(help);
        self.reformat_display();
    }

    /// Exit help mode, restoring the original document and scroll position. Returns whether
    /// help was open.
    pub(crate) fn exit_help(&mut self) -> bool {
        let Some(mut saved) = self.help_state.take() else {
            return false;
        };
        self.swap_help(&mut saved);
        self.message = None;
        // The document may be huge: scan it in slices like any other rescan
        self.begin_rescan();
        true
    }

    /// Exchange the fields that make up the document with the ones in `other`
    fn swap_help(&mut self, other: &mut HelpState) {
        std::mem::swap(&mut self.screen, &mut other.screen);
        std::mem::swap(&mut self.view, &mut other.view);
        std::mem::swap(&mut self.left_mark, &mut other.left_mark);
        std::mem::swap(&mut self.prompt, &mut other.prompt);
        std::mem::swap(&mut self.follow_output, &mut other.follow_output);
        std::mem::swap(&mut self.line_numbers, &mut other.line_numbers);
        std::mem::swap(&mut self.frozen_lines, &mut other.frozen_lines);
        std::mem::swap(&mut self.data_source, &mut other.data_source);
    }

    pub(crate) fn run_hooks(&mut self, hook: crate::hooks::Hook) {
        let mut hooks = std::mem::take(&mut self.hooks);
        hooks.run_hooks(hook, self);
        self.hooks = hooks;
    }

    /// How the text turns into rows right now. It reads the live number of lines, as the
    /// screen is drawn from the source and not from a scan.
    pub(crate) fn layout(&self) -> RowLayout<'_> {
        RowLayout::new(
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            self.data_source.line_count(),
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        )
    }

    /// Number of display rows occupied by the frozen sticky header.
    ///
    /// Frozen lines are wrapped as a whole, then the result is capped to the terminal height
    /// minus the prompt.
    pub(crate) fn frozen_rows(&self) -> usize {
        if self.frozen_lines == 0 {
            return 0;
        }
        let cap = self.rows.saturating_sub(1);
        let layout = self.layout();
        let lines = self.frozen_lines.min(layout.line_count);
        let mut rows = 0;
        for (idx, text) in (0..lines).zip(self.data_source.lines(0..lines)) {
            rows += layout.row_span(&text, idx);
            if rows >= cap {
                break;
            }
        }
        rows.min(cap)
    }

    /// Terminal rows above the prompt
    pub(crate) const fn writable_rows(&self) -> usize {
        self.rows.saturating_sub(1)
    }

    /// Number of display rows available to scrollable content.
    pub(crate) fn content_rows(&self) -> usize {
        self.writable_rows().saturating_sub(self.frozen_rows())
    }

    /// Scrolling caused by dragging a selection to terminal row `y`
    ///
    /// Returns how many rows to scroll the view (negative is up) and `y` clamped into the
    /// content region. The caller clamps the move to the text.
    pub(crate) fn drag_scroll(&self, y: usize) -> (isize, usize) {
        let (frozen, content) = (self.frozen_rows(), self.content_rows());
        if content == 0 {
            return (0, y);
        }
        if y == frozen {
            (-1, y)
        } else if y >= frozen + content {
            (1, frozen + content - 1)
        } else {
            (0, y)
        }
    }

    /// The first view that doesn't overlap the sticky header
    pub(crate) fn first_view(&self) -> ViewCursor {
        let frozen = self.frozen_rows();
        if frozen == 0 {
            return ViewCursor::TOP;
        }
        ViewCursor::TOP
            .forward(self.data_source.as_ref(), &self.layout(), frozen)
            .0
    }

    /// The last view that still fills the screen, or the first one for a short text
    pub(crate) fn last_view(&self) -> ViewCursor {
        ViewCursor::end(
            self.data_source.as_ref(),
            &self.layout(),
            self.content_rows(),
        )
        .max(self.first_view())
    }

    /// Keep the view on a row that exists, as the text or the terminal may have changed
    pub(crate) fn settle_view(&mut self) -> ViewCursor {
        let layout = self.layout();
        let mut view = self.view.max(self.first_view()).min(self.last_view());
        let text = self.data_source.line(view.line).unwrap_or_default();
        view.row = view
            .row
            .min(layout.row_span(&text, view.line).saturating_sub(1));
        self.view = view;
        view
    }

    /// Whether the view is at the end of the text
    pub(crate) fn is_at_eof(&self) -> bool {
        let last = self.last_view();
        last > self.first_view() && self.view >= last
    }

    /// Put the view at `view`, as near as the text allows. Returns whether that is the end.
    pub(crate) fn set_view(&mut self, view: ViewCursor) -> bool {
        // Leave the view where the user put it: a search still looking for its first match
        // must not move it later
        #[cfg(feature = "search")]
        if let Some(job) = &mut self.scan_job {
            job.search.jump = false;
        }
        self.view = view;
        self.settle_view();
        self.is_at_eof()
    }

    /// Scroll the view by `by` rows, up when negative
    ///
    /// Returns the rows it actually moved (with the same sign) and whether it is at the end.
    pub(crate) fn scroll_view(&mut self, by: isize) -> (isize, bool) {
        // Leave the view where the user put it: a search still looking for its first match
        // must not move it later
        #[cfg(feature = "search")]
        if let Some(job) = &mut self.scan_job {
            job.search.jump = false;
        }
        let from = self.settle_view();
        let layout = self.layout();
        let src = self.data_source.as_ref();
        let (first, last) = (self.first_view(), self.last_view());
        let (to, moved) = if by < 0 {
            let (to, moved) = from.backward(src, &layout, by.unsigned_abs());
            if to < first {
                (first, moved - to.rows_between(src, &layout, first))
            } else {
                (to, moved)
            }
        } else {
            let (to, moved) = from.forward(src, &layout, by.unsigned_abs());
            if to > last {
                (last, moved - last.rows_between(src, &layout, to))
            } else {
                (to, moved)
            }
        };
        self.view = to;
        let moved = isize::try_from(moved).unwrap_or(isize::MAX);
        (if by < 0 { -moved } else { moved }, self.is_at_eof())
    }

    /// Move to the `n`th match after the view (or before it when `forward` is false), wrapping
    /// around the text once the scan has seen all of it
    ///
    /// Returns whether it moved, and if so whether the view is at the end now.
    #[cfg(feature = "search")]
    pub(crate) fn jump_to_nth_match(&mut self, n: usize, forward: bool) -> Option<bool> {
        let idx = &self.search_state.search_idx;
        let len = idx.len();
        if len == 0 {
            return None;
        }
        // Past the cap the matches before the view are not kept, so there is nothing to wrap to
        let complete = self.scan_job.is_none() && !self.search_state.matches_capped;
        let n = n.max(1);
        let target = if forward {
            let first_after = idx.partition_point(|at| *at <= self.view);
            let at = first_after + n - 1;
            if at < len {
                at
            } else if complete {
                at % len
            } else {
                return None;
            }
        } else {
            let before = idx.partition_point(|at| *at < self.view);
            if before >= n {
                before - n
            } else if complete {
                (before + len - n % len) % len
            } else {
                return None;
            }
        };
        let found = *idx.get(target)?;
        let at_end = self.set_view(found);
        self.search_state.current_match = Some(found);
        self.search_state.current_index = complete.then_some(target);
        Some(at_end)
    }

    /// Put line `line` (0 based) at the top, or as near as the end of the text allows
    pub(crate) fn go_to_line(&mut self, line: usize) -> bool {
        let at = ViewCursor::at_line(&self.layout(), line);
        self.set_view(at)
    }

    /// Show the end of the text
    pub(crate) fn go_to_end(&mut self) -> bool {
        self.set_view(self.last_view())
    }

    /// The text position drawn at terminal row `y`, if there is text
    pub(crate) fn position_at_screen_row(&self, y: usize) -> Option<ViewCursor> {
        let frozen = self.frozen_rows();
        if y >= self.writable_rows() || self.data_source.line_count() == 0 {
            return None;
        }
        let (from, rows) = if y < frozen {
            (ViewCursor::TOP, y)
        } else {
            (self.view, y - frozen)
        };
        Some(
            from.forward(self.data_source.as_ref(), &self.layout(), rows)
                .0,
        )
    }

    pub(crate) fn selection_from_coordinates(&self, x: u16, y: u16) -> Option<Selection> {
        let cursor = self.position_at_screen_row(usize::from(y))?;
        let mut col = usize::from(x).saturating_sub(self.line_number_padding());
        if !self.screen.line_wrapping {
            col = col.saturating_add(self.left_mark);
        }

        Some(Selection { cursor, col })
    }

    pub(crate) const fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
    }

    #[cfg(any(feature = "clipboard", test))]
    pub(crate) fn extract_selection(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let (start_line, end_line) = (start.cursor.line, end.cursor.line);

        let mut selected: Vec<String> = Vec::with_capacity(end_line.saturating_sub(start_line) + 1);
        for line_idx in start_line..=end_line {
            // Only the selected lines are read from the source
            let line = self.data_source.line(line_idx)?;
            let line_len = crate::screen::visible_chars(&line).count();
            let start_col = if line_idx == start_line {
                self.selection_col_in_line(start, &line).min(line_len)
            } else {
                0
            };
            let end_col = if line_idx == end_line {
                self.selection_col_in_line(end, &line)
                    .saturating_add(1)
                    .min(line_len)
            } else {
                line_len
            };

            selected.push(
                crate::screen::visible_chars(&line)
                    .skip(start_col)
                    .take(end_col.saturating_sub(start_col))
                    .collect(),
            );
        }

        Some(selected.join("\n"))
    }

    /// The header followed by the page that is on screen, ready to be written to the terminal
    pub(crate) fn render_screen(&self) -> (Vec<String>, Vec<String>) {
        (
            self.render_rows(ViewCursor::TOP, self.frozen_rows()),
            self.render_rows(self.view, self.content_rows()),
        )
    }

    /// `count` rows from `from`, with the selection highlighted and horizontal scrolling applied
    pub(crate) fn render_rows(&self, from: ViewCursor, count: usize) -> Vec<String> {
        rows_from(self.data_source.as_ref(), &self.layout(), from, count)
            .into_iter()
            .map(|(at, raw)| self.render_row(at, &raw))
            .collect()
    }

    fn render_row(&self, at: ViewCursor, raw_row: &str) -> String {
        let Some((start_col, end_col)) = self.selection_bounds_for_row(at) else {
            return if self.screen.line_wrapping {
                raw_row.to_string()
            } else {
                self.crop_row_for_horizontal_scroll(raw_row).into_owned()
            };
        };

        let prefix_width = self.line_number_padding();
        if self.screen.line_wrapping {
            return highlight_visible_range(
                Cow::Borrowed(raw_row),
                prefix_width.saturating_add(start_col),
                prefix_width.saturating_add(end_col),
            )
            .into_owned();
        }

        let row = self.crop_row_for_horizontal_scroll(raw_row);
        let visible_start = start_col.saturating_sub(self.left_mark);
        let visible_end = end_col.saturating_sub(self.left_mark);
        highlight_visible_range(
            row,
            prefix_width.saturating_add(visible_start),
            prefix_width.saturating_add(visible_end),
        )
        .into_owned()
    }

    fn crop_row_for_horizontal_scroll<'a>(&self, row: &'a str) -> Cow<'a, str> {
        display::crop_for_horizontal_scroll(
            row,
            self.cols,
            self.left_mark,
            self.line_numbers.is_on(),
            self.data_source.line_count(),
        )
    }

    pub(crate) fn line_number_padding(&self) -> usize {
        if self.line_numbers.is_on() {
            LineNumbers::gutter_width(minus_core::utils::digits(self.data_source.line_count()))
        } else {
            0
        }
    }

    fn selection_bounds_for_row(&self, at: ViewCursor) -> Option<(usize, usize)> {
        let (start, end) = self.normalized_selection()?;

        if at < start.cursor || at > end.cursor {
            return None;
        }

        let start_col = if at == start.cursor { start.col } else { 0 };
        let end_col = if at == end.cursor {
            end.col.saturating_add(1)
        } else {
            usize::MAX
        };
        Some((start_col, end_col))
    }

    fn normalized_selection(&self) -> Option<(Selection, Selection)> {
        let s_start = self.selection_anchor?;
        let s_end = self.selection?;

        Some(if s_start > s_end {
            (s_end, s_start)
        } else {
            (s_start, s_end)
        })
    }

    #[cfg(any(feature = "clipboard", test))]
    fn selection_col_in_line(&self, selection: Selection, line: &str) -> usize {
        if !self.screen.line_wrapping {
            return selection.col;
        }

        let cols_avail = if self.line_numbers.is_on() {
            LineNumbers::wrap_cols(
                self.cols,
                minus_core::utils::digits(self.data_source.line_count()),
            )
        } else {
            self.cols
        };
        let preceding_chars =
            crate::screen::wrapped_row_start_chars(line, cols_avail, selection.cursor.row);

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
        if let Some(len) = crate::screen::apc_len(&line[byte_idx..]) {
            out.push_str(&line[byte_idx..byte_idx + len]);
            byte_idx += len;
            continue;
        }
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
        if ch == '\u{10EEEE}' {
            // An image cell is one column: keep the marks for its row and column with it
            for mark in line[byte_idx..].chars().take(2) {
                out.push(mark);
                byte_idx += mark.len_utf8();
            }
        }
    }

    if highlighted {
        out.push_str(RESET);
    }

    out.into()
}

/// Helpers for tests, which think in display rows of the whole text
#[cfg(test)]
impl PagerState {
    /// Every formatted row of the text
    pub(crate) fn all_rows(&self) -> Vec<String> {
        rows_from(
            self.data_source.as_ref(),
            &self.layout(),
            ViewCursor::TOP,
            usize::MAX,
        )
        .into_iter()
        .map(|(_, row)| row)
        .collect()
    }

    /// The display row the view is at
    pub(crate) fn mark(&self) -> usize {
        self.mark_of(self.view)
    }

    /// The display row `view` is at
    pub(crate) fn mark_of(&self, view: ViewCursor) -> usize {
        ViewCursor::TOP.rows_between(self.data_source.as_ref(), &self.layout(), view)
    }

    /// The selection end at display row `row`
    pub(crate) fn sel(&self, row: usize, col: usize) -> Selection {
        Selection {
            cursor: ViewCursor::TOP
                .forward(self.data_source.as_ref(), &self.layout(), row)
                .0,
            col,
        }
    }

    /// Put the view at display row `row`
    pub(crate) fn set_mark(&mut self, row: usize) {
        self.view = ViewCursor::TOP
            .forward(self.data_source.as_ref(), &self.layout(), row)
            .0;
    }
}
