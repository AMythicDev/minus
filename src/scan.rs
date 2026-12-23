//! The scan: a pass over the source that runs in slices

use crate::{
    LineNumbers,
    cursor::ViewCursor,
    minus_core::{
        CommandQueue,
        commands::{Command, IoCommand},
    },
    screen::{RowLayout, ScanStats, Screen, scan_range},
    source::DataSource,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

/// Lines scanned between two checks of the clock
const SCAN_CHUNK: usize = 512;
/// How long one slice of a scan may take, so keys are handled in between
#[cfg(feature = "dynamic_output")]
pub const SCAN_SLICE: Duration = Duration::from_millis(10);
/// Least time between two redraws of the prompt while a scan runs
const SCAN_REDRAW: Duration = Duration::from_millis(100);
/// The frames of the indicator shown while a search looks for its first match
#[cfg(feature = "search")]
pub const SEARCH_SPINNER: [char; 4] = ['|', '/', '-', '\\'];

/// What a scan reads and writes, borrowed from the pager for the length of a step
pub struct ScanCtx<'a> {
    pub source: &'a dyn DataSource,
    pub line_numbers: LineNumbers,
    pub cols: usize,
    #[cfg(feature = "search")]
    pub view: ViewCursor,
    pub screen: &'a mut Screen,
    #[cfg(feature = "search")]
    pub search: &'a mut crate::state::SearchState,
}

#[cfg(feature = "search")]
#[derive(Default)]
pub struct SearchScan {
    /// Move to the first match at or after the view as soon as one is found
    pub jump: bool,
    /// Whether the prompt says it is searching: the job finds the matches from scratch
    pub searching: bool,
    /// Whether it is scanning the part before the view
    wrapped: bool,
    /// The matches before the view, put in front of the others when the scan is done
    wrapped_idx: Vec<ViewCursor>,
    /// How many times the prompt was redrawn during the scan, which turns the spinner
    pub ticks: usize,
}

/// A pass over the source that runs in slices
///
/// It learns what only a look at the whole text can tell (the longest line, the rows matching
/// a search) and nothing the screen needs to be drawn, so the view never waits for it. A full
/// job starts at the view's line and then wraps around to the lines before it, so a search
/// finds the match after the view first.
pub struct ScanJob {
    next_line: usize,
    /// End of the part being scanned
    end_line: usize,
    /// The part to scan when this one is done
    then: Option<Range<usize>>,
    /// The number of lines the job is laid out for, which sets the width of the line numbers
    line_count: usize,
    #[cfg(feature = "search")]
    pub search: SearchScan,
    pub last_redraw: Instant,
}

impl ScanJob {
    pub fn new(range: Range<usize>, then: Option<Range<usize>>, line_count: usize) -> Self {
        Self {
            next_line: range.start,
            end_line: range.end,
            then,
            line_count,
            #[cfg(feature = "search")]
            search: SearchScan::default(),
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
                self.search.wrapped = true;
            }
        }
    }

    const fn is_done(&self) -> bool {
        self.next_line >= self.end_line && self.then.is_none()
    }

    /// Scan for up to `budget` (everything when `None`) and queue the redraws that are due
    ///
    /// Returns whether the job is finished and where the view has to move to, if it does.
    pub fn step(
        &mut self,
        ctx: &mut ScanCtx<'_>,
        budget: Option<Duration>,
        command_queue: &mut CommandQueue,
    ) -> (bool, Option<ViewCursor>) {
        let started = Instant::now();
        #[cfg_attr(not(feature = "search"), allow(unused_mut))]
        let mut jump = None;
        loop {
            self.advance();
            if self.is_done() {
                break;
            }
            let to = (self.next_line + SCAN_CHUNK).min(self.end_line);
            self.scan_chunk(ctx, to);
            self.next_line = to;
            #[cfg(feature = "search")]
            {
                jump = jump.or_else(|| self.jump_to_match(ctx));
                // Past the cap nothing is learnt but the longest line, which only a text that
                // is not wrapped needs
                if ctx.search.matches_capped && ctx.screen.line_wrapping {
                    self.next_line = self.end_line;
                    self.then = None;
                }
            }
            if budget.is_some_and(|b| started.elapsed() >= b) {
                break;
            }
        }

        if jump.is_some() {
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        let done = self.is_done();
        #[cfg(feature = "search")]
        if done {
            self.finish(ctx, command_queue);
        }
        if done || self.last_redraw.elapsed() >= SCAN_REDRAW {
            self.last_redraw = Instant::now();
            #[cfg(feature = "search")]
            {
                self.search.ticks += 1;
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        (done, jump)
    }

    /// Scan lines `self.next_line..to` into the screen's statistics
    #[cfg_attr(not(feature = "search"), allow(clippy::needless_pass_by_ref_mut))]
    fn scan_chunk(&mut self, ctx: &mut ScanCtx<'_>, to: usize) {
        let layout = RowLayout::new(
            ctx.line_numbers,
            ctx.cols,
            ctx.screen.line_wrapping,
            self.line_count,
            #[cfg(feature = "search")]
            ctx.search.search_term.as_ref(),
        );
        let mut stats = ScanStats {
            max_line_length: ctx.screen.max_line_length,
            #[cfg(feature = "search")]
            matches: Vec::new(),
        };
        scan_range(ctx.source, &layout, self.next_line, to, &mut stats);
        ctx.screen.max_line_length = stats.max_line_length;
        #[cfg(feature = "search")]
        {
            // Keep the matches of a chunk, up to `max_matches`
            let mut found = stats.matches;
            let kept = ctx.search.search_idx.len() + self.search.wrapped_idx.len();
            let room = ctx.search.max_matches.saturating_sub(kept);
            if found.len() > room {
                found.truncate(room);
                ctx.search.matches_capped = true;
            }
            if self.search.wrapped {
                self.search.wrapped_idx.append(&mut found);
            } else {
                ctx.search.search_idx.append(&mut found);
            }
        }
    }

    /// The first match at or after the view, once there is one
    #[cfg(feature = "search")]
    fn jump_to_match(&mut self, ctx: &mut ScanCtx<'_>) -> Option<ViewCursor> {
        if !self.search.jump {
            return None;
        }
        let idx = &ctx.search.search_idx;
        // Past the end the search wraps to the first match, which the scan has seen by the time
        // it is back at the start
        let found = idx
            .get(idx.partition_point(|at| *at < ctx.view))
            .or_else(|| self.search.wrapped_idx.first())
            .copied()?;
        self.search.jump = false;
        ctx.search.current_match = Some(found);
        ctx.search.current_index = None;
        Some(found)
    }

    /// Wrap up a job whose lines are all scanned
    #[cfg(feature = "search")]
    fn finish(&mut self, ctx: &mut ScanCtx<'_>, command_queue: &mut CommandQueue) {
        // The part before the view sorts first. The view's own line was scanned in both
        // parts, so its rows are there twice.
        let idx = &mut ctx.search.search_idx;
        idx.splice(0..0, self.search.wrapped_idx.drain(..));
        idx.dedup();

        if self.search.jump {
            command_queue.push_back(Command::SendMessage("Pattern not found".to_string()));
        }
        // Now that every match is known, so is the number of the current one. Past the cap
        // the matches before the view were not kept, so it is not known.
        let at = ctx.search.current_match.unwrap_or(ctx.view);
        ctx.search.current_index = (!idx.is_empty() && !ctx.search.matches_capped)
            .then(|| idx.partition_point(|m| *m < at));
    }
}
