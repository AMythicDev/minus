#![allow(dead_code)]

use crossterm::{
    cursor::MoveTo,
    execute, queue,
    terminal::{Clear, ClearType},
};

use std::{convert::TryInto, fmt::Display, io::Write};

use super::term;
use crate::{
    LineNumbers, PagerState,
    error::MinusError,
    minus_core,
    viewport::{ScrollAction, ScrollDir},
};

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
    let (dir, by) = match ps.viewport().scroll_action(moved) {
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

// The below functions are just a subset of functionality of the above draw_for_change function.
// Although, separate they are tightly coupled together.

/// Completely redraws the screen
///
/// The function will first print out the lines from the current upper mark. This is handled inside the [`write_lines`]
/// function.
///
/// Then it will check if there is any message to display.
///   - If there is one, it will display it at the prompt site
///   - If there isn't one, it will display the prompt in place of it
pub fn draw_full(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    super::term::move_cursor(out, 0, 0, false)?;
    queue!(out, Clear(ClearType::All))?;

    write_from_pagerstate(out, ps)?;

    let pager_rows: u16 = ps.rows.try_into().map_err(|_| MinusError::Conversion)?;

    if ps.show_prompt {
        write_prompt(out, &ps.displayed_prompt, pager_rows)?;
    }

    out.flush().map_err(MinusError::Draw)
}

/// Write the lines to the terminal
///
/// Note: Although this function can take any type that implements [`Write`] however it assumes that
/// it behaves like a terminal i.e it must set rows and cols in [`PagerState`].
/// If you want to write directly to a file without this preassumption, then use the [`write_lines`]
/// function.
///
/// `lines` is the sticky header, `frozen` rows long, followed by the rows of the page. At most
/// `rows - 1` of them are drawn, as one row at the bottom is the site for the prompt or any
/// message that may be sent.
#[allow(clippy::too_many_arguments)]
pub fn write_text_checked<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    frozen: usize,
    rows: usize,
    cols: usize,
    line_wrapping: bool,
    left_mark: usize,
    line_numbers: LineNumbers,
    total_line_count: usize,
) -> Result<(), MinusError> {
    let writable = rows.saturating_sub(1);
    let frozen = frozen.min(lines.len()).min(writable);
    let lines = &lines[..lines.len().min(writable)];

    term::move_cursor(out, 0, 0, false)?;
    term::clear_entire_screen(out, false)?;

    for display_lines in [&lines[..frozen], &lines[frozen..]] {
        write_lines(
            out,
            display_lines,
            cols,
            line_wrapping,
            left_mark,
            line_numbers.is_on(),
            total_line_count,
        )?;
    }
    Ok(())
}

pub fn write_from_pagerstate(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    ps.settle_view();
    let (header, content) = ps.render_screen();
    write_raw_lines(out, &header, Some("\r"))?;
    write_raw_lines(out, &content, Some("\r"))
}

pub fn write_lines<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    cols: usize,
    line_wrapping: bool,
    left_mark: usize,
    line_numbers: bool,
    line_count: usize,
) -> crate::Result {
    if line_wrapping {
        write_raw_lines(out, lines, Some("\r"))
    } else {
        write_lines_in_horizontal_scroll(out, lines, cols, left_mark, line_numbers, line_count)
    }
}

pub fn write_lines_in_horizontal_scroll<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    cols: usize,
    start: usize,
    line_numbers: bool,
    line_count: usize,
) -> crate::Result {
    for line in lines {
        let line_str = line.as_ref();
        let (first_end, second_start, second_end) =
            get_horizontal_scroll_bounds(line_str, cols, start, line_numbers, line_count);

        if start < line.as_ref().len() {
            if line_numbers {
                writeln!(
                    out,
                    "\r{}{}",
                    &line_str[0..first_end],
                    &line_str[second_start..second_end]
                )?;
            } else {
                writeln!(out, "\r{}", &line_str[second_start..second_end])?;
            }
        } else {
            writeln!(out, "\r")?;
        }
    }
    Ok(())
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
        (first_end, i, second_end)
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
        (0, i, resolved_end)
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
