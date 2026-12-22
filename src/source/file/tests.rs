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

#[test]
fn matches_str_lines_across_chunks() {
    // Large enough to straddle many indexing chunks, with varied lengths, empty lines and
    // multi-byte characters
    let mut text = String::new();
    let mut state = 0x5eed_u64;
    for i in 0..20_000 {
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
    assert!(text.len() > 3 * super::CHUNK);

    let file = TempFile::new(text.as_bytes());
    let src = file.source();
    assert_eq!(lines(&src), text.lines().collect::<Vec<_>>());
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
