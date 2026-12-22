mod unterminated {
    use crate::screen::{FormatOpts, Rows, format_text_block};

    const fn get_append_opts_template(text: &'_ str) -> FormatOpts<'_, Rows> {
        FormatOpts {
            buffer: Vec::new(),
            text,
            attachment: None,
            #[cfg(feature = "search")]
            search_term: None,
            lines_count: 0,
            formatted_lines_count: 0,
            cols: 80,
            line_numbers: crate::LineNumbers::Disabled,
            prev_unterminated: 0,
            line_wrapping: true,
        }
    }

    #[test]
    fn test_single_no_endline() {
        let append_style = format_text_block(get_append_opts_template("This is a line"));
        assert_eq!(1, append_style.num_unterminated);
    }

    #[test]
    fn test_single_endline() {
        let append_style = format_text_block(get_append_opts_template("This is a line\n"));
        assert_eq!(0, append_style.num_unterminated);
    }

    #[test]
    fn test_single_multi_newline() {
        let append_style = format_text_block(get_append_opts_template(
            "This is a line\nThis is another line\nThis is third line",
        ));
        assert_eq!(1, append_style.num_unterminated);
    }

    #[test]
    fn test_single_line_wrapping() {
        let mut fs = get_append_opts_template("This is a quite lengthy line");
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(2, append_style.num_unterminated);
    }

    #[test]
    fn test_single_endline_wrapping() {
        let mut fs = get_append_opts_template(
            "This is a quite lengthy line\nIt has three lines\nThis is
third line\n",
        );
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(0, append_style.num_unterminated);
    }

    #[test]
    fn test_multi_endline() {
        let append_style = format_text_block(get_append_opts_template("This is a line. "));
        assert_eq!(1, append_style.num_unterminated);

        let mut fs = get_append_opts_template("This is another line\n");
        fs.prev_unterminated = append_style.num_unterminated;
        fs.attachment = Some("This is a line. ");

        let append_style = format_text_block(fs);
        assert_eq!(0, append_style.num_unterminated);
    }

    #[test]
    fn test_multi_wrapping() {
        let mut fs = get_append_opts_template("This is a line. This is second line. ");
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(2, append_style.num_unterminated);

        let mut fs = get_append_opts_template("This is another line\n");
        fs.cols = 20;
        fs.prev_unterminated = append_style.num_unterminated;
        fs.attachment = Some("This is a line. This is second line");

        let append_style = format_text_block(fs);
        assert_eq!(0, append_style.num_unterminated);
    }

    #[test]
    fn test_multi_wrapping_last_continued() {
        let mut fs = get_append_opts_template("This is a line.\nThis is second line. ");
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(1, append_style.num_unterminated);

        let mut fs = get_append_opts_template("This is third line.");
        fs.cols = 20;
        fs.prev_unterminated = append_style.num_unterminated;
        fs.attachment = Some("This is second line. ");
        fs.lines_count = 1;
        fs.formatted_lines_count = 2;

        let append_style = format_text_block(fs);

        assert_eq!(2, append_style.num_unterminated);
    }

    #[test]
    fn test_multi_wrapping_additive() {
        let mut fs = get_append_opts_template("This is a line. ");
        fs.cols = 20;
        let append_style = format_text_block(fs);
        assert_eq!(1, append_style.num_unterminated);

        let mut fs = get_append_opts_template("This is second line. ");
        fs.cols = 20;
        fs.prev_unterminated = append_style.num_unterminated;
        fs.attachment = Some("This is a line. ");

        let append_style = format_text_block(fs);
        assert_eq!(2, append_style.num_unterminated);

        let mut fs = get_append_opts_template("This is third line");
        fs.cols = 20;
        fs.prev_unterminated = append_style.num_unterminated;
        fs.attachment = Some("This is a line. This is second line. ");
        let append_style = format_text_block(fs);

        assert_eq!(3, append_style.num_unterminated);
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
