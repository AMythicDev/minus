mod scan {
    use crate::screen::{RowLayout, ScanStats, rows_from, scan_range};
    use crate::source::{DataSource, InMemorySource};
    use crate::{LineNumbers, ViewCursor};

    const TEXT: &str = "short\n\
        This is a quite lengthy line that wraps\n\
        \n\
        ▲▼ multibyte characters also wrap when they have to\n\
        last line is not terminated";

    fn layout(
        source: &dyn DataSource,
        cols: usize,
        line_numbers: LineNumbers,
    ) -> RowLayout<'static> {
        RowLayout::new(
            line_numbers,
            cols,
            true,
            source.line_count(),
            #[cfg(feature = "search")]
            None,
        )
    }

    fn all_rows(source: &dyn DataSource, layout: &RowLayout<'_>) -> Vec<(ViewCursor, String)> {
        rows_from(source, layout, ViewCursor::TOP, usize::MAX)
    }

    #[test]
    fn rows_know_the_line_they_belong_to() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, LineNumbers::Disabled);
        let rows = all_rows(&source, &layout);

        assert_eq!(rows.len(), 10);
        let starts: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (at, _))| at.row == 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(starts, [0, 1, 4, 5, 8]);
        assert_eq!(rows[2].0, ViewCursor { line: 1, row: 1 });

        let mut seen = ScanStats::default();
        scan_range(&source, &layout, 0, layout.line_count, &mut seen);
        assert_eq!(
            seen.max_line_length,
            "▲▼ multibyte characters also wrap when they have to".len()
        );
    }

    #[test]
    fn empty_source_has_no_rows() {
        let source = InMemorySource::new();
        let layout = layout(&source, 20, LineNumbers::Disabled);
        assert_eq!(all_rows(&source, &layout), []);
        let mut stats = ScanStats::default();
        scan_range(&source, &layout, 0, 5, &mut stats);
        assert_eq!(stats.max_line_length, 0);
    }

    #[test]
    fn a_scan_in_pieces_and_any_order_equals_one_pass() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, LineNumbers::Disabled);
        let mut whole = ScanStats::default();
        scan_range(&source, &layout, 0, 5, &mut whole);

        let mut pieces = ScanStats::default();
        scan_range(&source, &layout, 3, 5, &mut pieces);
        scan_range(&source, &layout, 0, 3, &mut pieces);
        assert_eq!(pieces.max_line_length, whole.max_line_length);
    }

    #[test]
    fn line_numbers_are_written_on_the_first_row_of_a_line() {
        let source = InMemorySource::from("aaaa bbbb cccc\nd\n");
        let layout = layout(&source, 14, LineNumbers::AlwaysOn);
        let rows: Vec<String> = all_rows(&source, &layout)
            .into_iter()
            .map(|(_, row)| row)
            .collect();

        assert!(rows.len() > 2, "the first line should wrap: {rows:?}");
        assert!(rows[0].contains("1."));
        assert!(!rows[1].contains("2."), "continuation rows carry no number");
        assert!(rows.last().unwrap().contains("2."));
    }

    /// Lines that are hard on width calculations: whitespace, tabs, escape sequences, wide and
    /// combining characters, long words, and random mixtures of those
    fn awkward_lines() -> Vec<String> {
        let mut lines: Vec<String> = [
            "",
            " ",
            "     ",
            "a",
            "ab",
            "a b",
            "  leading",
            "trailing  ",
            "\t",
            "\t\ttabbed\t",
            "\x1b[31mred\x1b[0m",
            "\x1b[1;31;4mlong styled text here, with colour\x1b[0m",
            "日",
            "日本語日本語日本語",
            "e\u{301}e\u{301}e\u{301}",
            "▲▼",
            "supercalifragilisticexpialidocious",
            "a few ordinary words in a row",
            "https://example.com/a/very/long/path/without/spaces/anywhere",
        ]
        .map(String::from)
        .to_vec();

        let pieces = [
            "a", "bc", " ", "  ", "\t", "word", "日", "▲", "e\u{301}", "\x1b[32m", "\x1b[0m", "-",
            "/",
        ];
        let mut state = 0x1234_5678_u64;
        for _ in 0..300 {
            let mut line = String::new();
            for _ in 0..(state % 12) {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                line.push_str(pieces[(state >> 33) as usize % pieces.len()]);
            }
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(7);
            lines.push(line);
        }
        lines
    }

    #[test]
    fn the_single_row_shortcut_never_disagrees_with_wrapping() {
        use crate::screen::{format_line, is_single_row};

        let mut shortcuts = 0;
        for line in awkward_lines() {
            for cols in [0, 1, 2, 3, 4, 5, 8, 13, 40, 80] {
                for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
                    for digits in [1_usize, 4, 7] {
                        let wrapped =
                            format_line(&line, digits, 0, line_numbers, cols, true).count();
                        if is_single_row(&line, line_numbers, digits, cols, true) {
                            shortcuts += 1;
                            assert_eq!(wrapped, 1, "{line:?} at {cols} cols, {digits} digits");
                        }

                        // What the scan and the lookups use gives the same count either way
                        let layout = RowLayout::new(
                            line_numbers,
                            cols,
                            true,
                            10_usize.pow(u32::try_from(digits).unwrap() - 1),
                            #[cfg(feature = "search")]
                            None,
                        );
                        assert_eq!(
                            layout.row_span(&line, 0),
                            wrapped,
                            "{line:?} at {cols} cols"
                        );
                    }
                }
            }
        }
        // The shortcut is really taken for plenty of lines, so this test isn't vacuous
        assert!(shortcuts > 2_000, "{shortcuts}");

        // Without wrapping every line is one row, however long
        assert!(is_single_row(
            &"x".repeat(500),
            LineNumbers::Disabled,
            1,
            5,
            false
        ));
    }

    #[test]
    fn row_spans_agree_with_the_rows_that_are_drawn() {
        use crate::screen::format_line;

        let lines = awkward_lines();
        let source = InMemorySource::from(lines.join("\n").as_str());
        for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
            for cols in [6, 20, 80] {
                let layout = RowLayout::new(
                    line_numbers,
                    cols,
                    true,
                    source.line_count(),
                    #[cfg(feature = "search")]
                    None,
                );
                let digits = crate::minus_core::utils::digits(source.line_count());
                let rows = all_rows(&source, &layout);
                let mut at = 0;
                for (idx, line) in lines.iter().enumerate() {
                    let span = format_line(line, digits, idx, line_numbers, cols, true).count();
                    assert_eq!(rows[at].0, ViewCursor { line: idx, row: 0 });
                    assert_eq!(layout.row_span(line, idx), span);
                    at += span;
                }
                assert_eq!(rows.len(), at, "{cols} cols");
            }
        }
    }

    #[cfg(feature = "search")]
    #[test]
    fn skipping_lines_that_cannot_match_changes_no_result() {
        use crate::screen::format_line;
        use regex::Regex;

        let source = InMemorySource::from(
            "this wraps around quite a bit\nwrap me\n\x1b[31mred wrap\x1b[0m here and there\n\
             a b c d e f g h i j k l m n o p\nbit\n",
        );
        for pattern in [
            "wra+p",
            "^this",
            "bit$",
            r"\bbit",
            r"\Bound",
            "(?i)AROUND",
            "31m",
            "x|y",
        ] {
            let term = Regex::new(pattern).unwrap();
            let layout = RowLayout::new(
                LineNumbers::Disabled,
                12,
                true,
                source.line_count(),
                Some(&term),
            );
            let mut stats = ScanStats::default();
            scan_range(&source, &layout, 0, source.line_count(), &mut stats);

            // The rows that match when every line is wrapped
            let mut want = std::collections::BTreeSet::new();
            for idx in 0..source.line_count() {
                let line = source.line(idx).unwrap();
                for (row, text) in
                    format_line(&line, 1, idx, LineNumbers::Disabled, 12, true).enumerate()
                {
                    if term.is_match(&text.to_string()) {
                        want.insert(ViewCursor { line: idx, row });
                    }
                }
            }
            assert_eq!(stats.search_idx, want, "{pattern}");
        }
    }

    #[cfg(feature = "search")]
    #[test]
    fn matching_rows_are_found_by_the_scan() {
        use regex::Regex;

        let term = Regex::new("wra+p").unwrap();
        let source = InMemorySource::from("no\nthis wraps around quite a bit\nnope\nwrap\n");
        let layout = RowLayout::new(
            LineNumbers::Disabled,
            12,
            true,
            source.line_count(),
            Some(&term),
        );

        let mut stats = ScanStats::default();
        scan_range(&source, &layout, 0, 4, &mut stats);
        // Each row is matched on its own text, and it is the row that is the match
        let found: Vec<ViewCursor> = stats.search_idx.iter().copied().collect();
        assert_eq!(
            found,
            [
                ViewCursor { line: 1, row: 0 },
                ViewCursor { line: 3, row: 0 }
            ]
        );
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
        assert!(ps.screen.tail_line.is_some());
    }

    #[test]
    fn merged_appends_terminated_by_newline() {
        let ps = state_with_source(80, &["This is a line. ", "This is another line\n"]);
        assert!(ps.screen.tail_line.is_none());
    }

    #[test]
    fn clean_appends_are_not_unterminated() {
        let ps = state_with_source(80, &["This is a line\n", "This is another line\n"]);
        assert!(ps.screen.tail_line.is_none());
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
        assert!(ps.screen.tail_line.is_none());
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
        assert!(ps.screen.tail_line.is_some());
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
        assert!(ps.screen.tail_line.is_some());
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
        assert!(ps.screen.tail_line.is_some());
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
