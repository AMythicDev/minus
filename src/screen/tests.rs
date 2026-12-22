mod unterminated {
    use crate::screen::{FormatOpts, Rows, format_text_block};

    const fn get_format_opts_template(text: &'_ str) -> FormatOpts<'_, Rows> {
        FormatOpts {
            buffer: Vec::new(),
            text,
            #[cfg(feature = "search")]
            search_term: None,
            lines_count: 0,
            formatted_lines_count: 0,
            cols: 80,
            line_numbers: crate::LineNumbers::Disabled,
            line_wrapping: true,
        }
    }

    #[test]
    fn test_single_no_endline() {
        let append_style = format_text_block(get_format_opts_template("This is a line"));
        assert_eq!(1, append_style.num_unterminated);
    }

    #[test]
    fn test_single_endline() {
        let append_style = format_text_block(get_format_opts_template("This is a line\n"));
        assert_eq!(0, append_style.num_unterminated);
    }

    #[test]
    fn test_single_multi_newline() {
        let append_style = format_text_block(get_format_opts_template(
            "This is a line\nThis is another line\nThis is third line",
        ));
        assert_eq!(1, append_style.num_unterminated);
    }

    #[test]
    fn test_single_line_wrapping() {
        let mut fs = get_format_opts_template("This is a quite lengthy line");
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(2, append_style.num_unterminated);
    }

    #[test]
    fn test_single_endline_wrapping() {
        let mut fs = get_format_opts_template(
            "This is a quite lengthy line\nIt has three lines\nThis is
third line\n",
        );
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(0, append_style.num_unterminated);
    }
}

mod source_appends {
    use crate::source::InMemorySource;
    use crate::state::PagerState;

    fn state_with_source(cols: usize, chunks: &[&str]) -> PagerState {
        // Appends merge into an unterminated last line inside the source, mimicking a dynamic
        // feed. The full reformat then tracks the unterminated rows like the old append path.
        let mut source = InMemorySource::new();
        for chunk in chunks {
            source.append(chunk);
        }
        let mut ps = PagerState::new().unwrap();
        ps.cols = cols;
        ps.data_source = Box::new(source);
        ps.reformat_display();
        ps
    }

    #[test]
    fn merged_appends_track_unterminated() {
        let ps = state_with_source(80, &["This is a line. ", "This is another line"]);
        assert_eq!(1, ps.screen.unterminated);
    }

    #[test]
    fn merged_appends_terminated_by_newline() {
        let ps = state_with_source(80, &["This is a line. ", "This is another line\n"]);
        assert_eq!(0, ps.screen.unterminated);
    }

    #[test]
    fn clean_appends_are_not_unterminated() {
        let ps = state_with_source(80, &["This is a line\n", "This is another line\n"]);
        assert_eq!(0, ps.screen.unterminated);
    }

    #[test]
    fn wrapped_merge_terminated() {
        let ps = state_with_source(
            20,
            &[
                "This is a line. This is second line. ",
                "This is another line\n",
            ],
        );
        assert_eq!(0, ps.screen.unterminated);
    }

    #[test]
    fn wrapped_merge_unterminated() {
        let ps = state_with_source(
            20,
            &[
                "This is a line. This is second line. ",
                "This is third line",
            ],
        );
        assert_eq!(3, ps.screen.unterminated);
    }

    #[test]
    fn wrapped_merge_after_clean_first_line() {
        let ps = state_with_source(
            20,
            &[
                "This is a line.\n",
                "This is second line. ",
                "This is third line.",
            ],
        );
        assert_eq!(2, ps.screen.unterminated);
    }

    #[test]
    fn wrapped_additive_appends() {
        let ps = state_with_source(
            20,
            &[
                "This is a line. ",
                "This is second line. ",
                "This is third line",
            ],
        );
        assert_eq!(3, ps.screen.unterminated);
    }
}

mod sgr_wrap {
    use crate::LineNumbers;
    use crate::screen::format_line;

    fn rows(line: &str, cols: usize) -> Vec<String> {
        format_line(line, 1, 0, LineNumbers::Disabled, cols, true)
            .map(|r| r.row.into_owned())
            .collect()
    }

    #[test]
    fn style_carried_across_wrapped_rows() {
        let r = rows("\x1b[33maaaaaaaaaabbbbbbbbbb\x1b[0m", 10);
        assert_eq!(
            r,
            ["\x1b[33maaaaaaaaaa\x1b[0m", "\x1b[33mbbbbbbbbbb\x1b[0m"]
        );
    }

    #[test]
    fn plain_rows_untouched() {
        assert_eq!(
            rows("aaaaaaaaaabbbbbbbbbb", 10),
            ["aaaaaaaaaa", "bbbbbbbbbb"]
        );
    }

    #[test]
    fn style_not_leaked_after_reset() {
        let r = rows("\x1b[33maaaaaaaaaa\x1b[0mbbbbbbbbbb", 10);
        assert_eq!(r, ["\x1b[33maaaaaaaaaa\x1b[0m", "bbbbbbbbbb"]);
    }

    #[test]
    fn stacked_styles_carried() {
        let r = rows("\x1b[1m\x1b[31maaaaaaaaaabbbbbbbbbb", 10);
        assert_eq!(r[1], "\x1b[1m\x1b[31mbbbbbbbbbb\x1b[0m");
    }
}

mod layout {
    use crate::LineNumbers;
    use crate::screen::{format_line, visible_chars, wrapped_row_start_chars};

    #[test]
    fn gutter_and_wrap_width_match_formatted_rows() {
        let cols = 30;
        for digits in 1..=3 {
            let line = "x".repeat(200);
            let rows: Vec<String> =
                format_line(&line, digits, 0, LineNumbers::AlwaysOn, cols, true)
                    .map(|r| r.to_string())
                    .collect();
            assert!(rows.len() > 1);
            for row in &rows {
                let gutter = row.chars().take_while(|&c| c != 'x').count();
                let text = row.chars().filter(|&c| c == 'x').count();
                assert_eq!(gutter, LineNumbers::gutter_width(digits), "digits={digits}");
                assert!(
                    text <= LineNumbers::wrap_cols(cols, digits),
                    "digits={digits}"
                );
            }
        }
    }

    #[test]
    fn row_start_matches_formatted_rows() {
        let lines = [
            "aaaa bbbb cccc dddd eeee ffff gggg",
            "abcdefghijklmnopqrstuvwxyz0123456789",
            "\x1b[31mred red red red\x1b[0m plain plain plain",
            "hyphen-ated words-with-dashes everywhere",
        ];
        for line in lines {
            let rows: Vec<String> = format_line(line, 1, 0, LineNumbers::Disabled, 10, true)
                .map(|r| r.to_string())
                .collect();
            for (i, row) in rows.iter().enumerate() {
                let start = wrapped_row_start_chars(line, 10, i);
                let from_line: String = visible_chars(line).skip(start).collect();
                let expected: String = visible_chars(row).collect();
                assert!(
                    from_line.starts_with(&expected),
                    "{line:?} row {i}: {expected:?}"
                );
            }
        }
    }
}
