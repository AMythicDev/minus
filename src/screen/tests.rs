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
        scan_lines(source, layout, 0, 0, &mut map, &mut stats);
        (map, stats)
    }

    /// The first row of every line, as the map reports it
    fn starts(source: &dyn DataSource, layout: &RowLayout<'_>, map: &LinesRowMap) -> Vec<usize> {
        (0..layout.line_count)
            .map(|line| map.row_of_line(source, layout, line).unwrap())
            .collect()
    }

    #[test]
    fn counts_rows_of_wrapped_lines() {
        let source = InMemorySource::from(TEXT);
        let layout = layout(&source, 20, LineNumbers::Disabled);
        let (map, stats) = full_scan(&source, &layout);

        assert_eq!(starts(&source, &layout, &map), [0, 1, 4, 5, 8]);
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
        assert_eq!(map.row_of_line(&source, &layout, 0), None);
        assert_eq!(map.line_of_row(&source, &layout, 0), None);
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
            let (from, from_row) = if tail_open {
                (scanned - 1, stats.last_line_row)
            } else {
                (scanned, stats.row_count)
            };
            scan_lines(&source, &layout, from, from_row, &mut map, &mut stats);
            scanned = source.line_count();
            tail_open = !source.last_line_terminated();

            let (full_map, full_stats) = full_scan(&source, &layout);
            assert_eq!(
                starts(&source, &layout, &map),
                starts(&source, &layout, &full_map),
                "after {chunk:?}"
            );
            assert_eq!(stats.row_count, full_stats.row_count);
            assert_eq!(stats.max_line_length, full_stats.max_line_length);
        }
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
    fn scanning_with_the_shortcut_counts_the_rows_wrapping_gives() {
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
                let (map, stats) = full_scan(&source, &layout);

                let digits = crate::minus_core::utils::digits(source.line_count());
                let mut row = 0;
                for (idx, line) in lines.iter().enumerate() {
                    assert_eq!(map.row_of_line(&source, &layout, idx), Some(row));
                    row += format_line(line, digits, idx, line_numbers, cols, true).count();
                }
                assert_eq!(stats.row_count, row, "{cols} cols");
            }
        }
    }

    /// Text with far more lines than one checkpoint stride, wrapping to 1 to 4 rows
    fn long_text(lines: usize) -> String {
        let mut text = String::new();
        for i in 0..lines {
            text.push_str(&"word ".repeat(i * 7 % 4 * 3 + usize::from(i % 5 == 0)));
            text.push('\n');
        }
        text
    }

    #[test]
    fn lookups_agree_with_a_dense_row_list_across_checkpoints() {
        let text = long_text(3 * 1024 + 300);
        let source = InMemorySource::from(text.as_str());

        for wrapping in [true, false] {
            let layout = RowLayout::new(
                LineNumbers::Disabled,
                16,
                wrapping,
                source.line_count(),
                #[cfg(feature = "search")]
                None,
            );
            let (map, stats) = full_scan(&source, &layout);

            // The dense reference: the first row of every line, counted line by line
            let mut dense = Vec::new();
            let mut row = 0;
            for idx in 0..source.line_count() {
                dense.push(row);
                row += layout.row_span(&source.line(idx).unwrap(), idx);
            }
            assert_eq!(row, stats.row_count);
            assert_eq!(wrapping, row > source.line_count(), "wrapping spans rows");

            // Every lookup re-wraps up to a stride of lines, so check the lines around the
            // checkpoints and a sample of the rest
            let sampled = |line: &usize| line.is_multiple_of(37) || (line + 1) % 1024 <= 2;
            for (line, &first_row) in dense.iter().enumerate().filter(|(line, _)| sampled(line)) {
                assert_eq!(map.row_of_line(&source, &layout, line), Some(first_row));
                // The first and last row of the line both resolve to it
                assert_eq!(map.line_of_row(&source, &layout, first_row), Some(line));
                let next = dense.get(line + 1).copied().unwrap_or(stats.row_count);
                assert_eq!(map.line_of_row(&source, &layout, next - 1), Some(line));
                assert_eq!(
                    map.locate_row(&source, &layout, next - 1),
                    Some((line, first_row))
                );
            }
            assert_eq!(map.row_of_line(&source, &layout, source.line_count()), None);
            // Rows past the end belong to the last line
            assert_eq!(
                map.line_of_row(&source, &layout, stats.row_count + 50),
                Some(source.line_count() - 1)
            );
        }
    }

    #[test]
    fn only_every_stride_th_line_is_remembered() {
        let source = InMemorySource::from(long_text(5000).as_str());
        let wrapped = RowLayout::new(
            LineNumbers::Disabled,
            16,
            true,
            source.line_count(),
            #[cfg(feature = "search")]
            None,
        );
        let (map, _) = full_scan(&source, &wrapped);
        // Lines 0, 1024, 2048, 3072 and 4096
        assert_eq!(map.checkpoints(), 5);

        // Truncating at a checkpoint drops it, one line past it keeps it
        let (mut kept, _) = full_scan(&source, &wrapped);
        kept.truncate(2049);
        assert_eq!(kept.checkpoints(), 3);
        let mut map = map;
        map.truncate(2048);
        assert_eq!(map.checkpoints(), 2);
    }

    #[test]
    fn row_formatting_uses_the_nearest_checkpoint() {
        let source = InMemorySource::from(long_text(3000).as_str());
        let layout = layout(&source, 16, LineNumbers::AlwaysOn);
        let (map, stats) = full_scan(&source, &layout);
        let all = format_row_range(&source, &layout, &map, stats.row_count, 0..stats.row_count);
        assert_eq!(all.len(), stats.row_count);

        // Ranges that start in, before and after later checkpoints
        for start in [0, 1, 2_500, stats.row_count / 2, stats.row_count - 5] {
            let part = format_row_range(&source, &layout, &map, stats.row_count, start..start + 40);
            let end = (start + 40).min(stats.row_count);
            assert_eq!(part, all[start..end], "from row {start}");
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
        scan_lines(
            &source,
            &layout,
            2,
            stats.last_line_row,
            &mut map,
            &mut stats,
        );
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
