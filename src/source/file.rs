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

/// A [`DataSource`] backed by a file on disk, see the [module docs](self)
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
mod tests;
