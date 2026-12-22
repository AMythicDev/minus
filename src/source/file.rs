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

    fn extend(&mut self, chunk: &[u8]) {
        let mut at_line_start = self.terminated;
        for (i, &byte) in chunk.iter().enumerate() {
            if at_line_start {
                self.starts.push(self.len + i as u64);
            }
            at_line_start = byte == b'\n';
        }
        self.len += chunk.len() as u64;
        self.terminated = at_line_start;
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
        let mut file = self.file.lock();
        let file_len = file.metadata()?.len();
        let mut indexed = self.index.read().len;
        let truncated = file_len < indexed;
        if truncated {
            *self.index.write() = Index::new();
            indexed = 0;
        }
        let mut progressed = truncated;

        let mut buf = vec![0; CHUNK];
        file.seek(SeekFrom::Start(indexed))?;
        while !self.stop.load(Ordering::Relaxed) {
            let read = file.read(&mut buf)?;
            if read == 0 {
                break;
            }
            self.index.write().extend(&buf[..read]);
            progressed = true;
        }
        drop(file);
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

        // Mimic `str::lines`: strip a trailing `\n` and a `\r` right before it
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        Some(Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn last_line_terminated(&self) -> bool {
        self.shared.index.read().terminated
    }

    // The file is followed forever, so the source is never complete
}

#[cfg(test)]
mod tests;
