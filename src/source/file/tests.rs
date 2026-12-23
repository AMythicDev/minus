use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use super::{DataSource, FileSource};

/// A file in the temp dir that is removed when dropped
struct TempFile(PathBuf);

impl TempFile {
    fn new(content: &[u8]) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "minus-file-source-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, content).unwrap();
        Self(path)
    }

    fn append(&self, content: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(&self.0)
            .unwrap()
            .write_all(content)
            .unwrap();
    }

    /// An indexed source that does not follow the file: call `step` to catch up
    fn source(&self) -> FileSource {
        let src = FileSource::new(&self.0, false).unwrap();
        src.shared.step().unwrap();
        src
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn lines(src: &FileSource) -> Vec<String> {
    (0..src.line_count())
        .map(|i| src.line(i).unwrap().into_owned())
        .collect()
}

#[test]
fn empty_file() {
    let file = TempFile::new(b"");
    let src = file.source();
    assert_eq!(src.line_count(), 0);
    assert_eq!(src.line(0), None);
    assert!(src.last_line_terminated());
    assert!(!src.is_complete());
}

#[test]
fn terminated_and_unterminated_tail() {
    let file = TempFile::new(b"a\nb\n");
    let src = file.source();
    assert_eq!(lines(&src), ["a", "b"]);
    assert!(src.last_line_terminated());

    let file = TempFile::new(b"a\nb");
    let src = file.source();
    assert_eq!(lines(&src), ["a", "b"]);
    assert!(!src.last_line_terminated());
}

#[test]
fn crlf_and_lone_cr() {
    let file = TempFile::new(b"a\r\nb\rc\nd\r");
    let src = file.source();
    // Only `\r\n` is a terminator; a lone `\r` stays part of the line
    assert_eq!(lines(&src), ["a", "b\rc", "d\r"]);
}

#[test]
fn empty_lines() {
    let file = TempFile::new(b"\n\na\n\n");
    let src = file.source();
    assert_eq!(lines(&src), ["", "", "a", ""]);
}

#[test]
fn invalid_utf8_is_lossy() {
    let file = TempFile::new(b"a\xffb\n\xe2\x96\xb2\n");
    let src = file.source();
    assert_eq!(lines(&src), ["a\u{fffd}b", "▲"]);
}

/// Large enough to straddle many indexing chunks, with varied lengths, empty lines, CRLF and
/// multi-byte characters
fn random_text(lines: usize) -> String {
    let mut text = String::new();
    let mut state = 0x5eed_u64;
    for i in 0..lines {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        match state >> 60 {
            0 => {}
            1 => text.push_str("▲▼日本語"),
            n => text.push_str(&"x".repeat(usize::try_from(n).unwrap() * 7)),
        }
        text.push_str(&i.to_string());
        text.push_str(if state.is_multiple_of(5) {
            "\r\n"
        } else {
            "\n"
        });
    }
    text.push_str("unterminated");
    text
}

#[test]
fn matches_str_lines_across_chunks() {
    let text = random_text(20_000);
    assert!(text.len() > 3 * super::CHUNK);

    let file = TempFile::new(text.as_bytes());
    let src = file.source();
    assert_eq!(lines(&src), text.lines().collect::<Vec<_>>());
}

// A backwards range is a case worth checking on purpose
#[allow(clippy::reversed_empty_ranges)]
#[test]
fn lines_matches_line_for_any_range() {
    // Long enough that runs of lines span several refills of the growing read size
    let text = random_text(150_000);
    assert!(text.len() > 4 * super::MAX_READ);
    let expected: Vec<_> = text.lines().collect();

    let file = TempFile::new(text.as_bytes());
    let src = file.source();
    let count = src.line_count();
    assert_eq!(count, expected.len());

    for range in [
        0..count,
        0..0,
        0..1,
        7..8,
        100..2_500,
        count / 2..count / 2 + 40,
        count - 3..count,
        count - 3..count + 100,
        count..count + 5,
        5..2,
    ] {
        let got: Vec<_> = src.lines(range.clone()).collect();
        let want = expected
            .get(range.start.min(count)..range.end.min(count).max(range.start.min(count)))
            .unwrap_or_default();
        assert_eq!(got, want, "range {range:?}");
    }
}

#[test]
fn lines_reads_a_line_longer_than_any_read() {
    let long = "y".repeat(2 * super::MAX_READ + 123);
    let text = format!("before\n{long}\nafter\n");
    let file = TempFile::new(text.as_bytes());
    let src = file.source();

    let got: Vec<_> = src.lines(0..3).collect();
    assert_eq!(got, ["before", long.as_str(), "after"]);
    // Starting in the middle of the run, on the long line itself
    assert_eq!(src.lines(1..2).next().as_deref(), Some(long.as_str()));
}

#[test]
fn lines_sees_growth_and_survives_truncation() {
    let file = TempFile::new(b"one\ntwo\nthr");
    let src = file.source();
    assert_eq!(src.lines(0..10).collect::<Vec<_>>(), ["one", "two", "thr"]);

    file.append(b"ee\nfour\n");
    src.shared.step().unwrap();
    assert_eq!(
        src.lines(0..10).collect::<Vec<_>>(),
        ["one", "two", "three", "four"]
    );

    // The file shrinks while a run of lines is being read: the run ends without panicking
    let mut run = src.lines(0..4);
    assert_eq!(run.next().as_deref(), Some("one"));
    File::create(&file.0).unwrap().write_all(b"x\n").unwrap();
    src.shared.step().unwrap();
    assert_eq!(run.next(), None);
    assert_eq!(src.lines(0..4).collect::<Vec<_>>(), ["x"]);
}

#[test]
fn a_scan_gives_the_same_result_for_a_file_and_for_memory() {
    use crate::{LineNumbers, source::InMemorySource, state::PagerState};

    // More lines than one checkpoint stride, so lookups cross checkpoints too
    let text = random_text(3_000);
    let file = TempFile::new(text.as_bytes());
    let from_file = file.source();
    let from_memory = InMemorySource::from(text.as_str());

    let rows = |source: Box<dyn DataSource>, line_numbers| {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 40;
        ps.line_numbers = line_numbers;
        ps.data_source = source;
        ps.reformat_display();
        (
            ps.screen.row_count,
            ps.screen.max_line_length,
            ps.all_rows(),
            ps.row_of_line(2_500),
            ps.line_of_row(ps.screen.row_count / 2),
        )
    };
    for line_numbers in [LineNumbers::Disabled, LineNumbers::AlwaysOn] {
        assert_eq!(
            rows(Box::new(from_memory.clone()), line_numbers),
            rows(
                Box::new(FileSource {
                    shared: from_file.shared.clone()
                }),
                line_numbers
            ),
        );
    }
}

#[test]
fn growth_extends_tail_and_adds_lines() {
    let file = TempFile::new(b"abc");
    let src = file.source();
    assert_eq!(lines(&src), ["abc"]);
    assert!(!src.last_line_terminated());

    // Appended text merges into the unterminated last line
    file.append(b"def\n");
    assert!(src.shared.step().unwrap());
    assert_eq!(lines(&src), ["abcdef"]);
    assert!(src.last_line_terminated());

    file.append(b"ghi\njk");
    assert!(src.shared.step().unwrap());
    assert_eq!(lines(&src), ["abcdef", "ghi", "jk"]);
    assert!(!src.last_line_terminated());

    // Nothing new: no progress
    assert!(!src.shared.step().unwrap());
}

#[test]
fn truncation_reindexes_from_start() {
    let file = TempFile::new(b"one\ntwo\nthree\n");
    let src = file.source();
    assert_eq!(src.line_count(), 3);

    File::create(&file.0).unwrap().write_all(b"new\n").unwrap();
    assert!(src.shared.step().unwrap());
    assert_eq!(lines(&src), ["new"]);
}

#[test]
fn background_thread_indexes_and_follows() {
    let file = TempFile::new(b"a\nb\n");
    let src = FileSource::open(&file.0).unwrap();
    wait_for(|| src.line_count() == 2);

    file.append(b"c\n");
    wait_for(|| src.line_count() == 3);
    assert_eq!(lines(&src), ["a", "b", "c"]);
}

#[test]
fn open_has_the_first_page_ready_without_waiting() {
    let text = random_text(20_000);
    assert!(text.len() > 4 * super::CHUNK);
    let file = TempFile::new(text.as_bytes());

    let src = FileSource::open(&file.0).unwrap();
    // No waiting: whatever the thread has done meanwhile, at least the first chunk is indexed
    let in_first_chunk = text.as_bytes()[..super::CHUNK]
        .split(|&byte| byte == b'\n')
        .count()
        - 1;
    assert!(src.line_count() > in_first_chunk);
    let expected: Vec<_> = text.lines().take(in_first_chunk).collect();
    assert_eq!(src.lines(0..in_first_chunk).collect::<Vec<_>>(), expected);

    // And the rest follows
    wait_for(|| src.line_count() == text.lines().count());
}

#[test]
fn a_bounded_step_stops_early_and_the_next_one_resumes() {
    let text = random_text(20_000);
    let file = TempFile::new(text.as_bytes());
    let src = FileSource::new(&file.0, false).unwrap();

    assert!(src.shared.step_bounded(1).unwrap());
    // Whole chunks are read, so it stops after the first one
    let first = src.line_count();
    assert!(first > 0 && first < text.lines().count());

    src.shared.step().unwrap();
    assert_eq!(lines(&src), text.lines().collect::<Vec<_>>());
}

#[test]
fn readers_are_not_blocked_while_the_file_is_indexed() {
    // Index in the background while another thread keeps reading lines: every read gets the
    // file lock between two chunks, so none of them waits for the whole pass
    let text = random_text(300_000);
    assert!(text.len() > 10_000_000);
    let file = TempFile::new(text.as_bytes());
    let src = FileSource::new(&file.0, false).unwrap();
    src.shared.step_bounded(1).unwrap();

    std::thread::scope(|scope| {
        let indexer = scope.spawn(|| src.shared.step().unwrap());
        let mut slowest = Duration::ZERO;
        let mut reads = 0;
        while !indexer.is_finished() {
            let start = Instant::now();
            assert!(src.line(0).is_some());
            slowest = slowest.max(start.elapsed());
            reads += 1;
        }
        indexer.join().unwrap();
        assert!(reads > 10, "the reader made {reads} reads");
        // Generous: a read waits for at most one chunk, never for the whole pass
        assert!(slowest < Duration::from_millis(500), "{slowest:?}");
    });
}

#[test]
fn dropping_stops_the_thread() {
    let file = TempFile::new(b"a\n");
    let src = FileSource::open(&file.0).unwrap();
    let weak = Arc::downgrade(&src.shared);
    drop(src);
    // The thread holds the last reference and releases it once it sees the stop flag
    wait_for(|| weak.upgrade().is_none());
}

#[test]
fn pager_state_follows_a_growing_file() {
    use crate::state::PagerState;

    let file = TempFile::new(b"one\ntwo\nthr");
    let mut ps = PagerState::new().unwrap();
    ps.data_source = Box::new(FileSource::open(&file.0).unwrap());
    wait_for(|| ps.data_source.line_count() == 3);

    ps.reformat_display();
    assert_eq!(ps.all_rows(), ["one", "two", "thr"]);
    assert_eq!(ps.screen.unterminated, 1);

    // The open last line is completed and a line follows it
    file.append(b"ee\nfour\n");
    wait_for(|| ps.data_source.line_count() == 4 && ps.data_source.last_line_terminated());
    assert!(ps.source_changed(ps.data_source.as_ref()));
    ps.refresh_from_source();
    ps.finish_scan();
    assert_eq!(ps.all_rows(), ["one", "two", "three", "four"]);
    assert_eq!(ps.screen.unterminated, 0);
    assert!(!ps.source_changed(ps.data_source.as_ref()));
}

fn wait_for(mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(10));
    }
}
