mod source_reformat {
    use crate::source::InMemorySource;
    use crate::state::PagerState;

    fn source_from_chunks(chunks: &[&str]) -> InMemorySource {
        let source = InMemorySource::new();
        for chunk in chunks {
            source.append(chunk);
        }
        source
    }

    #[test]
    fn sequential_appends_merge_into_one_line() {
        const TEXT1: &str = "This is a line.";
        const TEXT2: &str = " This is a follow up line";
        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source_from_chunks(&[TEXT1, TEXT2]));
        ps.reformat_display();
        assert_eq!(ps.all_rows(), vec![format!("{TEXT1}{TEXT2}")]);
    }

    #[test]
    fn sequential_terminated_lines() {
        const TEXT1: &str = "This is a line.";
        const TEXT2: &str = " This is a follow up line";

        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source_from_chunks(&[
            &format!("{TEXT1}\n"),
            &format!("{TEXT2}\n"),
        ]));
        ps.reformat_display();

        assert_eq!(ps.all_rows(), vec![TEXT1.to_string(), TEXT2.to_string()]);
    }

    #[test]
    fn crlf_write() {
        const LINES: [&str; 4] = [
            "hello,\n",
            "this is ",
            "a test\r\n",
            "of weird line endings",
        ];

        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source_from_chunks(&LINES));
        ps.reformat_display();

        assert_eq!(
            ps.all_rows(),
            vec![
                "hello,".to_string(),
                "this is a test".to_string(),
                "of weird line endings".to_string()
            ]
        );
    }

    #[test]
    fn unusual_whitespace() {
        const LINES: [&str; 4] = [
            "This line has trailing whitespace      ",
            "     This has leading whitespace\n",
            "   This has whitespace on both sides   ",
            "Andthishasnone",
        ];

        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(source_from_chunks(&LINES));
        ps.reformat_display();

        assert_eq!(
            ps.all_rows(),
            vec![
                "This line has trailing whitespace           This has leading whitespace",
                "   This has whitespace on both sides   Andthishasnone"
            ]
        );
    }

    #[test]
    fn appends_with_newlines_wrap() {
        const LINES: [&str; 3] = [
            "this is a normal line with no newline",
            "this is an appended line with a newline\n",
            "and this is a third line",
        ];

        let mut ps = PagerState::new().unwrap();
        // For the purpose of testing wrapping while formatting appended strs
        ps.cols = 15;
        ps.data_source = Box::new(source_from_chunks(&LINES));
        ps.reformat_display();

        assert_eq!(
            ps.all_rows(),
            vec![
                "this is a",
                "normal line",
                "with no",
                "newlinethis is",
                "an appended",
                "line with a",
                "newline",
                "and this is a",
                "third line"
            ]
        );
    }

    #[test]
    fn incremental_appends_with_reformat() {
        const LINES: [&str; 4] = [
            "this is a line",
            " and this is another",
            " and this is yet another\n",
            "and this should be on a newline",
        ];

        let mut ps = PagerState::new().unwrap();
        let source = source_from_chunks(&[LINES[0]]);
        ps.data_source = Box::new(source.clone());

        ps.reformat_display();
        assert_eq!(ps.all_rows(), vec![LINES[0].to_owned()]);

        source.append(LINES[1]);
        ps.reformat_display();

        let line = LINES[..2].join("");
        assert_eq!(ps.all_rows(), vec![line]);

        source.append(LINES[2]);
        ps.reformat_display();

        let mut line = LINES[..3].join("");
        line.pop();
        assert_eq!(ps.all_rows(), vec![line]);

        source.append(LINES[3]);
        ps.reformat_display();

        let joined = LINES.join("");
        assert_eq!(
            ps.all_rows(),
            joined
                .lines()
                .map(ToString::to_string)
                .collect::<Vec<String>>()
        );
    }

    #[test]
    fn multiple_newlines() {
        const TEST: &str = "This\n\n\nhas many\n newlines\n";

        let mut ps = PagerState::new().unwrap();
        ps.data_source = Box::new(InMemorySource::from(TEST));
        ps.reformat_display();

        assert_eq!(
            ps.all_rows(),
            TEST.lines()
                .map(ToString::to_string)
                .collect::<Vec<String>>()
        );
    }
}

// Test exit callbacks function
#[cfg(feature = "dynamic_output")]
#[test]
fn exit_callback() {
    use crate::PagerState;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, atomic::AtomicBool};

    let mut ps = PagerState::new().unwrap();
    let exited = Arc::new(AtomicBool::new(false));
    let exited_within_callback = exited.clone();
    ps.exit_callbacks.push(Box::new(move || {
        exited_within_callback.store(true, Ordering::Relaxed);
    }));
    ps.exit();

    assert!(exited.load(Ordering::Relaxed));
}

mod emit_events {
    // Check functions emit correct events on function calls
    use crate::{LineNumbers, Pager, minus_core::commands::Command, source::InMemorySource};

    const TEST_STR: &str = "This is sample text";

    #[test]
    fn set_data_source() {
        let pager = Pager::new();
        pager
            .set_data_source(InMemorySource::from(TEST_STR))
            .unwrap();
        assert!(matches!(
            pager.rx.try_recv().unwrap(),
            Command::SetDataSource(_)
        ));
    }

    #[test]
    fn set_prompt() {
        let pager = Pager::new();
        pager.set_prompt(TEST_STR).unwrap();
        assert_eq!(
            Command::SetPrompt(TEST_STR.to_string()),
            pager.rx.try_recv().unwrap()
        );
    }

    #[test]
    fn send_message() {
        let pager = Pager::new();
        pager.send_message(TEST_STR).unwrap();
        assert_eq!(
            Command::SendMessage(TEST_STR.to_string()),
            pager.rx.try_recv().unwrap()
        );
    }

    #[test]
    #[cfg(feature = "static_output")]
    fn set_run_no_overflow() {
        let pager = Pager::new();
        pager.set_run_no_overflow(false).unwrap();
        assert_eq!(
            Command::SetRunNoOverflow(false),
            pager.rx.try_recv().unwrap()
        );
    }

    #[test]
    fn set_line_numbers() {
        let pager = Pager::new();
        pager.set_line_numbers(LineNumbers::Enabled).unwrap();
        assert_eq!(
            Command::SetLineNumbers(LineNumbers::Enabled),
            pager.rx.try_recv().unwrap()
        );
    }

    #[test]
    fn set_output_sink() {
        let pager = Pager::new();
        pager.set_output_sink(std::io::stderr()).unwrap();
        assert_eq!(
            Command::SetOutputSink(Box::new(std::io::stderr())),
            pager.rx.try_recv().unwrap()
        );
    }
}

mod output_sink {
    use crate::{OutputSink, Pager, PagerState};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct MockSink {
        buffer: Arc<Mutex<Vec<u8>>>,
        is_tty: bool,
    }

    impl std::io::Write for MockSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.buffer.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl OutputSink for MockSink {
        fn is_tty(&self) -> bool {
            self.is_tty
        }
    }

    #[test]
    fn test_custom_output_sink_in_pagerstate() {
        let sink = MockSink {
            buffer: Arc::new(Mutex::new(Vec::new())),
            is_tty: true,
        };

        let pager = Pager::new();
        pager.set_output_sink(sink).unwrap();

        let ps = PagerState::generate_initial_state(&pager.rx).unwrap();
        assert!(ps.output_sink.lock().is_tty());
    }
}

mod selection_copy {
    use crate::state::PagerState;

    fn copy(text: &str, cols: usize, a: (usize, usize), b: (usize, usize)) -> String {
        let mut ps = PagerState::new().unwrap();
        ps.cols = cols;
        ps.data_source = Box::new(crate::source::InMemorySource::from(text));
        ps.reformat_display();
        ps.selection_anchor = Some(ps.sel(a.0, a.1));
        ps.selection = Some(ps.sel(b.0, b.1));
        ps.extract_selection().unwrap()
    }

    #[test]
    fn ignores_escape_codes() {
        assert_eq!(
            copy("\x1b[31mhello\x1b[0m world\n", 80, (0, 0), (0, 4)),
            "hello"
        );
        assert_eq!(
            copy("\x1b[31mhello\x1b[0m world\n", 80, (0, 3), (0, 7)),
            "lo wo"
        );
    }

    #[test]
    fn dropped_break_space() {
        assert_eq!(copy("aaaaaaaaa bbbbbbbbb\n", 10, (1, 0), (1, 2)), "bbb");
    }

    #[test]
    fn wrapped_with_escapes() {
        assert_eq!(
            copy("\x1b[33maaaaaaaaa bbbbbbbbb\x1b[0m\n", 10, (1, 0), (1, 2)),
            "bbb"
        );
    }

    #[test]
    fn with_line_numbers() {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 20;
        ps.line_numbers = crate::LineNumbers::AlwaysOn;
        ps.data_source = Box::new(crate::source::InMemorySource::from(
            "aaaaaaaaa bbbbbbbbb ccccccccc\n",
        ));
        ps.reformat_display();
        let rows = ps.all_rows().len();
        assert!(rows > 1, "line should wrap: {:?}", ps.all_rows());
        ps.selection_anchor = Some(ps.sel(rows - 1, 0));
        ps.selection = Some(ps.sel(rows - 1, 2));
        assert_eq!(ps.extract_selection().unwrap(), "ccc");
    }

    #[test]
    fn hard_broken_word_and_hyphen() {
        // long word is split mid-word, hyphenated word is split after '-'; neither drops a char
        assert_eq!(copy("aaaaaaaaaabbbbbbbbbb\n", 10, (1, 0), (1, 2)), "bbb");
        assert_eq!(copy("aaaaaa-bbbbbbbbbb\n", 10, (1, 0), (1, 2)), "bbb");
    }
}

mod line_numbers {
    use crate::LineNumbers::{AlwaysOff, AlwaysOn, Disabled, Enabled};

    #[test]
    fn not() {
        assert_eq!(AlwaysOn, !AlwaysOn);
        assert_eq!(AlwaysOff, !AlwaysOff);
        assert_eq!(Enabled, !Disabled);
        assert_eq!(Disabled, !Enabled);
    }

    #[test]
    fn invertible() {
        assert!(!AlwaysOn.is_invertible());
        assert!(!AlwaysOff.is_invertible());
        assert!(Enabled.is_invertible());
        assert!(Disabled.is_invertible());
    }
}

mod state {
    use crate::{LineNumbers, cursor::ViewCursor, source::InMemorySource, state::PagerState};

    use std::fmt::Write as _;

    use std::time::Duration;

    fn numbered_source(lines: usize) -> InMemorySource {
        let source = InMemorySource::new();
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
    fn the_prompt_and_the_header_take_rows_from_the_content() {
        let mut ps = state_for(numbered_source(50));
        ps.rows = 10;
        assert_eq!((ps.writable_rows(), ps.content_rows()), (9, 9));
        ps.frozen_lines = 2;
        assert_eq!(ps.content_rows(), 7);
        ps.frozen_lines = 100;
        assert_eq!(ps.content_rows(), 0, "the header can't eat the prompt");
        ps.rows = 0;
        assert_eq!((ps.writable_rows(), ps.content_rows()), (0, 0));
    }

    #[test]
    fn dragging_a_selection_to_an_edge_scrolls() {
        let mut ps = state_for(numbered_source(50));
        ps.rows = 10;
        ps.frozen_lines = 2;
        assert_eq!(ps.drag_scroll(2), (-1, 2), "top edge scrolls up");
        assert_eq!(ps.drag_scroll(9), (1, 8), "bottom edge scrolls down");
        assert_eq!(ps.drag_scroll(5), (0, 5), "inside does nothing");

        ps.frozen_lines = 0;
        assert_eq!(ps.drag_scroll(0), (-1, 0));
        ps.rows = 1;
        assert_eq!(ps.drag_scroll(3), (0, 3), "no content rows");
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
    fn the_prompt_says_a_search_is_looking_until_it_is_done() {
        let mut ps = searching("need(le)");
        ps.begin_search_rescan();
        // Straight away, before anything was scanned
        assert!(
            ps.displayed_prompt.contains(" searching | "),
            "{}",
            ps.displayed_prompt
        );

        // The spinner turns with each redraw of the prompt
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        for frame in ["/", "-", "\\", "|"] {
            ps.age_scan_redraw();
            ps.step_scan(Some(Duration::ZERO), &mut queue);
            assert!(
                ps.displayed_prompt
                    .contains(&format!(" searching {frame} ")),
                "{}",
                ps.displayed_prompt
            );
        }

        // Finding the first match doesn't change it: numbers that would still change are not
        // shown. It keeps spinning until the scan is done.
        while ps.view == ViewCursor::TOP {
            ps.step_scan(Some(Duration::ZERO), &mut queue);
        }
        assert!(ps.scan_job.is_some());
        assert!(
            ps.displayed_prompt.contains("searching"),
            "{}",
            ps.displayed_prompt
        );
        assert!(
            !ps.displayed_prompt.contains('?'),
            "{}",
            ps.displayed_prompt
        );

        // Then the result takes its place
        ps.finish_scan_with(&mut queue);
        assert!(
            ps.displayed_prompt.contains(" 1/1 "),
            "{}",
            ps.displayed_prompt
        );
        assert!(!ps.displayed_prompt.contains("searching"));
    }

    #[test]
    #[cfg(feature = "search")]
    fn a_search_that_finds_nothing_does_not_leave_the_indicator_behind() {
        let mut ps = searching("abs(ent)");
        ps.begin_search_rescan();
        assert!(ps.displayed_prompt.contains(" searching "));
        ps.finish_scan();
        assert!(
            !ps.displayed_prompt.contains("searching"),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn scrolling_away_from_a_running_search_keeps_the_indicator_until_it_is_done() {
        let mut ps = searching("need(le)");
        ps.begin_search_rescan();
        ps.scroll_view(3);
        ps.format_prompt();
        assert!(
            ps.displayed_prompt.contains("searching"),
            "the matches are still being found: {}",
            ps.displayed_prompt
        );
        ps.finish_scan();
        assert!(
            !ps.displayed_prompt.contains("searching"),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn growth_while_a_search_is_shown_does_not_bring_the_indicator_back() {
        let mut ps = searching("line [0-9]*0 ");
        ps.begin_search_rescan();
        ps.finish_scan();
        let before = ps.displayed_prompt.clone();
        assert!(before.contains('/') && !before.contains("searching"));

        // New lines are scanned for matches in the background without a spinner
        let source = InMemorySource::from(format!("{}line 30 \n", "x\n".repeat(20)));
        ps.data_source = Box::new(source.clone());
        ps.begin_rescan();
        ps.finish_scan();
        source.append("line 40 \n");
        ps.refresh_from_source();
        assert!(ps.scan_job.is_some());
        ps.format_prompt();
        assert!(
            !ps.displayed_prompt.contains("searching"),
            "{}",
            ps.displayed_prompt
        );
    }

    #[test]
    fn a_scan_that_is_not_a_search_shows_no_indicator() {
        let mut ps = long_state();
        ps.screen.line_wrapping = false;
        ps.begin_rescan();
        assert!(ps.scan_job.is_some());
        assert!(
            !ps.displayed_prompt.contains("searching"),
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
    fn the_match_number_is_shown_when_the_scan_is_done() {
        let mut ps = searching("line [0-9]*0 ");
        ps.begin_search_rescan();
        let mut queue = crate::minus_core::CommandQueue::new_zero();
        ps.step_scan(Some(Duration::ZERO), &mut queue);
        // No numbers while the scan runs, as they could still change
        assert!(
            ps.displayed_prompt.contains("searching"),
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
            let source = InMemorySource::new();
            let new_state = |source: &InMemorySource| {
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
                source.append(&chunk);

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
        let source = numbered_source(50);
        let mut ps = PagerState::new().unwrap();
        ps.screen.line_wrapping = false;
        ps.data_source = Box::new(source.clone());
        ps.reformat_display();
        assert_eq!(ps.screen.max_line_length, "line 49".len());

        source.replace("only\n");
        ps.refresh_from_source();
        ps.finish_scan();
        assert_eq!(ps.all_rows(), ["only"]);
        assert_eq!(ps.screen.line_count, 1);
        assert_eq!(ps.screen.max_line_length, "only".len());
    }

    #[test]
    fn source_changed_tracks_appends() {
        let mut ps = PagerState::new().unwrap();
        // The shared InMemorySource pattern a dynamic feed uses
        let source = InMemorySource::new();
        ps.data_source = Box::new(source.clone());

        // Nothing scanned yet: any append is a line-count change
        assert!(!ps.source_changed(ps.data_source.as_ref()));
        source.append("abc\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));

        ps.reformat_display();
        // Idle with a terminated tail: nothing can change without growing the count
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Appending a new line grows the count
        source.append("def");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.reformat_display();
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Appending into the open tail without a newline changes only the tail
        source.append("ghi");
        assert!(ps.source_changed(ps.data_source.as_ref()));

        // Terminating the tail changes it too
        source.append("\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.reformat_display();
        assert!(!ps.source_changed(ps.data_source.as_ref()));

        // Terminating a tail whose text stays the same is a change too
        source.append("jkl");
        ps.refresh_from_source();
        ps.finish_scan();
        assert!(!ps.source_changed(ps.data_source.as_ref()));
        source.append("\n");
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        ps.finish_scan();
        assert!(ps.screen.tail_line.is_none());

        // A complete source short-circuits the check
        source.finish();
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
