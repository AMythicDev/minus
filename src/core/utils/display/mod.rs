use crossterm::{
    cursor::MoveTo,
    execute, queue,
    terminal::{Clear, ClearType},
};

use std::{borrow::Cow, convert::TryInto, fmt::Display, io::Write};

use super::term;
use crate::{LineNumbers, PagerState, error::MinusError, minus_core};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ScrollDir {
    /// Content moves up, new rows appear at the bottom
    Down,
    /// Content moves down, new rows appear at the top
    Up,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScrollAction {
    /// Nothing to draw
    Unchanged,
    /// Redraw the whole screen
    Redraw,
    /// Scroll the terminal by `by` rows in `dir` and draw only the `by` rows that came in
    Scroll { dir: ScrollDir, by: usize },
}

/// How to show a view that moved by `moved` rows (negative is up) on a terminal that has
/// `writable_rows` rows above the prompt, `frozen` of them a sticky header
#[must_use]
pub const fn scroll_action(writable_rows: usize, frozen: usize, moved: isize) -> ScrollAction {
    let by = moved.unsigned_abs();
    if by == 0 {
        ScrollAction::Unchanged
    // The terminal scroll region would include the header, and a jump of a screen or more
    // leaves nothing to reuse
    } else if frozen > 0 || by >= writable_rows {
        ScrollAction::Redraw
    } else if moved > 0 {
        ScrollAction::Scroll {
            dir: ScrollDir::Down,
            by,
        }
    } else {
        ScrollAction::Scroll {
            dir: ScrollDir::Up,
            by,
        }
    }
}

/// Handles drawing of the screen after the view scrolled by `moved` rows (negative is up)
///
/// Refreshing the entire terminal can be costly, especially on high resolution displays and this cost can turns out to be
/// very high if that redrawing is required on every movement of the pager, even for small changes.
/// For a small scroll this has the terminal scroll its own contents and draws only the rows that
/// came into view.
pub fn draw_scroll(
    out: &mut impl Write,
    ps: &mut PagerState,
    moved: isize,
) -> Result<(), MinusError> {
    let (dir, by) = match scroll_action(ps.writable_rows(), ps.frozen_rows(), moved) {
        ScrollAction::Unchanged => return Ok(()),
        ScrollAction::Redraw => return draw_full(out, ps),
        ScrollAction::Scroll { dir, by } => (dir, by),
    };
    let view = ps.settle_view();
    let content = ps.content_rows();

    // The rows that came in: the last `by` of the page when scrolling down, else the first
    let from = match dir {
        ScrollDir::Down => {
            view.forward(
                ps.data_source.as_ref(),
                &ps.layout(),
                content.saturating_sub(by),
            )
            .0
        }
        ScrollDir::Up => view,
    };
    let rows = ps.render_rows(from, by);

    match dir {
        ScrollDir::Down => {
            // Scroll down `by` lines, and put the cursor one line above, where the old prompt would present.
            // Clear it off and start displaying new dta.
            queue!(out, crossterm::terminal::ScrollUp(by.try_into().unwrap()))?;
            term::move_cursor(
                out,
                0,
                ps.rows.saturating_sub(by + 1).try_into().unwrap(),
                false,
            )?;
            queue!(out, Clear(ClearType::CurrentLine))?;
        }
        ScrollDir::Up => {
            execute!(out, crossterm::terminal::ScrollDown(by.try_into().unwrap()))?;
            term::move_cursor(out, 0, 0, false)?;
        }
    }

    write_raw_lines(out, &rows, Some("\r"))?;

    if ps.show_prompt {
        super::display::write_prompt(out, &ps.displayed_prompt, ps.rows.try_into().unwrap())?;
    }
    out.flush()?;

    Ok(())
}

/// Write given text at the prompt site
pub fn write_prompt(out: &mut impl Write, text: &str, rows: u16) -> Result<(), MinusError> {
    write!(out, "{mv}\r{prompt}", mv = MoveTo(0, rows), prompt = text)?;
    out.flush()?;
    Ok(())
}

/// Completely redraws the screen
///
/// The function will first print out the sticky header, then the rows from the current view.
///
/// Then it will check if there is any message to display.
///   - If there is one, it will display it at the prompt site
///   - If there isn't one, it will display the prompt in place of it
pub fn draw_full(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    #[cfg(feature = "kitty_graphics")]
    for image in ps.images.iter_mut().filter(|i| !i.sent) {
        out.write_all(image.transmit.as_bytes())?;
        image.sent = true;
    }
    super::term::move_cursor(out, 0, 0, false)?;
    queue!(out, Clear(ClearType::All))?;

    write_from_pagerstate(out, ps)?;

    let pager_rows: u16 = ps.rows.try_into().map_err(|_| MinusError::Conversion)?;

    if ps.show_prompt {
        write_prompt(out, &ps.displayed_prompt, pager_rows)?;
    }

    out.flush().map_err(MinusError::Draw)
}

pub fn write_from_pagerstate(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    ps.settle_view();
    let (header, content) = ps.render_screen();
    write_raw_lines(out, &header, Some("\r"))?;
    write_raw_lines(out, &content, Some("\r"))
}

/// Cut `row` down to the columns that show with the text scrolled `left_mark` columns to the
/// left, keeping the line number gutter in front
#[must_use]
pub fn crop_for_horizontal_scroll(
    row: &str,
    cols: usize,
    left_mark: usize,
    line_numbers: bool,
    line_count: usize,
) -> Cow<'_, str> {
    let (first_end, second_start, second_end) =
        get_horizontal_scroll_bounds(row, cols, left_mark, line_numbers, line_count);

    if left_mark >= row.len() {
        Cow::Borrowed("")
    } else if line_numbers {
        format!("{}{}", &row[..first_end], &row[second_start..second_end]).into()
    } else {
        row[second_start..second_end].into()
    }
}

#[must_use]
pub fn get_horizontal_scroll_bounds(
    line: &str,
    cols: usize,
    start: usize,
    line_numbers: bool,
    line_count: usize,
) -> (usize, usize, usize) {
    // Length of the bold+reset sequence that wraps the line numbers
    let line_number_ascii_seq_len = if line_numbers { 8 } else { 0 };
    let line_number_padding = if line_numbers {
        LineNumbers::gutter_width(minus_core::utils::digits(line_count))
    } else {
        0
    };
    let shifted_start = if line_numbers {
        start + line_number_padding + line_number_ascii_seq_len
    } else {
        start
    };

    let end = if line_numbers {
        shifted_start
            + cols
                .saturating_sub(line_number_padding)
                .min(line.len().saturating_sub(shifted_start))
    } else {
        shifted_start + cols.min(line.len().saturating_sub(shifted_start))
    };

    if line_numbers {
        // make sure "line_number_padding + line_number_ascii_seq_len" not overflow
        let first_end = (line_number_padding + line_number_ascii_seq_len).min(line.len());
        // make sure "shifted_start" not downflow
        let second_start = shifted_start.min(line.len());
        // make sure end not overflow
        let second_end = end.min(line.len());

        // check char boundary, for example "▲" takes up 3 bytes,
        // we must promise that second_start points to the first
        // byte or the fourth byte;
        let mut i = second_start;
        while i < second_end && !line.is_char_boundary(i) {
            i += 1;
        }
        // The end must not cut a character either
        let mut end = second_end;
        while end > i && !line.is_char_boundary(end) {
            end -= 1;
        }
        (first_end, i, end)
    } else {
        // make sure "shifted_start" not overflow
        let resolved_start = shifted_start.min(line.len());
        // make sure end not overflow
        let resolved_end = end.min(line.len());

        // check char boundary like above
        let mut i = resolved_start;
        while i < resolved_end && !line.is_char_boundary(i) {
            i += 1;
        }
        let mut end = resolved_end;
        while end > i && !line.is_char_boundary(end) {
            end -= 1;
        }
        (0, i, end)
    }
}

/// Write lines to the the output
///
/// Outputs all the `lines` to `out` without any preassumption about terminals.
/// `initial` tells any extra text to be inserted before each line. For functions that use this
/// function over terminals, this should be set to `\r` to avoid broken display.
/// The `\r` resets the cursor to the start of the line.
pub fn write_raw_lines<L: Display>(
    out: &mut impl Write,
    lines: &[L],
    initial: Option<&str>,
) -> Result<(), MinusError> {
    for line in lines {
        writeln!(out, "{}{line}", initial.unwrap_or(""))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
