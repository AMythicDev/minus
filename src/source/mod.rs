//! Provides the [`DataSource`] trait and built-in sources for on-demand text loading.
//!
//! ## Motivation
//! Storing the entire text inside minus does not scale for very large inputs: the whole text may
//! simply not fit into memory. The [`DataSource`] trait solves this by letting end-applications
//! define where the text comes from and how minus loads it on demand. minus keeps no copy of the
//! text: it draws each screen straight from the source, reading only the lines that are on it,
//! and never needs to know how many display rows the whole text takes.
//!
//! # Example
//! ```
//! use minus::source::{DataSource, InMemorySource};
//!
//! let source = InMemorySource::from("Hello\nWorld\n");
//! assert_eq!(source.line_count(), 2);
//! assert_eq!(source.line(0).as_deref(), Some("Hello"));
//! ```
//!
//! An [`InMemorySource`] is a shared handle: clone it to give the pager one handle and keep
//! another to feed it from any thread.
//! ```
//! use minus::source::{DataSource, InMemorySource};
//!
//! let source = InMemorySource::new();
//! let dyn_source: Box<dyn DataSource> = Box::new(source.clone());
//!
//! source.append("Hello\n");
//! assert_eq!(dyn_source.line_count(), 1);
//! assert_eq!(dyn_source.line(0).as_deref(), Some("Hello"));
//! ```
//!
//! A source of your own that is fed while the pager runs can be shared by wrapping it in an
//! `Arc<Mutex<_>>`, which implements [`DataSource`] whenever what it holds does.
//!
//! # Implementing a custom source
//! Any type that can answer "how many lines do you have?" and "give me line N" can be a data
//! source — a file on disk, a memory-mapped region, a database, a stream, etc. The trait is
//! object-safe, so sources are handed to the pager as `Box<dyn DataSource>`.
//!
//! minus is a pure *reader* of a data source: it never writes text into it. Sources that grow
//! over time (dynamic feeds) are fed by the application itself through its own means; minus
//! notices new data by re-checking [`DataSource::line_count`] and the tail state while the
//! pager runs.
//!
//! A custom source is two methods. This one has a million lines and stores none of them:
//!
//! ```rust
//! use minus::source::DataSource;
//!
//! struct Numbers;
//!
//! impl DataSource for Numbers {
//!     fn line_count(&self) -> usize {
//!         1_000_000
//!     }
//!
//!     // The line without its newline, or `None` past the end
//!     fn line(&self, idx: usize) -> Option<String> {
//!         (idx < 1_000_000).then(|| format!("line {idx}"))
//!     }
//! }
//! ```

use std::{fmt, ops::Range, sync::Arc};

use parking_lot::Mutex;

mod file;
pub use file::FileSource;

/// Defines how minus loads text data on demand
///
/// Implementing this trait allows end-applications to plug their own text origins into minus
/// instead of handing over the entire text at once. This removes the need for minus to hold
/// the whole text in memory twice and makes it possible to page inputs that would not fit
/// into memory at all.
///
/// # Text model
/// Lines are the unit of everything inside minus: line numbers, wrapping, search and
/// selection all operate on lines. A line is text that must not contain any newline (`\n`)
/// inside it but may or may not end with one. This trait follows the same model:
/// [`DataSource::line`] returns a line without its trailing newline, exactly like
/// [`str::lines`] does (a trailing `\n` and a `\r` immediately preceding it are stripped).
///
/// # Requirements
/// The trait is object-safe and requires [`Send`], [`Sync`] and [`'static`](std::marker) so
/// that a `Box<dyn DataSource>` can be shared across the threads the pager runs on. All
/// methods can be called from any thread at any time while the pager is running, so
/// implementations backed by IO or locks should keep their critical sections small.
///
/// # Defaults
/// * [`DataSource::last_line_terminated`] defaults to `true`: the source's last line is
///   considered final unless the implementation says otherwise. minus uses this to know
///   whether incoming data merges into the last line or starts a new one.
/// * [`DataSource::is_complete`] defaults to `false`: minus keeps re-checking the source for
///   new data while the pager runs. Implementations that know no more data will ever arrive
///   (for example a fully-read file) can return `true` to skip these checks.
#[allow(clippy::module_name_repetitions)]
pub trait DataSource: Send + Sync + 'static {
    /// Number of logical lines currently available
    #[must_use]
    fn line_count(&self) -> usize;

    /// Line at 0-based `idx`, without trailing newline (mimics [`str::lines`]: strips a
    /// trailing `\n` and a `\r` immediately preceding it)
    ///
    /// Returns [`None`] if `idx` is out of bounds.
    ///
    /// The line is returned as an owned [`String`], so a source can build it on the spot (decode
    /// it, compute it, read it from disk) or copy it out from behind a lock, without having to
    /// lend out a borrow of its own storage.
    #[must_use]
    fn line(&self, idx: usize) -> Option<String>;

    /// The lines in `range`, in order, as [`line`](Self::line) returns them
    ///
    /// Lines past [`line_count`](Self::line_count) are not yielded. minus reads lines in runs
    /// whenever it scans or formats a stretch of text, so sources where reading consecutive
    /// lines is much cheaper than reading them one by one (a file, a database) should
    /// override this. The default calls [`line`](Self::line) for each index.
    fn lines<'a>(&'a self, range: Range<usize>) -> Box<dyn Iterator<Item = String> + 'a> {
        Box::new(range.map_while(move |idx| self.line(idx)))
    }

    /// Whether the last line may still receive more text (mid-line append)
    #[must_use]
    fn last_line_terminated(&self) -> bool {
        true
    }

    /// Whether no more data will ever arrive (lets minus skip diff polling)
    #[must_use]
    fn is_complete(&self) -> bool {
        false
    }
}

/// An in-memory [`DataSource`] that stores the text exactly once
///
/// This is the default source minus uses: text fed through appends is stored here as a
/// single [`String`] with a byte-offset index over the line starts, making random access to
/// any line cheap while keeping the memory usage to the text itself.
///
/// # Sharing
/// An `InMemorySource` is a handle to its text, like an [`Arc`]: [`clone`](Clone::clone) gives
/// another handle to the *same* text, not a copy. Give one handle to the pager and keep another
/// to feed it, from any thread. Everything that changes the text takes `&self`, and the text
/// is guarded by a single lock, so a reader never sees half of an append.
///
/// # Example
/// ```
/// use minus::source::{DataSource, InMemorySource};
/// use std::fmt::Write;
///
/// let mut source = InMemorySource::new();
/// write!(source, "Hello {}", "World").unwrap();
/// // Appends merge into an unterminated last line
/// source.append(" and everyone");
/// assert_eq!(source.line_count(), 1);
/// assert_eq!(source.line(0).as_deref(), Some("Hello World and everyone"));
///
/// // Another handle sees the same text, and can write to it without being `mut`
/// let feed = source.clone();
/// writeln!(&feed, "!").unwrap();
/// assert_eq!(source.line(0).as_deref(), Some("Hello World and everyone!"));
/// assert_eq!(source.line_count(), 1);
/// ```
#[allow(clippy::module_name_repetitions)]
#[derive(Clone, Debug, Default)]
pub struct InMemorySource {
    inner: Arc<Mutex<Contents>>,
}

/// What an [`InMemorySource`] guards, all behind one lock so the three parts never disagree
#[derive(Debug, Default)]
struct Contents {
    /// The entire text stored exactly once
    text: String,
    /// Byte offset of the start of each line
    line_starts: Vec<usize>,
    /// Whether no more data will ever arrive
    complete: bool,
}

impl Contents {
    fn append(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }

        // If the source is empty or its last line is terminated, the incoming text starts a
        // new line at the current end of the text. Otherwise it merges into the unterminated
        // last line and no line start is recorded for it.
        if self.text.is_empty() || self.text.ends_with('\n') {
            self.line_starts.push(self.text.len());
        }

        let append_start = self.text.len();
        self.text.push_str(s);

        // Every newline inside the appended text that is not the very last byte of the
        // resulting text starts a new line right after it. A newline at the very end only
        // becomes the start of a line once more text is appended after it.
        for (idx, byte) in s.bytes().enumerate() {
            if byte == b'\n' {
                let pos = append_start + idx;
                if pos + 1 < self.text.len() {
                    self.line_starts.push(pos + 1);
                }
            }
        }
    }

    fn line(&self, idx: usize) -> Option<&str> {
        let start = *self.line_starts.get(idx)?;
        // The line ends where the next line starts, or at the end of the text for the last
        // line.
        let end = self
            .line_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(self.text.len());
        // Mimic `str::lines()`: strip the trailing '\n' of a terminated line and a '\r'
        // immediately preceding it. The `end > start` guard keeps an empty terminated line
        // from stripping into the preceding line's terminator.
        let bytes = self.text.as_bytes();
        let mut end = end;
        if end > start && bytes[end - 1] == b'\n' {
            end -= 1;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
        }
        Some(&self.text[start..end])
    }
}

impl InMemorySource {
    /// Create an empty source
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append raw text to the end of the source
    ///
    /// If the last line of the source is unterminated (i.e, the source is not empty and does
    /// not end with a newline), the incoming text is part of that line so it merges into it.
    /// Otherwise the text starts a new line. An empty text changes nothing.
    pub fn append(&self, s: &str) {
        self.inner.lock().append(s);
    }

    /// Replace the entire text with `s`
    ///
    /// This resets everything including the completion state — replacing the content voids a
    /// previous [`Self::finish`] promise, so the source becomes incomplete again until
    /// [`Self::finish`] is called.
    pub fn replace(&self, s: &str) {
        let mut text = self.inner.lock();
        text.text.clear();
        text.line_starts.clear();
        text.complete = false;
        text.append(s);
    }

    /// Mark the source as complete, i.e, no more data will ever arrive
    ///
    /// The last line stays as it is. minus uses this to skip re-checking the source for new
    /// data while the pager runs.
    pub fn finish(&self) {
        self.inner.lock().complete = true;
    }
}

impl fmt::Write for InMemorySource {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.append(s);
        Ok(())
    }
}

/// Lets `writeln!(&source, ..)` write through a shared handle that is not `mut`
impl fmt::Write for &InMemorySource {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.append(s);
        Ok(())
    }
}

impl<T> From<T> for InMemorySource
where
    T: AsRef<str>,
{
    fn from(s: T) -> Self {
        let source = Self::new();
        source.append(s.as_ref());
        source
    }
}

/// Each element is appended as raw text in order, consistent with [`InMemorySource::append`].
/// Collecting elements that do not end with a newline merges them into one line.
impl FromIterator<String> for InMemorySource {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        let source = Self::new();
        for s in iter {
            source.append(&s);
        }
        source
    }
}

impl DataSource for InMemorySource {
    fn line_count(&self) -> usize {
        self.inner.lock().line_starts.len()
    }

    fn line(&self, idx: usize) -> Option<String> {
        self.inner.lock().line(idx).map(str::to_owned)
    }

    fn last_line_terminated(&self) -> bool {
        let text = self.inner.lock();
        text.text.is_empty() || text.text.ends_with('\n')
    }

    fn is_complete(&self) -> bool {
        self.inner.lock().complete
    }
}

impl<S: DataSource + ?Sized> DataSource for Mutex<S> {
    fn line_count(&self) -> usize {
        self.lock().line_count()
    }

    fn line(&self, idx: usize) -> Option<String> {
        self.lock().line(idx)
    }

    fn last_line_terminated(&self) -> bool {
        self.lock().last_line_terminated()
    }

    fn is_complete(&self) -> bool {
        self.lock().is_complete()
    }
}

impl<S: DataSource + ?Sized> DataSource for Arc<S> {
    fn line_count(&self) -> usize {
        self.as_ref().line_count()
    }

    fn line(&self, idx: usize) -> Option<String> {
        self.as_ref().line(idx)
    }

    fn lines<'a>(&'a self, range: Range<usize>) -> Box<dyn Iterator<Item = String> + 'a> {
        self.as_ref().lines(range)
    }

    fn last_line_terminated(&self) -> bool {
        self.as_ref().last_line_terminated()
    }

    fn is_complete(&self) -> bool {
        self.as_ref().is_complete()
    }
}

#[cfg(test)]
mod tests {
    use std::{fmt::Write, sync::Arc};

    use parking_lot::Mutex;

    use super::{DataSource, InMemorySource};

    #[test]
    fn empty_source() {
        let src = InMemorySource::new();
        assert_eq!(src.line_count(), 0);
        assert_eq!(src.line(0), None);
        assert!(src.last_line_terminated());
        assert!(!src.is_complete());
    }

    #[test]
    fn append_starts_new_line_after_terminated() {
        let src = InMemorySource::new();
        src.append("abc\n");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("abc"));
        assert!(src.last_line_terminated());

        src.append("def\n");
        assert_eq!(src.line_count(), 2);
        assert_eq!(src.line(1).as_deref(), Some("def"));
        assert!(src.last_line_terminated());
    }

    #[test]
    fn append_merges_into_unterminated_line() {
        let src = InMemorySource::new();
        src.append("abc");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("abc"));
        assert!(!src.last_line_terminated());

        // The incoming text is part of the unterminated last line
        src.append("def\n");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("abcdef"));
        assert!(src.last_line_terminated());

        src.append("ghi\n");
        assert_eq!(src.line_count(), 2);
        assert_eq!(src.line(1).as_deref(), Some("ghi"));
    }

    #[test]
    fn append_multiline_merges_first_line() {
        let src = InMemorySource::new();
        src.append("abc");
        src.append("def\nghi\n");
        assert_eq!(src.line_count(), 2);
        // The first line of the appended text merges into the unterminated last line
        assert_eq!(src.line(0).as_deref(), Some("abcdef"));
        assert_eq!(src.line(1).as_deref(), Some("ghi"));
        assert!(src.last_line_terminated());
    }

    #[test]
    fn append_empty_text_is_noop() {
        let src = InMemorySource::new();
        src.append("abc\n");
        src.append("");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("abc"));
        assert!(src.last_line_terminated());
    }

    #[test]
    fn line_strips_line_endings_like_str_lines() {
        let src = InMemorySource::from("a\r\nb\nc");
        assert_eq!(src.line(0).as_deref(), Some("a"));
        assert_eq!(src.line(1).as_deref(), Some("b"));
        assert_eq!(src.line(2).as_deref(), Some("c"));
        assert_eq!(src.line(3), None);
        assert_eq!(src.line_count(), 3);
        assert!(!src.last_line_terminated());
    }

    #[test]
    fn line_handles_empty_lines() {
        let src = InMemorySource::from("\n\n");
        assert_eq!(src.line_count(), 2);
        assert_eq!(src.line(0).as_deref(), Some(""));
        assert_eq!(src.line(1).as_deref(), Some(""));

        let src = InMemorySource::from("a\n\nb\n");
        assert_eq!(src.line_count(), 3);
        assert_eq!(src.line(0).as_deref(), Some("a"));
        assert_eq!(src.line(1).as_deref(), Some(""));
        assert_eq!(src.line(2).as_deref(), Some("b"));
    }

    #[test]
    fn line_handles_lone_carriage_return() {
        // A '\r' not followed by a '\n' is not a line terminator
        let src = InMemorySource::from("a\rb\n");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("a\rb"));
    }

    #[test]
    fn line_handles_multibyte_utf8() {
        let src = InMemorySource::from("▲▼\n日本語\n");
        assert_eq!(src.line(0).as_deref(), Some("▲▼"));
        assert_eq!(src.line(1).as_deref(), Some("日本語"));
        assert_eq!(src.line(2), None);
    }

    #[test]
    fn line_matches_str_lines_randomized() {
        // Deterministic pseudo-random text covering varied line content, line
        // endings and a final unterminated line
        let mut text = String::new();
        let mut state = 0x5eed_1234_u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..500 {
            let len = (next() % 20) as usize;
            for _ in 0..len {
                let ch = match next() % 5 {
                    0 => 'a',
                    1 => 'Z',
                    2 => '▲',
                    3 => ' ',
                    _ => '\n',
                };
                text.push(ch);
            }
            // Randomly terminate the block so that the last line is sometimes
            // unterminated
            if next() % 4 == 0 {
                text.push('\n');
            }
        }

        let src = InMemorySource::from(&text);
        let expected = text.lines().collect::<Vec<_>>();
        assert_eq!(src.line_count(), expected.len());
        for (idx, line) in expected.iter().enumerate() {
            assert_eq!(src.line(idx).as_deref(), Some(*line));
        }
    }

    #[test]
    fn replace_resets_everything() {
        let src = InMemorySource::from("old\ntext\n");
        src.finish();
        assert!(src.is_complete());

        src.replace("new\n");
        assert_eq!(src.line_count(), 1);
        assert_eq!(src.line(0).as_deref(), Some("new"));
        assert!(src.last_line_terminated());
        // Replacing voids the previous completion promise
        assert!(!src.is_complete());
    }

    #[test]
    fn finish_marks_complete() {
        let src = InMemorySource::from("abc\n");
        assert!(!src.is_complete());
        src.finish();
        assert!(src.is_complete());
    }

    #[test]
    fn from_impls() {
        let src = InMemorySource::from("a\nb\n");
        assert_eq!(src.line_count(), 2);

        let src = InMemorySource::from(String::from("a\nb\n"));
        assert_eq!(src.line_count(), 2);

        // Each element is appended as raw text in order
        let src = ["a\n", "b\n"]
            .into_iter()
            .map(String::from)
            .collect::<InMemorySource>();
        assert_eq!(src.line_count(), 2);
        assert_eq!(src.line(0).as_deref(), Some("a"));
        assert_eq!(src.line(1).as_deref(), Some("b"));
    }

    #[test]
    fn fmt_write_appends() {
        let mut src = InMemorySource::new();
        writeln!(src, "Hello World").unwrap();
        writeln!(src, "second line").unwrap();
        assert_eq!(src.line_count(), 2);
        assert_eq!(src.line(0).as_deref(), Some("Hello World"));
        assert_eq!(src.line(1).as_deref(), Some("second line"));
    }

    #[test]
    fn shared_source_through_mutex_lock() {
        let source = Arc::new(Mutex::new(InMemorySource::new()));
        let dyn_source: Box<dyn DataSource> = Box::new(source.clone());

        assert_eq!(dyn_source.line_count(), 0);
        assert_eq!(dyn_source.line(0), None);
        assert!(dyn_source.last_line_terminated());

        source.lock().append("abc");
        assert_eq!(dyn_source.line_count(), 1);
        assert_eq!(dyn_source.line(0).as_deref(), Some("abc"));
        assert!(!dyn_source.last_line_terminated());

        // Merging through the lock is visible through the trait object
        source.lock().append("def\n");
        assert_eq!(dyn_source.line_count(), 1);
        assert_eq!(dyn_source.line(0).as_deref(), Some("abcdef"));
        assert!(dyn_source.last_line_terminated());

        // Appending a new line after a terminated one is visible too
        source.lock().append("ghi\n");
        assert_eq!(dyn_source.line_count(), 2);
        assert_eq!(dyn_source.line(1).as_deref(), Some("ghi"));
    }

    #[test]
    fn clones_are_handles_to_the_same_text() {
        let mut source = InMemorySource::new();
        let other = source.clone();

        writeln!(source, "from the first").unwrap();
        writeln!(&other, "from the second").unwrap();
        assert_eq!(source.line_count(), 2);
        assert_eq!(other.line(1).as_deref(), Some("from the second"));

        // Completion and replacing are shared too
        other.finish();
        assert!(source.is_complete());
        source.replace("new\n");
        assert_eq!(other.line_count(), 1);
        assert!(!other.is_complete());
    }

    #[test]
    fn feeding_from_threads_never_shows_half_an_append() {
        let source = InMemorySource::new();
        let writers: Vec<_> = (0..4)
            .map(|t| {
                let handle = source.clone();
                std::thread::spawn(move || {
                    for i in 0..500 {
                        handle.append(&format!("thread {t} line {i}\nsecond half\n"));
                    }
                })
            })
            .collect();
        // Read while they write: lines always come in whole pairs
        while source.line_count() < 4000 {
            let count = source.line_count();
            for idx in (0..count).step_by(2).take(50) {
                assert!(source.line(idx).unwrap().starts_with("thread "));
                if let Some(next) = source.line(idx + 1) {
                    assert_eq!(next, "second half");
                }
            }
        }
        for writer in writers {
            writer.join().unwrap();
        }
        assert_eq!(source.line_count(), 4000);
    }

    #[test]
    fn shared_source_through_arc() {
        let source = Arc::new(InMemorySource::from("abc\ndef\n"));
        let dyn_source: Box<dyn DataSource> = Box::new(source);

        assert_eq!(dyn_source.line_count(), 2);
        assert_eq!(dyn_source.line(0).as_deref(), Some("abc"));
        assert_eq!(dyn_source.line(1).as_deref(), Some("def"));
        assert!(dyn_source.last_line_terminated());
        assert!(!dyn_source.is_complete());
    }

    // A backwards range is a case worth checking on purpose
    #[allow(clippy::reversed_empty_ranges)]
    #[test]
    fn lines_defaults_to_calling_line() {
        let src = InMemorySource::from("a\nb\nc\n");
        let all = |range| src.lines(range).collect::<Vec<_>>();

        assert_eq!(all(0..3), ["a", "b", "c"]);
        assert_eq!(all(1..2), ["b"]);
        // Past the end nothing is yielded, and an empty or backwards range is empty
        assert_eq!(all(2..10), ["c"]);
        assert_eq!(all(3..9), Vec::<String>::new());
        assert_eq!(all(2..2), Vec::<String>::new());
        assert_eq!(all(2..1), Vec::<String>::new());

        // The shared wrappers forward it
        let shared = Arc::new(Mutex::new(InMemorySource::from("x\ny\n")));
        let dyn_source: Box<dyn DataSource> = Box::new(shared);
        assert_eq!(dyn_source.lines(0..5).collect::<Vec<_>>(), ["x", "y"]);
    }
}
