#![cfg_attr(docsrs, feature(doc_cfg))]
// When no feature is active this crate is unusable but contains lots of
// unused imports and dead code. To avoid useless warnings about this they
// are allowed when no feature is active.
#![cfg_attr(
    not(any(feature = "dynamic_output", feature = "static_output")),
    allow(unused_imports),
    allow(dead_code)
)]
#![deny(clippy::all)]
#![warn(clippy::pedantic)]
#![warn(clippy::nursery)]
#![cfg_attr(doctest, doc = include_str!("../README.md"))]

//! `minus`: A library for asynchronous terminal [paging], written in Rust.
//!
//! If you want to learn about its motivation and features, please take a look into it's [README].
//!
//! # Overview
//! When getting started with minus, the two most important concepts to get familier with are:
//! * The [Pager] type: which acts as a bridge between your application and minus. It is used
//!   to pass data and configure minus before and after starting the pager.
//! * Initialization functions: This includes the [`dynamic_paging`] and [`page_all`] functions which
//!   take a [Pager] as argument. They are responsible for generating the initial state and starting
//!   the pager.
//!
//! See the docs for the respective items to learn more on its usage.
//!
//! # Data sources
//!
//! minus does not take your text, it reads it. The text lives in a [`DataSource`](source::DataSource) and minus asks
//! it for the lines it needs to draw the screen. You can set the source by using [`Pager::set_data_source`].
//! minus already comes with two builtin sources:
//!
//! * [`InMemorySource`](source::InMemorySource): text you build in your program. Append to it as
//!   often as you like, from any thread. This is what the examples below use.
//! * [`FileSource`](source::FileSource): pages a file without loading it. It indexes the file in
//!   the background, so the first page is there at once even for gigabytes of text, and it
//!   follows the file as it grows.
//!
//! ```rust,no_run
//! use minus::{Pager, source::FileSource};
//!
//! # #[cfg(feature = "dynamic_output")]
//! use minus::dynamic_paging;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let pager = Pager::new();
//!     pager.set_data_source(FileSource::open("/var/log/syslog")?)?;
//!     # #[cfg(feature = "dynamic_output")]
//!     dynamic_paging(pager)?;
//!     Ok(())
//! }
//! ```
//!
//! You can also implement your own custom data source. See the [source] module for more information.
//!
//! See `examples/custom-source.rs` for a complete program, and `examples/file-source.rs` for
//! [`FileSource`](source::FileSource).
//!
//! Some things to know:
//! * minus only reads from a source. If your text grows while the pager runs, grow it yourself
//!   (an [`InMemorySource`](source::InMemorySource) shared as `Arc<Mutex<_>>` is the usual way)
//!   and minus notices. Return `true` from [`DataSource::is_complete`](source::DataSource::is_complete) if it never will, to save
//!   the checks.
//! * Jumping to a line (`G`, `<n>G`), scrolling and resizing never wait for the whole text to be
//!   read. Things that need every line (the longest line while horizontal scrolling, the number
//!   of search matches) are worked out in the background, in short steps between key presses,
//!   and show up when they are ready. The search counter reads `?/?` until then.
//! * At most one million search matches are kept, so a pattern that matches every line of a huge
//!   file can't use up memory.
//! * [`FileSource`](source::FileSource) turns invalid UTF-8 into `U+FFFD`, reads very long lines
//!   whole, and doesn't notice a file that was replaced (as opposed to appended to or truncated).
//!
//! # Examples
//!
//! ## Threads
//!
//! ```rust,no_run
//! use minus::{MinusError, Pager, source::InMemorySource};
//! use parking_lot::Mutex;
//! use std::{
//!     sync::Arc,
//!     thread::{spawn, sleep},
//!     time::Duration
//! };
//!
//! # #[cfg(feature = "dynamic_output")]
//! use minus::dynamic_paging;
//!
//! fn main() -> Result<(), MinusError> {
//!     // Initialize the pager with a shared in-memory source
//!     let source = Arc::new(Mutex::new(InMemorySource::new()));
//!     let mut pager = Pager::new();
//!     # #[cfg(feature = "dynamic_output")]
//!     pager.set_data_source(source.clone())?;
//!     // Run the pager in a separate thread
//!     let pager2 = pager.clone();
//!     # #[cfg(feature = "dynamic_output")]
//!     let pager_thread = spawn(move || dynamic_paging(pager2));
//!
//!     for i in 0..=100_u32 {
//!         // Feed the source; minus polls it and updates the display
//!         source.lock().append(&format!("{i}\n"));
//!         sleep(Duration::from_millis(100));
//!     }
//!     # #[cfg(feature = "dynamic_output")]
//!     pager_thread.join().unwrap()?;
//!     Ok(())
//! }
//! ```
//!
//! ## tokio
//!
//! ```rust,no_run
//! use minus::{MinusError, Pager, source::InMemorySource};
//! use parking_lot::Mutex;
//! use std::{sync::Arc, time::Duration};
//!
//! # #[cfg(feature = "dynamic_output")]
//! use minus::dynamic_paging;
//!
//! use tokio::{join, task::spawn_blocking, time::sleep};
//!
//! #[tokio::main]
//! async fn main() -> Result<(), MinusError> {
//!     // Initialize the pager with a shared in-memory source
//!     let source = Arc::new(Mutex::new(InMemorySource::new()));
//!     let mut pager = Pager::new();
//!     # #[cfg(feature = "dynamic_output")]
//!     pager.set_data_source(source.clone())?;
//!     // Asynchronously feed the source; minus polls it and updates the display
//!     let increment = async {
//!         for i in 0..=100_u32 {
//!             source.lock().append(&format!("{i}\n"));
//!             sleep(Duration::from_millis(100)).await;
//!         }
//!         Result::<_, MinusError>::Ok(())
//!     };
//!     // spawn_blocking(dynamic_paging(...)) creates a separate thread managed by the tokio
//!     // runtime and runs the async_paging inside it
//!     let pager = pager.clone();
//!     # #[cfg(feature = "dynamic_output")]
//!     let (res1, res2) = join!(spawn_blocking(move || dynamic_paging(pager)), increment);
//!     // .unwrap() unwraps any error while creating the tokio task
//!     //  The ? mark unpacks any error that might have occurred while the
//!     // pager is running
//!     # #[cfg(feature = "dynamic_output")]
//!     res1.unwrap()?;
//!     # #[cfg(feature = "dynamic_output")]
//!     res2?;
//!     Ok(())
//! }
//! ```
//!
//! ## Static output
//! ```rust,no_run
//! use minus::source::InMemorySource;
//! use std::fmt::Write;
//!
//! # #[cfg(feature = "static_output")]
//! use minus::page_all;
//! use minus::{MinusError, Pager};
//!
//! fn main() -> Result<(), MinusError> {
//!     // Build the source holding the text
//!     let mut source = InMemorySource::new();
//!     for i in 0..=30 {
//!         writeln!(source, "{}", i)?;
//!     }
//!     // Initialize a default static configuration
//!     let output = Pager::new();
//!     # #[cfg(feature = "static_output")]
//!     output.set_data_source(source)?;
//!     // Run the pager
//!     # #[cfg(feature = "static_output")]
//!     minus::page_all(output)?;
//!     // Return Ok result
//!     Ok(())
//! }
//! ```
//!
//! **Note:**
//! In static mode, `minus` doesn't start the pager and just prints the content if the current terminal size can
//! display all lines. You can of course change this behaviour.
//!
//! ## Default keybindings
//!
//! Here is the list of default key/mouse actions handled by `minus`.
//!
//! **A `[n] key` means that you can precede the key by an integer**.
//!
//! | Action              | Description                                                                  |
//! |---------------------|------------------------------------------------------------------------------|
//! | Ctrl+m              | Show help                                                                    |
//! | Ctrl+C/q            | Quit the pager                                                               |
//! | \[n\] Arrow Up/k    | Scroll up by n number of line(s). If n is omitted, scroll up by 1 line       |
//! | \[n\] Arrow Down/j  | Scroll down by n number of line(s). If n is omitted, scroll down by 1 line   |
//! | Ctrl+h              | Turn off line wrapping and allow horizontal scrolling                        |
//! | \[n\] Arrow left/h  | Scroll left by n number of line(s). If n is omitted, scroll up by 1 line     |
//! | \[n\] Arrow right/l | Scroll right by n number of line(s). If n is omitted, scroll down by 1 line  |
//! | Page Up             | Scroll up by entire page                                                     |
//! | Page Down           | Scroll down by entire page                                                   |
//! | \[n\] Enter         | Scroll down by n number of line(s).                                          |
//! | Space               | Scroll down by one page                                                      |
//! | Ctrl+U/u            | Scroll up by half a screen                                                   |
//! | Ctrl+D/d            | Scroll down by half a screen                                                 |
//! | g                   | Go to the very top of the output                                             |
//! | \[n\] G             | Go to the very bottom of the output. If n is present, goes to that line      |
//! | Mouse scroll Up     | Scroll up by 5 lines                                                         |
//! | Mouse scroll Down   | Scroll down by 5 lines                                                       |
//! | Ctrl+L              | Toggle line numbers if not forced enabled/disabled                           |
//! | Ctrl+f              | Toggle [follow-mode]                                                         |
//! | /                   | Start forward search                                                         |
//! | ?                   | Start backward search                                                        |
//! | Esc                 | Cancel search input                                                          |
//! | n                   | Go to the next search match                                                  |
//! | N                   | Go to the next previous match                                                |
//! | p                   | Go to the next previous match (alternate keybinding)                         |
//!
//! End-applications are free to change these bindings to better suit their needs. See docs for
//! [`Pager::set_input_classifier`] function and [`input`] module.
//!
//! ## Key Bindings Available at Search Prompt
//!
//! | Key Bindings      | Description                                         |
//! |-------------------|-----------------------------------------------------|
//! | Esc               | Cancel the search                                   |
//! | Enter             | Confirm the search query                            |
//! | Backspace         | Remove the character before the cursor              |
//! | Delete            | Remove the character under the cursor               |
//! | Arrow Left        | Move cursor towards left                            |
//! | Arrow right       | Move cursor towards right                           |
//! | Ctrl+Arrow left   | Move cursor towards left word by word               |
//! | Ctrl+Arrow right  | Move cursor towards right word by word              |
//! | Home              | Move cursor at the beginning pf search query        |
//! | End               | Move cursor at the end pf search query              |
//!
//! Currently these cannot be changed by applications but this may be supported in the future.
//!
//! [`tokio`]: https://docs.rs/tokio
//! [`async-std`]: https://docs.rs/async-std
//! [`Threads`]: std::thread
//! [follow-mode]: struct.Pager.html#method.follow_output
//! [paging]: https://en.wikipedia.org/wiki/Terminal_pager
//! [README]: https://github.com/arijit79/minus#motivation
mod cursor;
#[cfg(feature = "dynamic_output")]
mod dynamic_pager;
pub mod error;
pub mod help;
pub mod hooks;
pub mod input;
#[path = "core/mod.rs"]
mod minus_core;
mod pager;
pub mod screen;
#[cfg(feature = "search")]
#[cfg_attr(docsrs, doc(cfg(feature = "search")))]
pub mod search;
pub mod sink;
pub mod source;
pub mod state;
#[cfg(feature = "static_output")]
mod static_pager;
mod viewport;

#[cfg(feature = "dynamic_output")]
pub use dynamic_pager::dynamic_paging;
#[cfg(feature = "static_output")]
pub use static_pager::page_all;

pub use minus_core::RunMode;
#[cfg(feature = "search")]
pub use search::SearchMode;

pub use cursor::ViewCursor;
pub use error::MinusError;
pub use pager::Pager;
pub use sink::OutputSink;
pub use state::PagerState;

/// A convenient type for `Vec<Box<dyn FnMut() + Send + Sync + 'static>>`
pub type ExitCallbacks = Vec<Box<dyn FnMut() + Send + Sync + 'static>>;

/// Result type returned by most minus's functions
type Result<T = (), E = MinusError> = std::result::Result<T, E>;

/// Behaviour that happens when the pager is exited
#[derive(PartialEq, Clone, Debug, Eq)]
pub enum ExitStrategy {
    /// Kill the entire application immediately.
    ///
    /// This is the preferred option if paging is the last thing you do. For example,
    /// the last thing you do in your program is reading from a file or a database and
    /// paging it concurrently
    ///
    /// **This is the default strategy.**
    ProcessQuit,
    /// Kill the pager only.
    ///
    /// This is the preferred option if you want to do more stuff after exiting the pager. For example,
    /// if you've file system locks or you want to close database connectiions after
    /// the pager has done i's job, you probably want to go for this option
    PagerQuit,
}

/// Enum indicating whether to display the line numbers or not.
///
/// Note that displaying line numbers may be less performant than not doing it.
/// `minus` tries to do as quickly as possible but the numbers and padding
/// still have to be computed.
///
/// This implements [`Not`](std::ops::Not) to allow turning on/off line numbers
/// when they where not locked in by the binary displaying the text.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum LineNumbers {
    /// Enable line numbers permanently, cannot be turned off by user.
    AlwaysOn,
    /// Line numbers should be turned on, although users can turn it off
    /// (i.e, set it to `Disabled`).
    Enabled,
    /// Line numbers should be turned off, although users can turn it on
    /// (i.e, set it to `Enabled`).
    Disabled,
    /// Disable line numbers permanently, cannot be turned on by user.
    AlwaysOff,
}

impl LineNumbers {
    const EXTRA_PADDING: usize = 5;

    /// Columns taken by the line number gutter: the number, a '.', and trailing spaces
    pub(crate) const fn gutter_width(digits: usize) -> usize {
        digits + Self::EXTRA_PADDING + 2
    }

    /// Columns left for wrapped text next to the gutter (one spare column is kept free)
    pub(crate) const fn wrap_cols(cols: usize, digits: usize) -> usize {
        cols.saturating_sub(Self::gutter_width(digits) + 1)
    }

    /// Returns `true` if `self` can be inverted (i.e, `!self != self`), see
    /// the documentation for the variants to know if they are invertible or
    /// not.
    #[allow(dead_code)]
    const fn is_invertible(self) -> bool {
        matches!(self, Self::Enabled | Self::Disabled)
    }

    const fn is_on(self) -> bool {
        matches!(self, Self::Enabled | Self::AlwaysOn)
    }
}

impl std::ops::Not for LineNumbers {
    type Output = Self;

    fn not(self) -> Self::Output {
        use LineNumbers::{Disabled, Enabled};

        match self {
            Enabled => Disabled,
            Disabled => Enabled,
            ln => ln,
        }
    }
}

#[cfg(test)]
mod tests;
