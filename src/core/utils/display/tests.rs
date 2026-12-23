#![allow(clippy::shadow_unrelated)]
#![allow(clippy::cast_possible_truncation)]
use super::{draw_full, draw_scroll, write_from_pagerstate, write_prompt};
use crate::{LineNumbers, PagerState, source::InMemorySource};
use std::fmt::Write;

// * In some places, where test lines are close to the row, 1 should be added
// to the rows because `write_lines` does care about the prompt

// The pager assumes 80 columns and 10 rows in tests
// Wherever the tests require this 80x10 configuration, no explicit assignment is done
// In other cases, the tests do set the their required values

#[test]
fn short_no_line_numbers() {
    let lines = "A line\nAnother line";
    let mut pager = PagerState::new().unwrap();

    pager.data_source = Box::new(InMemorySource::from(&lines));
    pager.reformat_display();

    let mut out = Vec::with_capacity(lines.len());

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\rA line\n\rAnother line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);

    let mut out = Vec::with_capacity(lines.len());
    pager.set_mark(pager.mark() + 1);

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    // The number of lines is less than 'rows' so 'upper_mark' will be 0 even
    // if we set it to 1. This is done because everything can be displayed without problems.
    assert_eq!(
        "\rA line\n\rAnother line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);
}

#[test]
fn long_no_line_numbers() {
    let lines = "A line\nAnother line\nThird line\nFourth line";

    // Displaying as much of the lines as possible from the start.
    let mut out = Vec::with_capacity(lines.len());
    let mut pager = PagerState::new().unwrap();
    // One extra line for prompt
    pager.rows = 4;
    pager.data_source = Box::new(InMemorySource::from(&lines));
    pager.reformat_display();

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\rA line\n\rAnother line\n\rThird line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);

    // This ensures that asking for a position other than 0 works.
    let mut out = Vec::with_capacity(lines.len());
    pager.data_source = Box::new(InMemorySource::from(
        "Another line\nThird line\nFourth line\nFifth line\n",
    ));
    pager.set_mark(1);
    pager.reformat_display();

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\rThird line\n\rFourth line\n\rFifth line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 1);

    // This test ensures that as much text as possible will be displayed, even
    // when less is asked for.
    let mut out = Vec::with_capacity(lines.len());
    pager.set_mark(2);

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\rThird line\n\rFourth line\n\rFifth line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 1);
}

#[test]
fn short_with_line_numbers() {
    let lines = "A line\nAnother line";

    let mut out = Vec::with_capacity(lines.len());
    let mut pager = PagerState::new().unwrap();
    pager.data_source = Box::new(InMemorySource::from(&lines));
    pager.line_numbers = LineNumbers::Enabled;
    pager.reformat_display();

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\r     1. A line\n\r     2. Another line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);

    let mut out = Vec::with_capacity(lines.len());
    pager.set_mark(1);
    pager.line_numbers = LineNumbers::AlwaysOn;

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    // The number of lines is less than 'rows' so 'upper_mark' will be 0 even
    // if we set it to 1. This is done because everything can be displayed without problems.
    assert_eq!(
        "\r     1. A line\n\r     2. Another line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);
}

#[test]
fn long_with_line_numbers() {
    let lines = "A line\nAnother line\nThird line\nFourth line";

    // Displaying as much of the lines as possible from the start.
    let mut out = Vec::with_capacity(lines.len());
    let mut pager = PagerState::new().unwrap();
    pager.rows = 4;
    pager.data_source = Box::new(InMemorySource::from(&lines));
    pager.line_numbers = LineNumbers::Enabled;
    pager.reformat_display();

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\r     1. A line\n\r     2. Another line\n\r     3. Third line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 0);

    // This ensures that asking for a position other than 0 works.
    let mut out = Vec::with_capacity(lines.len());
    pager.set_mark(1);

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\r     2. Another line\n\r     3. Third line\n\r     4. Fourth line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 1);

    // This test ensures that as much text as possible will be displayed, even
    // when less is asked for.
    let mut out = Vec::with_capacity(lines.len());
    pager.set_mark(2);

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    assert_eq!(
        "\r     2. Another line\n\r     3. Third line\n\r     4. Fourth line\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 1);
}

#[test]
fn big_line_numbers_are_padded() {
    let lines = {
        let mut l = String::with_capacity(450);
        for i in 0..110 {
            writeln!(&mut l, "L{i}").unwrap();
        }
        l
    };

    let mut out = Vec::with_capacity(lines.len());
    let mut pager = PagerState::new().unwrap();
    pager.rows = 11;
    pager.data_source = Box::new(InMemorySource::from(lines));
    pager.line_numbers = LineNumbers::AlwaysOn;
    pager.reformat_display();
    pager.set_mark(95);

    assert!(write_from_pagerstate(&mut out, &mut pager).is_ok());

    // The padding should have inserted a space before the numbers that are less than 100.
    assert_eq!(
        "\r      96. L95\n\r      97. L96\n\r      98. L97\n\r      99. L98\n\r     100. \
         L99\n\r     101. L100\n\r     102. L101\n\r     103. L102\n\r     104. L103\n\r     105. L104\n",
        String::from_utf8(out).expect("Should have written valid UTF-8")
    );
    assert_eq!(pager.mark(), 95);
}

#[test]
fn draw_wrapping_line_numbers() {
    let lines = (0..3)
        .map(|l| format!("Line {l}: This is the line who is {l}"))
        .collect::<Vec<String>>()
        .join("\n");

    let mut out = Vec::new();
    let mut pager = PagerState::new().unwrap();
    pager.data_source = Box::new(InMemorySource::from(lines));
    pager.cols = 30;
    pager.line_numbers = LineNumbers::Enabled;
    pager.reformat_display();
    pager.set_mark(2);

    assert!(draw_full(&mut out, &mut pager).is_ok());

    let written = String::from_utf8(out).expect("Should have written valid UTF-8");
    let expected = "     2. Line 1: This is the\n\r        line who is 1\n\r     3. Line 2: This is the\n\r        line who is 2";
    assert!(written.contains(expected));
}

#[test]
fn frozen_lines_stay_at_top_while_scrolling() {
    // The pager assumes a 80x10 terminal in tests
    let mut pager = PagerState::new().unwrap();
    pager.data_source = Box::new((0..20).fold(InMemorySource::new(), |mut s, i| {
        let _ = writeln!(s, "line {i:02}");
        s
    }));
    pager.reformat_display();
    pager.frozen_lines = 2;

    // Before any scrolling the header rows are shown followed by the content.
    let mut out = Vec::new();
    write_from_pagerstate(&mut out, &mut pager).unwrap();
    let rendered = String::from_utf8(out).expect("Should have written valid UTF-8");
    assert!(rendered.starts_with("\rline 00\n\rline 01\n"));
    // upper_mark is clamped to the frozen region so the header is not scrolled away
    assert_eq!(pager.mark(), 2);

    // After scrolling down the two frozen header rows must still be rendered first.
    pager.set_mark(6);
    let mut out = Vec::new();
    write_from_pagerstate(&mut out, &mut pager).unwrap();
    let rendered = String::from_utf8(out).expect("Should have written valid UTF-8");
    assert!(rendered.starts_with("\rline 00\n\rline 01\n"));
    assert!(rendered.contains("line 06\n"));
    // The header rows occupy 2 of the 9 writable rows, so 7 content rows are shown.
    let content_rows = rendered.lines().skip(2).count();
    assert_eq!(content_rows, 7);
}

#[test]
fn frozen_header_is_capped_to_viewport() {
    let mut pager = PagerState::new().unwrap();
    pager.rows = 6;
    pager.data_source = Box::new((0..20).fold(InMemorySource::new(), |mut s, i| {
        let _ = writeln!(s, "line {i:02}");
        s
    }));
    pager.reformat_display();
    pager.frozen_lines = 100;
    assert_eq!(pager.frozen_rows(), 5);
    assert_eq!(pager.content_rows(), 0);

    pager.set_mark(100);
    let mut out = Vec::new();
    write_from_pagerstate(&mut out, &mut pager).unwrap();
    let rendered = String::from_utf8(out).expect("Should have written valid UTF-8");
    let lines: Vec<_> = rendered.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], "\rline 00");
    assert_eq!(lines[4], "\rline 04");
    assert_eq!(pager.mark(), 19);
}

#[test]
fn frozen_wrapped_logical_lines_stay_together() {
    let mut pager = PagerState::new().unwrap();
    pager.rows = 8;
    pager.cols = 5;
    pager.data_source = Box::new(InMemorySource::from("abcdefghij\nk\nl\nm\n"));
    pager.reformat_display();
    pager.frozen_lines = 1;
    assert_eq!(pager.frozen_rows(), 2);

    let mut out = Vec::new();
    write_from_pagerstate(&mut out, &mut pager).unwrap();
    let rendered = String::from_utf8(out).expect("Should have written valid UTF-8");
    assert_eq!(rendered, "\rabcde\n\rfghij\n\rk\n\rl\n\rm\n");
}

#[test]
fn frozen_scroll_draw_skips_an_unchanged_view() {
    let mut pager = PagerState::new().unwrap();
    pager.data_source = Box::new((0..20).fold(InMemorySource::new(), |mut s, i| {
        let _ = writeln!(s, "line {i:02}");
        s
    }));
    pager.reformat_display();
    pager.frozen_lines = 2;
    pager.settle_view();
    assert_eq!(pager.mark(), 2);

    let mut out = Vec::new();
    let (moved, _) = pager.scroll_view(0);
    draw_scroll(&mut out, &mut pager, moved).unwrap();
    assert_eq!(out.len(), 0);

    let (moved, _) = pager.scroll_view(1);
    draw_scroll(&mut out, &mut pager, moved).unwrap();
    assert_ne!(out.len(), 0);
    assert_eq!(pager.mark(), 3);
}

mod draw_scroll_tests {
    use super::{draw_full, draw_scroll, write_prompt};
    use crate::source::InMemorySource;
    use crate::state::PagerState;
    use crossterm::{
        cursor::MoveTo,
        terminal::{Clear, ClearType, ScrollDown, ScrollUp},
    };
    use std::fmt::Write as FmtWrite;
    use std::io::Write as IOWrite;

    fn create_pager_state() -> PagerState {
        let lines = {
            let mut l = String::with_capacity(450);
            for i in 0..100 {
                writeln!(&mut l, "L{i}").unwrap();
            }
            l
        };
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(InMemorySource::from(lines));
        ps.reformat_display();
        ps.format_prompt();
        ps
    }

    /// Scroll the view by `by` rows and draw the change
    fn scroll_and_draw(ps: &mut PagerState, by: isize) -> Vec<u8> {
        let mut out = Vec::with_capacity(100);
        let (moved, _) = ps.scroll_view(by);
        draw_scroll(&mut out, ps, moved).unwrap();
        out
    }

    #[test]
    fn small_scrolldown() {
        let mut ps = create_pager_state();

        let mut res = Vec::new();
        write!(
            res,
            "{}{}{}",
            ScrollUp(3),
            MoveTo(0, ps.rows as u16 - 4),
            Clear(ClearType::CurrentLine)
        )
        .unwrap();
        for line in &ps.all_rows()[9..12] {
            writeln!(res, "\r{line}").unwrap();
        }
        write_prompt(&mut res, &ps.displayed_prompt, ps.rows as u16).unwrap();

        assert_eq!(scroll_and_draw(&mut ps, 3), res);
        assert_eq!(ps.mark(), 3);
    }

    #[test]
    fn a_screenful_or_more_redraws_everything() {
        let mut ps = create_pager_state();
        let out = scroll_and_draw(&mut ps, 50);

        let mut expected = create_pager_state();
        expected.set_mark(50);
        let mut res = Vec::new();
        draw_full(&mut res, &mut expected).unwrap();

        assert_eq!(out, res);
        assert_eq!(ps.mark(), 50);
    }

    #[test]
    fn no_overflow_change() {
        let mut ps = create_pager_state();
        // Fewer rows than the terminal has: there is nothing to scroll
        ps.data_source = Box::new(InMemorySource::from("L0\nL1\nL2\nL3\nL4\n"));
        ps.reformat_display();

        assert_eq!(scroll_and_draw(&mut ps, 10), Vec::<u8>::new());
    }

    #[test]
    fn small_scrollup() {
        let mut ps = create_pager_state();
        ps.set_mark(80);

        let mut res = Vec::new();
        write!(res, "{}{}", ScrollDown(2), MoveTo(0, 0)).unwrap();
        for line in &ps.all_rows()[78..80] {
            writeln!(res, "\r{line}").unwrap();
        }
        write_prompt(&mut res, &ps.displayed_prompt, ps.rows as u16).unwrap();

        assert_eq!(scroll_and_draw(&mut ps, -2), res);
        assert_eq!(ps.mark(), 78);
    }
}

mod scroll_action_tests {
    use super::super::{ScrollAction, ScrollDir, scroll_action};

    #[test]
    fn small_moves_use_the_terminal_scroll() {
        assert_eq!(scroll_action(9, 0, 0), ScrollAction::Unchanged);
        assert_eq!(
            scroll_action(9, 0, 2),
            ScrollAction::Scroll {
                dir: ScrollDir::Down,
                by: 2
            }
        );
        assert_eq!(
            scroll_action(9, 0, -8),
            ScrollAction::Scroll {
                dir: ScrollDir::Up,
                by: 8
            }
        );
    }

    #[test]
    fn a_screenful_or_a_header_redraws() {
        assert_eq!(scroll_action(9, 0, 9), ScrollAction::Redraw);
        assert_eq!(scroll_action(9, 0, -100), ScrollAction::Redraw);
        assert_eq!(scroll_action(9, 2, 1), ScrollAction::Redraw);
        assert_eq!(scroll_action(9, 2, 0), ScrollAction::Unchanged);
    }
}

mod horizontal_crop_tests {
    use super::super::crop_for_horizontal_scroll;

    #[test]
    fn crops_to_the_columns_after_the_left_mark() {
        assert_eq!(
            crop_for_horizontal_scroll("0123456789", 5, 2, false, 10),
            "23456"
        );
        assert_eq!(crop_for_horizontal_scroll("0123", 10, 0, false, 10), "0123");
        // The "▲" takes three bytes: the crop never cuts one in half, at either end
        assert_eq!(crop_for_horizontal_scroll("▲▲▲", 3, 1, false, 3), "");
        assert_eq!(crop_for_horizontal_scroll("▲▲▲", 6, 1, false, 3), "▲");
    }

    #[test]
    fn a_row_scrolled_out_of_sight_is_empty() {
        assert_eq!(crop_for_horizontal_scroll("abc", 5, 3, false, 1), "");
        assert_eq!(crop_for_horizontal_scroll("abc", 5, 30, false, 1), "");
    }
}

mod horizontal_scroll_bounds_tests {
    use super::super::get_horizontal_scroll_bounds;

    #[test]
    fn basic_bounds_no_line_numbers() {
        let line = "0123456789";
        let bounds = get_horizontal_scroll_bounds(line, 5, 2, false, 10);
        assert_eq!(bounds, (0, 2, 7));
    }

    #[test]
    fn basic_bounds_with_line_numbers() {
        let line = format!(
            "{:5}{}10.{} 0123456789",
            "",
            crossterm::style::Attribute::Bold,
            crossterm::style::Attribute::Reset
        );

        let bounds = get_horizontal_scroll_bounds(&line, 5, 2, true, 10);
        // left: (17, 19, 19)
        assert_eq!(bounds, (17, 19, 19));
    }

    #[test]
    fn non_ascii_bounds() {
        let line = "├── 0123456789";
        let bounds = get_horizontal_scroll_bounds(line, 5, 1, false, 10);
        assert_eq!(bounds, (0, 3, 6));
    }

    #[test]
    fn overflow_bounds() {
        let line = "0123";
        let bounds = get_horizontal_scroll_bounds(line, 10, 0, false, 10);
        assert_eq!(bounds, (0, 0, 4));
    }
}
