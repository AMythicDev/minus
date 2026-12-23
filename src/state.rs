//! Contains types that hold run-time information of the pager.

#[cfg(feature = "search")]
use crate::search::{SearchMode, SearchOpts};

use crate::{
    LineNumbers, OutputSink,
    cursor::ViewCursor,
    error::{MinusError, TermError},
    hooks::Hooks,
    input::{self, HashedEventRegister},
    minus_core::{
        self, CommandQueue,
        utils::display::{self},
    },
    screen::{RowLayout, ScanStats, Screen, rows_from, scan_range},
    source::{DataSource, InMemorySource},
    viewport::Viewport,
};
use crossterm::terminal;
use parking_lot::Mutex;
#[cfg(feature = "search")]
use std::fmt::Write as _;
use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
    ops::Range,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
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

/// Lines scanned between two checks of the clock
const SCAN_CHUNK: usize = 512;
/// How long one slice of a scan may take, so keys are handled in between
#[cfg(any(feature = "dynamic_output", test))]
pub(crate) const SCAN_SLICE: Duration = Duration::from_millis(10);
/// Least time between two redraws of the prompt while a scan runs
const SCAN_REDRAW: Duration = Duration::from_millis(100);
/// Most search matches that are kept, so a pattern that matches everything in a huge text
/// can't use memory in proportion to it: 16 MB at 16 bytes a match
#[cfg(feature = "search")]
pub(crate) const MAX_MATCHES: usize = 1_000_000;

/// A pass over the source that runs in slices
///
/// It learns what only a look at the whole text can tell (the longest line, the rows matching
/// a search) and nothing the screen needs to be drawn, so the view never waits for it. A full
/// job starts at the view's line and then wraps around to the lines before it, so a search
/// finds the match after the view first.
pub(crate) struct ScanJob {
    next_line: usize,
    /// End of the part being scanned
    end_line: usize,
    /// The part to scan when this one is done
    then: Option<Range<usize>>,
    /// The number of lines the job is laid out for, which sets the width of the line numbers
    line_count: usize,
    /// Move to the first match at or after the view as soon as one is found
    #[cfg(feature = "search")]
    jump: bool,
    /// Whether it is scanning the part before the view
    #[cfg(feature = "search")]
    wrapped: bool,
    /// The matches of the part before the view, which sort before all the others and are
    /// put in front of them when the scan is done
    #[cfg(feature = "search")]
    wrapped_idx: Vec<ViewCursor>,
    last_redraw: Instant,
}

impl ScanJob {
    fn new(range: Range<usize>, then: Option<Range<usize>>, line_count: usize) -> Self {
        Self {
            next_line: range.start,
            end_line: range.end,
            then,
            line_count,
            #[cfg(feature = "search")]
            jump: false,
            #[cfg(feature = "search")]
            wrapped: false,
            #[cfg(feature = "search")]
            wrapped_idx: Vec::new(),
            last_redraw: Instant::now(),
        }
    }

    /// Move on to the next part once the current one is scanned
    const fn advance(&mut self) {
        if self.next_line >= self.end_line
            && let Some(part) = self.then.take()
        {
            self.next_line = part.start;
            self.end_line = part.end;
            #[cfg(feature = "search")]
            {
                self.wrapped = true;
            }
        }
    }

    const fn is_done(&self) -> bool {
        self.next_line >= self.end_line && self.then.is_none()
    }
}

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
///
/// This type is exposed so that end-applications can implement the
/// [`InputClassifier`](input::InputClassifier) trait which requires the `PagerState` to be passed
/// as a parameter
///
/// Various fields are made public so that their values can be accessed while implementing the
/// trait.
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
    /// The scan in progress, if any
    pub(crate) scan_job: Option<ScanJob>,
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
            view: ViewCursor::TOP,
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
            scan_job: None,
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
        self.finish_scan_with(&mut CommandQueue::new_zero());
    }

    /// Run the scan in progress to its end, queueing what it asks for
    pub(crate) fn finish_scan_with(&mut self, command_queue: &mut CommandQueue) {
        while self.scan_job.is_some() {
            self.step_scan(None, command_queue);
        }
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
            self.data_source.line(count - 1).map(Cow::into_owned)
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
            self.scan_job = Some(ScanJob::new(start..count, Some(0..start + 1), count));
        }
        self.format_prompt();
    }

    /// Like [`begin_rescan`](Self::begin_rescan), and move to the first match of the search
    /// term at or after the view once it is found
    #[cfg(feature = "search")]
    pub(crate) fn begin_search_rescan(&mut self) {
        self.begin_rescan();
        if let Some(job) = &mut self.scan_job {
            job.jump = true;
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
        let started = Instant::now();
        #[cfg(feature = "search")]
        let mut moved = false;

        loop {
            job.advance();
            if job.is_done() {
                break;
            }
            let to = (job.next_line + SCAN_CHUNK).min(job.end_line);
            self.scan_chunk(&mut job, to);
            job.next_line = to;
            #[cfg(feature = "search")]
            {
                moved |= self.jump_to_match(&mut job);
                // Past the cap nothing is learnt but the longest line, which only a text that
                // is not wrapped needs
                if self.search_state.matches_capped && self.screen.line_wrapping {
                    job.next_line = job.end_line;
                    job.then = None;
                }
            }
            if budget.is_some_and(|b| started.elapsed() >= b) {
                break;
            }
        }

        #[cfg(feature = "search")]
        if moved {
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        if job.is_done() {
            self.finish_job(
                command_queue,
                #[cfg(feature = "search")]
                &mut job,
            );
            return true;
        }
        if job.last_redraw.elapsed() >= SCAN_REDRAW {
            job.last_redraw = Instant::now();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        self.scan_job = Some(job);
        self.format_prompt();
        false
    }

    /// Scan lines `job.next_line..to` into the screen's statistics
    #[cfg_attr(not(feature = "search"), allow(clippy::needless_pass_by_ref_mut))]
    fn scan_chunk(&mut self, job: &mut ScanJob, to: usize) {
        let layout = RowLayout::new(
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            job.line_count,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
        );
        let mut stats = ScanStats {
            max_line_length: self.screen.max_line_length,
            #[cfg(feature = "search")]
            matches: Vec::new(),
        };
        scan_range(
            self.data_source.as_ref(),
            &layout,
            job.next_line,
            to,
            &mut stats,
        );
        self.screen.max_line_length = stats.max_line_length;
        #[cfg(feature = "search")]
        self.keep_matches(job, stats.matches);
    }

    /// Add the matches of a chunk to the ones that are kept, up to `max_matches`
    #[cfg(feature = "search")]
    fn keep_matches(&mut self, job: &mut ScanJob, mut found: Vec<ViewCursor>) {
        let kept = self.search_state.search_idx.len() + job.wrapped_idx.len();
        let room = self.search_state.max_matches.saturating_sub(kept);
        if found.len() > room {
            found.truncate(room);
            self.search_state.matches_capped = true;
        }
        if job.wrapped {
            job.wrapped_idx.append(&mut found);
        } else {
            self.search_state.search_idx.append(&mut found);
        }
    }

    /// Move to the first match at or after the view, once there is one
    ///
    /// Returns whether the view moved.
    #[cfg(feature = "search")]
    fn jump_to_match(&mut self, job: &mut ScanJob) -> bool {
        if !job.jump {
            return false;
        }
        let idx = &self.search_state.search_idx;
        // Past the end the search wraps to the first match, which the scan has seen by the time
        // it is back at the start
        let found = idx
            .get(idx.partition_point(|at| *at < self.view))
            .or_else(|| job.wrapped_idx.first())
            .copied();
        let Some(found) = found else {
            return false;
        };
        job.jump = false;
        self.search_state.current_match = Some(found);
        self.search_state.current_index = None;
        self.view = found;
        true
    }

    /// Wrap up a job whose lines are all scanned
    fn finish_job(
        &mut self,
        command_queue: &mut CommandQueue,
        #[cfg(feature = "search")] job: &mut ScanJob,
    ) {
        #[cfg(feature = "search")]
        {
            // The part before the view sorts first. The view's own line was scanned in both
            // parts, so its rows are there twice.
            let idx = &mut self.search_state.search_idx;
            idx.splice(0..0, job.wrapped_idx.drain(..));
            idx.dedup();

            if job.jump {
                command_queue.push_back(Command::SendMessage("Pattern not found".to_string()));
            }
            // Now that every match is known, so is the number of the current one. Past the cap
            // the matches before the view were not kept, so it is not known.
            let at = self.search_state.current_match.unwrap_or(self.view);
            self.search_state.current_index = (!idx.is_empty()
                && !self.search_state.matches_capped)
                .then(|| idx.partition_point(|m| *m < at));
        }
        self.format_prompt();
        command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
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
        if !self.search_state.search_idx.is_empty() {
            // Neither the number nor the total is known until the scan has seen the whole text
            let scanning = self.scan_job.is_some();
            let at = match self.search_state.current_index {
                Some(at) if !scanning => (at + 1).to_string(),
                _ => "?".to_string(),
            };
            let total = match (scanning, self.search_state.matches_capped) {
                (true, _) => "?".to_string(),
                (false, true) => format!("{}+", self.search_state.max_matches),
                (false, false) => self.search_state.search_idx.len().to_string(),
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
        let help_text = self.input_classifier.format_help().unwrap_or_default();

        // The help screen gets its own complete source; the pager's source is restored on exit
        let mut help_source = InMemorySource::from(help_text);
        help_source.finish();

        let saved = HelpState {
            screen: std::mem::take(&mut self.screen),
            view: self.view,
            left_mark: self.left_mark,
            prompt: std::mem::take(&mut self.prompt),
            follow_output: self.follow_output,
            line_numbers: self.line_numbers,
            frozen_lines: self.frozen_lines,
            data_source: std::mem::replace(&mut self.data_source, Box::new(help_source)),
        };

        self.screen = Screen::default();
        self.screen.line_wrapping = false;
        self.view = ViewCursor::TOP;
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
            self.view = saved.view;
            self.left_mark = saved.left_mark;
            self.prompt = saved.prompt;
            self.follow_output = saved.follow_output;
            self.line_numbers = saved.line_numbers;
            self.frozen_lines = saved.frozen_lines;
            self.data_source = saved.data_source;
            self.message = None;
            // The document may be huge: scan it in slices like any other rescan
            self.begin_rescan();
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

    /// Snapshot of the viewport geometry. All scrolling rules live in [`Viewport`]
    pub(crate) fn viewport(&self) -> Viewport {
        Viewport {
            rows: self.rows,
            frozen: self.frozen_rows(),
        }
    }

    /// Number of display rows available to scrollable content.
    pub(crate) fn content_rows(&self) -> usize {
        self.viewport().content_rows()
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
        self.stop_search_jump();
        self.view = view;
        self.settle_view();
        self.is_at_eof()
    }

    /// Leave the view where the user put it: a search that is still looking for its first
    /// match must not move it later
    #[cfg_attr(
        not(feature = "search"),
        allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)
    )]
    const fn stop_search_jump(&mut self) {
        #[cfg(feature = "search")]
        if let Some(job) = &mut self.scan_job {
            job.jump = false;
        }
    }

    /// Scroll the view by `by` rows, up when negative
    ///
    /// Returns the rows it actually moved (with the same sign) and whether it is at the end.
    pub(crate) fn scroll_view(&mut self, by: isize) -> (isize, bool) {
        self.stop_search_jump();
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
        let vp = self.viewport();
        if y >= vp.writable_rows() || self.data_source.line_count() == 0 {
            return None;
        }
        let (from, rows) = if y < vp.frozen {
            (ViewCursor::TOP, y)
        } else {
            (self.view, y - vp.frozen)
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

#[cfg(test)]
mod tests {
    use super::{PagerState, ViewCursor};
    use crate::{LineNumbers, source::InMemorySource};
    use parking_lot::Mutex;
    use std::fmt::Write as _;
    use std::sync::Arc;
    use std::time::Duration;

    fn numbered_source(lines: usize) -> InMemorySource {
        let mut source = InMemorySource::new();
        for i in 0..lines {
            source.append(&format!("line {i}\n"));
        }
        source
    }

    fn state_for(source: InMemorySource) -> PagerState {
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source);
        ps.reformat_display();
        ps
    }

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
        assert_eq!(ps.mark_of(ps.last_view()), 4);

        ps.set_mark(4);
        // Rows inside the frozen header map to themselves.
        assert_eq!(ps.selection_from_coordinates(0, 1), Some(ps.sel(1, 0)));
        // Content rows are offset by the frozen header.
        assert_eq!(ps.selection_from_coordinates(0, 2), Some(ps.sel(4, 0)));
        assert_eq!(ps.selection_from_coordinates(0, 8), Some(ps.sel(10, 0)));
        assert_eq!(ps.selection_from_coordinates(0, 9), None);

        // The frozen header is capped to rows - 1 even when more lines are requested.
        ps.rows = 5;
        ps.frozen_lines = 100;
        assert_eq!(ps.frozen_rows(), 4);
        assert_eq!(ps.content_rows(), 0);
    }

    #[test]
    fn show_help_saves_and_restores_frozen_lines() {
        let mut ps = state_for(InMemorySource::from("a\nb\nc\nd\n"));
        ps.frozen_lines = 2;

        ps.show_help();
        assert_eq!(ps.frozen_lines, 0);
        assert_eq!(ps.frozen_rows(), 0);

        ps.exit_help();
        assert_eq!(ps.frozen_lines, 2);
        assert_eq!(ps.frozen_rows(), 2);
    }

    #[test]
    fn help_restores_the_view() {
        let mut ps = state_for(numbered_source(100));
        ps.go_to_line(40);
        ps.show_help();
        assert_eq!(ps.view, ViewCursor::TOP);
        ps.exit_help();
        assert_eq!(ps.view, ViewCursor { line: 40, row: 0 });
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

        // content rows = 2, the last view is at row 2 + (8 - 2 - 2) = 6
        ps.set_mark(5);
        assert!(!ps.is_at_eof());
        ps.set_mark(6);
        assert!(ps.is_at_eof());

        ps.frozen_lines = 0;
        // content rows = 4, the last view is at row 8 - 4 = 4
        ps.set_mark(3);
        assert!(!ps.is_at_eof());
        ps.set_mark(4);
        assert!(ps.is_at_eof());
    }

    #[test]
    fn a_short_text_is_never_at_eof() {
        let ps = state_for(InMemorySource::from("a\nb\n"));
        assert!(!ps.is_at_eof());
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
        ps.selection_anchor = Some(ps.sel(0, 2));
        ps.selection = Some(ps.sel(2, 3));

        assert_eq!(ps.extract_selection().as_deref(), Some("cdefghi\njklm"));
    }

    #[test]
    fn selection_rows_follow_the_view() {
        let mut ps = state_for(numbered_source(100));
        ps.go_to_line(50);
        let at = ps.selection_from_coordinates(0, 3).unwrap();
        assert_eq!(at.cursor, ViewCursor { line: 53, row: 0 });
    }

    /// 5000 lines, every third one wraps at 20 columns; line 3000 holds "needle"
    fn long_state() -> PagerState {
        let mut text = String::new();
        for i in 0..5000 {
            let needle = if i == 3000 { "needle " } else { "" };
            let pad = if i % 3 == 0 {
                " some padding that wraps around"
            } else {
                ""
            };
            writeln!(text, "{needle}line {i}{pad}").unwrap();
        }
        let mut ps = PagerState::new().unwrap();
        ps.cols = 20;
        ps.rows = 10;
        ps.data_source = Box::new(InMemorySource::from(text));
        ps
    }

    /// Run the scan one chunk at a time, returning how many steps it took
    fn step_to_end(ps: &mut PagerState) -> usize {
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        let mut steps = 0;
        while !ps.step_scan(Some(Duration::ZERO), &mut queue) {
            steps += 1;
        }
        steps
    }

    #[test]
    fn nothing_is_scanned_when_nothing_needs_the_whole_text() {
        let mut ps = long_state();
        ps.begin_rescan();
        assert!(ps.scan_job.is_none(), "wrapping on, no search term");

        ps.screen.line_wrapping = false;
        ps.begin_rescan();
        assert!(ps.scan_job.is_some(), "the longest line is needed");
    }

    #[test]
    fn a_sliced_scan_equals_a_blocking_one() {
        #[cfg(feature = "search")]
        let term = regex::Regex::new("pad+ing|1[0-9]{2} ").unwrap();
        for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
            let mut sliced = long_state();
            let mut whole = long_state();
            for ps in [&mut sliced, &mut whole] {
                ps.line_numbers = line_numbers;
                ps.screen.line_wrapping = false;
                #[cfg(feature = "search")]
                {
                    ps.search_state.search_term = Some(term.clone());
                }
            }
            // Start in the middle so the scan has to wrap around
            sliced.go_to_line(2500);
            whole.go_to_line(2500);

            sliced.begin_rescan();
            assert!(step_to_end(&mut sliced) >= 2, "ran in a single slice");
            whole.reformat_display();

            assert_eq!(sliced.screen.max_line_length, whole.screen.max_line_length);
            #[cfg(feature = "search")]
            {
                assert_eq!(
                    sliced.search_state.search_idx,
                    whole.search_state.search_idx
                );
                assert_ne!(sliced.search_state.search_idx, []);
            }
        }
    }

    #[test]
    fn the_cursor_moves_without_any_scan() {
        let mut ps = long_state();
        ps.begin_rescan();
        assert!(ps.scan_job.is_none());

        assert!(!ps.go_to_line(4000));
        assert_eq!(ps.view, ViewCursor { line: 4000, row: 0 });
        let rows = ps.render_rows(ps.view, ps.content_rows());
        assert!(rows[0].starts_with("line 4000"), "{rows:?}");
        assert_eq!(rows.len(), ps.content_rows());

        ps.scroll_view(3);
        ps.scroll_view(-1);
        assert!(ps.go_to_end());
        let rows = ps.render_rows(ps.view, ps.content_rows());
        assert_eq!(rows.last().unwrap(), "line 4999");
    }

    #[test]
    fn scrolling_stops_at_both_ends_and_reports_what_moved() {
        let mut ps = state_for(numbered_source(100));
        // 9 content rows, so the last view is at row 91
        assert_eq!(ps.scroll_view(-5), (0, false));
        assert_eq!(ps.scroll_view(37), (37, false));
        assert_eq!(ps.mark(), 37);
        assert_eq!(ps.scroll_view(-50), (-37, false));
        assert_eq!(ps.mark(), 0);
        assert_eq!(ps.scroll_view(isize::MAX), (91, true));
        assert_eq!(ps.mark(), 91);
        assert_eq!(ps.scroll_view(-3), (-3, false));
        assert_eq!(ps.mark(), 88);
    }

    #[test]
    fn a_layout_change_keeps_the_view_on_its_line() {
        let mut ps = long_state();
        ps.go_to_line(4000);
        ps.scroll_view(2);
        let line = ps.view.line;

        ps.cols = 33;
        ps.begin_rescan();
        assert_eq!(ps.settle_view().line, line);
        assert!(ps.render_rows(ps.view, 1)[0].contains(&format!("line {line}")) || ps.view.row > 0);
    }

    #[test]
    fn a_row_past_the_end_of_a_line_is_pulled_back_when_it_gets_fewer_rows() {
        let mut ps = state_for(InMemorySource::from(format!(
            "{}\n{}",
            "word ".repeat(40),
            "next\n".repeat(50)
        )));
        ps.cols = 20;
        ps.view = ViewCursor { line: 0, row: 5 };
        assert_eq!(ps.settle_view().row, 5);
        // At 200 columns the line is a single row, so row 5 is gone
        ps.cols = 200;
        assert_eq!(ps.settle_view(), ViewCursor::TOP);
    }

    #[cfg(feature = "search")]
    fn searching(term: &str) -> PagerState {
        let mut ps = long_state();
        ps.search_state.search_term = regex::Regex::new(term).ok();
        ps
    }

    #[test]
    #[cfg(feature = "search")]
    fn a_search_jumps_as_soon_as_the_match_is_found() {
        let mut ps = searching("need(le)");
        ps.begin_search_rescan();
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        while ps.view == ViewCursor::TOP {
            assert!(!ps.step_scan(Some(Duration::ZERO), &mut queue));
        }
        assert_eq!(ps.view, ViewCursor { line: 3000, row: 0 });
        assert!(ps.scan_job.is_some(), "the scan goes on after the jump");

        step_to_end(&mut ps);
        assert_eq!(ps.search_state.search_idx.len(), 1);
        assert_eq!(ps.search_state.current_match, Some(ps.view));
        // The count is only final now
        ps.format_prompt();
        assert!(
            ps.displayed_prompt.contains(" 1/1 "),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn the_count_is_unknown_while_the_scan_runs() {
        let mut ps = searching("line 1(2) ");
        ps.begin_search_rescan();
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        ps.step_scan(Some(Duration::ZERO), &mut queue);
        assert_ne!(ps.search_state.search_idx, []);
        assert!(
            ps.displayed_prompt.contains("/? "),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn a_search_wraps_to_the_first_match_or_reports_none() {
        use crate::minus_core::commands::Command;

        let mut ps = searching("line 1(2) ");
        ps.go_to_line(4000);
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        ps.begin_search_rescan();
        ps.finish_scan_with(&mut queue);
        // Nothing at or after line 4000: it comes back to the first match
        assert_eq!(ps.view.line, 12);

        ps.search_state.search_term = regex::Regex::new("abs(ent)").ok();
        ps.begin_search_rescan();
        ps.finish_scan_with(&mut queue);
        assert!(queue.contains(&Command::SendMessage("Pattern not found".to_string())));
    }

    #[test]
    #[cfg(feature = "search")]
    fn next_and_previous_match_walk_the_matches() {
        let mut ps = searching("line [0-9]*0 ");
        ps.begin_search_rescan();
        ps.finish_scan();
        let first = ps.view;
        assert_eq!(first.line, 0);

        // Only the lines that are both a multiple of 3 (padded) and of 10 match
        assert_eq!(ps.jump_to_nth_match(1, true), Some(false));
        assert_eq!(ps.view.line, 30);
        assert_eq!(ps.jump_to_nth_match(3, true), Some(false));
        assert_eq!(ps.view.line, 120);
        assert_eq!(ps.jump_to_nth_match(1, false), Some(false));
        assert_eq!(ps.view.line, 90);

        // Past the last match, and before the first, it wraps once the scan is complete
        ps.go_to_end();
        ps.view = ViewCursor { line: 4999, row: 0 };
        assert!(ps.jump_to_nth_match(1, true).is_some());
        assert_eq!(ps.view.line, 0);
        assert!(ps.jump_to_nth_match(1, false).is_some());
        assert_eq!(ps.view.line, 4980);
    }

    #[test]
    #[cfg(feature = "search")]
    fn a_match_above_the_view_in_its_own_line_is_found() {
        use crate::minus_core::commands::Command;

        // The only match is on the first row of a line that wraps, and the view is further down
        // in that same line. It is also the case with a line before it.
        let term = regex::Regex::new("need(le)").unwrap();
        for before in [0, 5] {
            let mut ps = PagerState::new().unwrap();
            ps.cols = 10;
            ps.rows = 5;
            let text = format!(
                "{}needle {}\n{}",
                "plain\n".repeat(before),
                "x ".repeat(30),
                "plain\n".repeat(20)
            );
            ps.data_source = Box::new(InMemorySource::from(text));
            ps.view = ViewCursor {
                line: before,
                row: 3,
            };
            ps.search_state.search_term = Some(term.clone());

            let mut queue = crate::minus_core::CommandQueue::new_zero();
            ps.begin_search_rescan();
            ps.finish_scan_with(&mut queue);

            let found = ViewCursor {
                line: before,
                row: 0,
            };
            assert_eq!(ps.view, found, "{before} lines before");
            assert!(!queue.contains(&Command::SendMessage("Pattern not found".to_string())));
        }
    }

    #[test]
    #[cfg(feature = "search")]
    fn scrolling_stops_a_search_that_has_not_found_its_match_yet() {
        let mut ps = searching("need(le)");
        ps.begin_search_rescan();
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        // The match is far below: the scan has not got there yet
        assert!(!ps.step_scan(Some(Duration::ZERO), &mut queue));
        assert_eq!(ps.view, ViewCursor::TOP);

        ps.scroll_view(3);
        let scrolled = ps.view;
        ps.finish_scan_with(&mut queue);
        assert_eq!(ps.view, scrolled, "the view stays where the user put it");
        assert_eq!(ps.search_state.search_idx.len(), 1);
        assert!(
            !queue.contains(&crate::minus_core::commands::Command::SendMessage(
                "Pattern not found".to_string()
            ))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn the_match_number_is_only_shown_when_it_is_known() {
        let mut ps = searching("line [0-9]*0 ");
        ps.begin_search_rescan();
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        ps.step_scan(Some(Duration::ZERO), &mut queue);
        assert!(
            ps.displayed_prompt.contains(" ?/? "),
            "{}",
            ps.displayed_prompt
        );

        ps.finish_scan_with(&mut queue);
        let total = ps.search_state.search_idx.len();
        assert!(
            ps.displayed_prompt.contains(&format!(" 1/{total} ")),
            "{}",
            ps.displayed_prompt
        );

        assert_eq!(ps.jump_to_nth_match(2, true), Some(false));
        ps.format_prompt();
        assert!(
            ps.displayed_prompt.contains(&format!(" 3/{total} ")),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn matches_are_sorted_and_complete_when_the_scan_starts_mid_text() {
        // Starting at line 2500 makes the scan read lines 2500.. first and 0..=2500 last
        let mut mid = searching("line [0-9]*0 ");
        mid.go_to_line(2500);
        mid.begin_search_rescan();
        mid.finish_scan();

        let mut top = searching("line [0-9]*0 ");
        top.begin_search_rescan();
        top.finish_scan();

        assert_eq!(mid.search_state.search_idx, top.search_state.search_idx);
        let idx = &mid.search_state.search_idx;
        assert!(
            idx.windows(2).all(|pair| pair[0] < pair[1]),
            "sorted, no doubles"
        );
        assert_ne!(idx, &[]);
    }

    #[test]
    #[cfg(feature = "search")]
    fn only_the_first_matches_are_kept_past_the_cap() {
        let mut ps = searching("line [0-9]*0 ");
        ps.search_state.max_matches = 10;
        ps.go_to_line(1000);
        ps.begin_search_rescan();
        ps.finish_scan();

        let idx = &ps.search_state.search_idx;
        assert_eq!(idx.len(), 10);
        assert!(ps.search_state.matches_capped);
        // The ones after the view come first, and the view went to the first of them
        assert_eq!(idx[0].line, 1020);
        assert_eq!(ps.view.line, 1020);
        assert!(
            ps.displayed_prompt.contains(" ?/10+ "),
            "{}",
            ps.displayed_prompt
        );

        // Nothing was kept before the view, so there is nothing to wrap to
        ps.go_to_end();
        assert_eq!(ps.jump_to_nth_match(1, true), None);
        assert_eq!(
            ps.jump_to_nth_match(1, false).map(|_| ps.view.line),
            Some(1290)
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn next_and_previous_match_without_any_match_do_nothing() {
        let mut ps = searching("abs(ent)");
        ps.begin_search_rescan();
        ps.finish_scan();
        let view = ps.view;
        assert_eq!(ps.jump_to_nth_match(1, true), None);
        assert_eq!(ps.jump_to_nth_match(1, false), None);
        assert_eq!(ps.view, view);
    }

    #[test]
    fn leaving_help_does_not_scan_the_document_at_once() {
        let mut ps = state_for(numbered_source(1000));
        ps.screen.line_wrapping = false;
        ps.show_help();
        ps.exit_help();
        assert!(ps.scan_job.is_some(), "left to the event loop, in slices");
        ps.finish_scan();
        assert_eq!(ps.screen.max_line_length, "line 999".len());
    }

    #[test]
    fn growth_only_matters_when_the_page_reaches_the_old_end() {
        let mut ps = state_for(numbered_source(100));
        // 9 content rows: a page at line 40 ends at line 48, far from the old end at 99
        ps.go_to_line(40);
        assert!(!ps.growth_is_on_screen(100));
        // A page that ends at the old last line sees the new lines (or the grown last line)
        ps.go_to_line(95);
        assert!(ps.growth_is_on_screen(100));
        // A page of a text shorter than the screen always does
        let short = state_for(numbered_source(3));
        assert!(short.growth_is_on_screen(3));

        // The width of the line numbers changes every row
        let mut ps = state_for(numbered_source(999));
        ps.line_numbers = LineNumbers::AlwaysOn;
        assert!(!ps.growth_is_on_screen(999));
        ps.data_source = Box::new(numbered_source(1000));
        assert!(ps.growth_is_on_screen(999));
    }

    #[test]
    fn incremental_refresh_matches_a_full_rescan() {
        // Chunks that end mid-line, merge into the open last line, wrap, and grow the number
        // of digits in the line number gutter (9 -> 10 and 99 -> 100 lines)
        for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
            let source = Arc::new(Mutex::new(InMemorySource::new()));
            let new_state = |source: &Arc<Mutex<InMemorySource>>| {
                let mut ps = PagerState::new().unwrap();
                ps.cols = 15;
                ps.line_numbers = line_numbers;
                // Wrapping off, so the scan has the longest line to find
                ps.screen.line_wrapping = false;
                #[cfg(feature = "search")]
                {
                    ps.search_state.search_term = regex::Regex::new("li(ne)|wrap").ok();
                }
                ps.data_source = Box::new(source.clone());
                ps.reformat_display();
                ps
            };
            let mut ps = new_state(&source);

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
                    ps.finish_scan();
                }

                let fresh = new_state(&source);
                assert_eq!(ps.screen.line_count, fresh.screen.line_count, "step {step}");
                assert_eq!(ps.screen.tail_line, fresh.screen.tail_line);
                assert_eq!(ps.screen.max_line_length, fresh.screen.max_line_length);
                #[cfg(feature = "search")]
                assert_eq!(
                    ps.search_state.search_idx, fresh.search_state.search_idx,
                    "step {step}"
                );
                assert_eq!(ps.all_rows(), fresh.all_rows(), "step {step}");
            }
        }
    }

    #[test]
    fn refresh_falls_back_to_a_full_scan_when_the_source_shrinks() {
        let source = Arc::new(Mutex::new(numbered_source(50)));
        let mut ps = PagerState::new().unwrap();
        ps.screen.line_wrapping = false;
        ps.data_source = Box::new(source.clone());
        ps.reformat_display();
        assert_eq!(ps.screen.max_line_length, "line 49".len());

        source.lock().replace("only\n");
        ps.refresh_from_source();
        ps.finish_scan();
        assert_eq!(ps.all_rows(), ["only"]);
        assert_eq!(ps.screen.line_count, 1);
        assert_eq!(ps.screen.max_line_length, "only".len());
    }

    #[test]
    fn source_changed_tracks_appends() {
        let mut ps = PagerState::new().unwrap();
        // The shared Arc<Mutex<InMemorySource>> pattern a dynamic feed uses
        let source = Arc::new(Mutex::new(InMemorySource::new()));
        ps.data_source = Box::new(source.clone());

        // Nothing scanned yet: any append is a line-count change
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
        ps.finish_scan();
        assert!(!ps.source_changed(ps.data_source.as_ref()));
        source.lock().append("\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        ps.finish_scan();
        assert!(ps.screen.tail_line.is_none());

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
