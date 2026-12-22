mod scan {
    use crate::LineNumbers;
    use crate::minus_core::utils::LinesRowMap;
    use crate::screen::{RowLayout, ScanStats, format_row_range, scan_lines};
    use crate::source::{DataSource, InMemorySource};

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

    fn full_scan(source: &dyn DataSource, layout: &RowLayout<'_>) -> (LinesRowMap, ScanStats) {
        let mut map = LinesRowMap::new();
        let mut stats = ScanStats::default();
        scan_lines(source, layout, 0, &mut map, &mut stats);
        (map, stats)
    }

    fn starts(map: &LinesRowMap) -> Vec<usize> {
        (0..map.len()).map(|line| *map.get(line).unwrap()).collect()
    }

    #[test]
    fn counts_rows_of_wrapped_lines() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, LineNumbers::Disabled);
        let (map, stats) = full_scan(&source, &layout);

        assert_eq!(starts(&map), [0, 1, 4, 5, 8]);
        assert_eq!(stats.row_count, 10);
        assert_eq!(
            stats.max_line_length,
            "▲▼ multibyte characters also wrap when they have to".len()
        );
    }

    #[test]
    fn empty_source_has_no_rows() {
        let source = InMemorySource::new();
        let layout = layout(&source, 20, LineNumbers::Disabled);
        let (map, stats) = full_scan(&source, &layout);
        assert_eq!(map.len(), 0);
        assert_eq!(stats.row_count, 0);
        assert_eq!(
            format_row_range(&source, &layout, &map, 0, 0..10),
            Vec::<String>::new()
        );
    }

    #[test]
    fn any_row_range_matches_the_full_format() {
        for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
            let source = InMemorySource::from(TEXT);
            let layout = layout(&source, 20, line_numbers);
            let (map, stats) = full_scan(&source, &layout);
            let all = format_row_range(&source, &layout, &map, stats.row_count, 0..usize::MAX);
            assert_eq!(all.len(), stats.row_count);

            for start in 0..=stats.row_count {
                for end in start..=stats.row_count + 2 {
                    let part =
                        format_row_range(&source, &layout, &map, stats.row_count, start..end);
                    assert_eq!(part, all[start..end.min(stats.row_count)], "{start}..{end}");
                }
            }
        }
    }

    #[test]
    fn line_numbers_are_written_on_the_first_row_of_a_line() {
        let source = InMemorySource::from("aaaa bbbb cccc\nd\n");
        let layout = layout(&source, 14, LineNumbers::AlwaysOn);
        let (map, stats) = full_scan(&source, &layout);
        let rows = format_row_range(&source, &layout, &map, stats.row_count, 0..stats.row_count);

        assert!(rows.len() > 2, "the first line should wrap: {rows:?}");
        assert!(rows[0].contains("1."));
        assert!(!rows[1].contains("2."), "continuation rows carry no number");
        assert!(rows.last().unwrap().contains("2."));
    }

    #[test]
    fn rescanning_the_tail_matches_a_full_scan() {
        // The unterminated last line grows, then new lines follow
        let chunks = [
            "one\ntwo wraps around here",
            " and keeps going\n",
            "three\nfour",
        ];
        let mut source = InMemorySource::new();
        let mut map = LinesRowMap::new();
        let mut stats = ScanStats::default();
        let mut scanned = 0;
        let mut tail_open = false;

        for chunk in chunks {
            source.append(chunk);
            let layout = layout(&source, 12, LineNumbers::Disabled);
            let from = if tail_open { scanned - 1 } else { scanned };
            scan_lines(&source, &layout, from, &mut map, &mut stats);
            scanned = source.line_count();
            tail_open = !source.last_line_terminated();

            let (full_map, full_stats) = full_scan(&source, &layout);
            assert_eq!(starts(&map), starts(&full_map), "after {chunk:?}");
            assert_eq!(stats.row_count, full_stats.row_count);
            assert_eq!(stats.max_line_length, full_stats.max_line_length);
        }
    }

    #[cfg(feature = "search")]
    #[test]
    fn search_rows_are_found_during_the_scan_and_dropped_on_rescan() {
        use regex::Regex;

        let term = Regex::new("wra+p").unwrap();
        let mut source = InMemorySource::from("no\nthis wraps around quite a bit\nnope");
        let layout_for = |source: &InMemorySource| {
            RowLayout::new(
                LineNumbers::Disabled,
                12,
                true,
                source.line_count(),
                Some(&term),
            )
        };

        let layout = layout_for(&source);
        let (mut map, mut stats) = full_scan(&source, &layout);
        assert_eq!(stats.search_idx.iter().copied().collect::<Vec<_>>(), [1]);

        // The unterminated last line grows into a match: the rescan from it adds the row
        // and keeps the earlier one
        source.append(" and it wraps too\n");
        let layout = layout_for(&source);
        scan_lines(&source, &layout, 2, &mut map, &mut stats);
        let (_, full_stats) = full_scan(&source, &layout);
        assert_eq!(stats.search_idx, full_stats.search_idx);
        assert!(stats.search_idx.len() >= 2);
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
