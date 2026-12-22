mod source_reformat {
    use crate::source::InMemorySource;
    use crate::state::PagerState;
    use parking_lot::Mutex;
    use std::sync::Arc;

    fn source_from_chunks(chunks: &[&str]) -> InMemorySource {
        let mut source = InMemorySource::new();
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
        assert_eq!(ps.screen.formatted_lines, vec![format!("{TEXT1}{TEXT2}")]);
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

        assert_eq!(
            ps.screen.formatted_lines,
            vec![TEXT1.to_string(), TEXT2.to_string()]
        );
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
            ps.screen.formatted_lines,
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
            ps.screen.formatted_lines,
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
            ps.screen.formatted_lines,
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
        let source = Arc::new(Mutex::new(source_from_chunks(&[LINES[0]])));
        ps.data_source = Box::new(source.clone());

        ps.reformat_display();
        assert_eq!(ps.screen.formatted_lines, vec![LINES[0].to_owned()]);

        source.lock().append(LINES[1]);
        ps.reformat_display();

        let line = LINES[..2].join("");
        assert_eq!(ps.screen.formatted_lines, vec![line]);

        source.lock().append(LINES[2]);
        ps.reformat_display();

        let mut line = LINES[..3].join("");
        line.pop();
        assert_eq!(ps.screen.formatted_lines, vec![line]);

        source.lock().append(LINES[3]);
        ps.reformat_display();

        let joined = LINES.join("");
        assert_eq!(
            ps.screen.formatted_lines,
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
            ps.screen.formatted_lines,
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
    use crate::state::{PagerState, Selection};

    fn copy(text: &str, cols: usize, a: (usize, usize), b: (usize, usize)) -> String {
        let mut ps = PagerState::new().unwrap();
        ps.cols = cols;
        ps.data_source = Box::new(crate::source::InMemorySource::from(text));
        ps.reformat_display();
        ps.selection_anchor = Some(Selection {
            absolute_row: a.0,
            col: a.1,
        });
        ps.selection = Some(Selection {
            absolute_row: b.0,
            col: b.1,
        });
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
        let rows = ps.screen.formatted_lines.len();
        assert!(
            rows > 1,
            "line should wrap: {:?}",
            ps.screen.formatted_lines
        );
        ps.selection_anchor = Some(Selection {
            absolute_row: rows - 1,
            col: 0,
        });
        ps.selection = Some(Selection {
            absolute_row: rows - 1,
            col: 2,
        });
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
