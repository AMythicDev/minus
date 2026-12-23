//! A [`DataSource`] that pages a file without loading it into memory.
//!
//! [`FileSource::open`] returns immediately. A background thread streams the file once to
//! build an index of line start offsets (8 bytes per line) and then keeps following the file
//! like `tail -f`: bytes appended later become new lines, or extend the unterminated last
//! line. [`DataSource::line`] seeks to a line and reads only its bytes.
//!
//! Lines are decoded lossily: invalid UTF-8 shows up as `U+FFFD`.
//!
//! # Limits
//! * A single line is read whole, so a very long line costs memory (like `less`).
//! * A truncated file is re-indexed from the start, but a file that is *replaced* (log
//!   rotation) or rewritten in place to the same or larger size is not detected.
//! * Read errors surface as empty lines.

use std::{
    borrow::Cow,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use parking_lot::{Mutex, RwLock};

use super::DataSource;

/// How much of the file one indexing step reads at a time
const CHUNK: usize = 64 * 1024;
/// How much a [`Lines`] iterator reads at first, and the most it ever reads at once. The read
/// size doubles with every refill, so a short run of lines stays cheap while a long scan
/// reads in large pieces.
const FIRST_READ: usize = 16 * 1024;
const MAX_READ: usize = 1024 * 1024;
/// How long the follow loop sleeps once it has caught up with the file
const FOLLOW_INTERVAL: Duration = Duration::from_millis(100);

/// Line index of the part of the file that has been read so far
#[derive(Debug, Default)]
struct Index {
    /// Byte offset of the start of each line. Like [`InMemorySource`](super::InMemorySource),
    /// a line only exists once it has at least one byte, so a trailing `\n` does not start a
    /// new line until more data follows it.
    starts: Vec<u64>,
    /// Number of bytes indexed so far, i.e the file offset the next step reads from
    len: u64,
    /// Whether the last indexed byte is `\n` (true for an empty file)
    terminated: bool,
}

impl Index {
    fn new() -> Self {
        Self {
            terminated: true,
            ..Self::default()
        }
    }

    /// Line starts in `chunk`, which follows the indexed bytes, and whether it ends in `\n`
    ///
    /// Takes no lock-held state beyond `&self`, so the indexer can scan outside the write lock
    /// and readers only wait for the short [`append`](Self::append).
    fn scan(&self, chunk: &[u8]) -> (Vec<u64>, bool) {
        let mut starts = Vec::new();
        let mut at_line_start = self.terminated;
        for (i, &byte) in chunk.iter().enumerate() {
            if at_line_start {
                starts.push(self.len + i as u64);
            }
            at_line_start = byte == b'\n';
        }
        (starts, at_line_start)
    }

    fn append(&mut self, starts: &[u64], chunk_len: usize, terminated: bool) {
        self.starts.extend_from_slice(starts);
        self.len += chunk_len as u64;
        self.terminated = terminated;
    }
}

struct Shared {
    file: Mutex<File>,
    index: RwLock<Index>,
    stop: AtomicBool,
}

impl Shared {
    /// Index whatever the file has beyond what is already indexed
    ///
    /// Returns whether any progress was made. A file that became shorter than the index is
    /// indexed again from its start.
    fn step(&self) -> io::Result<bool> {
        self.step_bounded(u64::MAX)
    }

    /// Like [`step`](Self::step), but stops once about `limit` bytes have been indexed
    fn step_bounded(&self, limit: u64) -> io::Result<bool> {
        let file_len = self.file.lock().metadata()?.len();
        let mut indexed = self.index.read().len;
        let truncated = file_len < indexed;
        if truncated {
            *self.index.write() = Index::new();
            indexed = 0;
        }
        let mut progressed = truncated;

        let mut buf = vec![0; CHUNK];
        let mut read_total = 0;
        while read_total < limit && !self.stop.load(Ordering::Relaxed) {
            // The file is only locked for one read at a time, so whoever is reading lines is
            // not kept waiting for the whole pass. Readers move the file position, so seek
            // every time.
            let read = {
                let mut file = self.file.lock();
                file.seek(SeekFrom::Start(indexed + read_total))?;
                file.read(&mut buf)?
            };
            if read == 0 {
                break;
            }
            // Scan outside the write lock: only this thread writes, and in an unoptimized
            // build a long scan would otherwise keep readers waiting nearly all the time
            let (starts, terminated) = self.index.read().scan(&buf[..read]);
            self.index.write().append(&starts, read, terminated);
            read_total += read as u64;
            progressed = true;
        }
        Ok(progressed)
    }
}

/// A [`DataSource`] backed by a file on disk, see the module docs
///
/// # Example
/// ```no_run
/// use minus::{Pager, source::FileSource};
///
/// let pager = Pager::new();
/// pager.set_data_source(FileSource::open("/var/log/syslog").unwrap()).unwrap();
/// ```
pub struct FileSource {
    shared: Arc<Shared>,
}

impl FileSource {
    /// Open `path` and start indexing it in the background
    ///
    /// The start of the file is indexed before this returns, so the first page is there
    /// immediately and a huge file doesn't have to be indexed before it can be shown. The
    /// rest of the file is indexed in the background.
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::new(path.as_ref(), true)
    }

    fn new(path: &Path, follow: bool) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            file: Mutex::new(File::open(path)?),
            index: RwLock::new(Index::new()),
            stop: AtomicBool::new(false),
        });

        if follow {
            // shortcut: an error here is left for the thread below, which tries again
            let _ = shared.step_bounded(CHUNK as u64);

            let shared = shared.clone();
            thread::spawn(move || {
                while !shared.stop.load(Ordering::Relaxed) {
                    // shortcut: an IO error is retried forever instead of reported, add an
                    // error channel when an application needs to react to it
                    if !matches!(shared.step(), Ok(true)) {
                        thread::sleep(FOLLOW_INTERVAL);
                    }
                }
            });
        }
        Ok(Self { shared })
    }
}

/// Turn the raw bytes of a line into text, like `str::lines` would give it: without the trailing
/// `\n` and a `\r` right before it, and with invalid UTF-8 replaced
fn decode_line(mut bytes: &[u8]) -> Cow<'static, str> {
    if let Some(rest) = bytes.strip_suffix(b"\n") {
        bytes = rest.strip_suffix(b"\r").unwrap_or(rest);
    }
    Cow::Owned(String::from_utf8_lossy(bytes).into_owned())
}

/// Reads consecutive lines with few, large reads instead of a seek and a read for each
struct Lines<'a> {
    shared: &'a Shared,
    next: usize,
    end: usize,
    /// The bytes of the file starting at `buf_start`
    buf: Vec<u8>,
    buf_start: u64,
    read_size: usize,
}

impl Lines<'_> {
    /// Make `buf` hold the file bytes from `start` to `end`, and more if it is cheap to
    fn fill(&mut self, start: u64, end: u64, indexed: u64) {
        let want = (end - start)
            .max(self.read_size as u64)
            .min(indexed - start);
        self.read_size = (self.read_size * 2).min(MAX_READ);

        self.buf.clear();
        self.buf_start = start;
        let Ok(len) = usize::try_from(want) else {
            return;
        };
        self.buf.resize(len, 0);
        let mut file = self.shared.file.lock();
        // shortcut: a failed read (the file shrank since indexing) leaves the buffer empty and
        // shows empty lines until the next step re-indexes, like `FileSource::line`
        if file
            .seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut self.buf))
            .is_err()
        {
            self.buf.clear();
        }
    }
}

impl<'a> Iterator for Lines<'a> {
    type Item = Cow<'a, str>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let (start, end, indexed) = {
            let index = self.shared.index.read();
            let start = *index.starts.get(self.next)?;
            let end = index
                .starts
                .get(self.next + 1)
                .copied()
                .unwrap_or(index.len);
            (start, end, index.len)
        };
        self.next += 1;

        let buffered = self.buf_start..self.buf_start + self.buf.len() as u64;
        if !(buffered.contains(&start) && end <= buffered.end) {
            self.fill(start, end, indexed);
        }

        let from = usize::try_from(start - self.buf_start).ok()?;
        let to = usize::try_from(end - self.buf_start).ok()?;
        Some(decode_line(self.buf.get(from..to).unwrap_or_default()))
    }
}

impl Drop for FileSource {
    fn drop(&mut self) {
        // The thread notices on its next iteration; it is not joined so dropping never blocks
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

impl DataSource for FileSource {
    fn line_count(&self) -> usize {
        self.shared.index.read().starts.len()
    }

    fn line(&self, idx: usize) -> Option<Cow<'_, str>> {
        let (start, end) = {
            let index = self.shared.index.read();
            let start = *index.starts.get(idx)?;
            (
                start,
                index.starts.get(idx + 1).copied().unwrap_or(index.len),
            )
        };

        let mut bytes = vec![0; usize::try_from(end - start).ok()?];
        {
            let mut file = self.shared.file.lock();
            // shortcut: a failed read (e.g the file shrank since indexing) shows an empty line
            // until the next step re-indexes
            if file
                .seek(SeekFrom::Start(start))
                .and_then(|_| file.read_exact(&mut bytes))
                .is_err()
            {
                bytes.clear();
            }
        }

        Some(decode_line(&bytes))
    }

    fn lines<'a>(&'a self, range: Range<usize>) -> Box<dyn Iterator<Item = Cow<'a, str>> + 'a> {
        Box::new(Lines {
            shared: &self.shared,
            next: range.start,
            end: range.end,
            buf: Vec::new(),
            buf_start: 0,
            read_size: FIRST_READ,
        })
    }

    fn last_line_terminated(&self) -> bool {
        self.shared.index.read().terminated
    }

    // The file is followed forever, so the source is never complete
}

#[cfg(test)]
mod tests {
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
            let from = crate::ViewCursor {
                line: 2_500,
                row: 0,
            };
            (
                ps.screen.max_line_length,
                ps.all_rows(),
                ps.mark_of(from),
                ps.render_rows(from, 50),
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
        assert!(ps.screen.tail_line.is_some());

        // The open last line is completed and a line follows it
        file.append(b"ee\nfour\n");
        wait_for(|| ps.data_source.line_count() == 4 && ps.data_source.last_line_terminated());
        assert!(ps.source_changed(ps.data_source.as_ref()));
        ps.refresh_from_source();
        ps.finish_scan();
        assert_eq!(ps.all_rows(), ["one", "two", "three", "four"]);
        assert!(ps.screen.tail_line.is_none());
        assert!(!ps.source_changed(ps.data_source.as_ref()));
    }

    fn wait_for(mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for condition");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
