//! Show PNG images in the text using the [kitty graphics protocol].
//!
//! minus uses *Unicode placeholders*: an image is transmitted to the terminal once and the text
//! only holds cells that refer to it. To minus they are plain text, so scrolling, wrapping and
//! redrawing a single row all work like for any other line.
//!
//! Use [`Pager::push_image`](crate::Pager::push_image) to get the text for an image. It needs a
//! terminal with placeholder support (kitty 0.28+, ghostty); elsewhere it gives back your
//! alternative text.
//!
//! [kitty graphics protocol]: https://sw.kovidgoyal.net/kitty/graphics-protocol/

use std::fmt::Write as _;
use std::sync::{
    OnceLock,
    atomic::{AtomicU32, Ordering},
};

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::error::MinusError;

mod diacritics;
use diacritics::DIACRITICS;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// Largest size, in cells, a placeholder can describe: there is one diacritic per row/column
pub const MAX_CELLS: u16 = 297;
/// Size of the base64 payload in one escape sequence, as the protocol asks for
const CHUNK: usize = 4096;
/// The terminal's answer when it has understood the query
#[cfg(unix)]
const OK: &[u8] = b"\x1b_Gi=31;OK";
const PLACEHOLDER: char = '\u{10EEEE}';

/// An image that has been sent to the terminal
#[derive(Clone, Debug)]
pub(crate) struct Image {
    /// 24 bit, so it can be carried in the foreground color of the placeholder cells
    pub(crate) id: u32,
    /// The sequence that transmits the image and creates its virtual placement
    pub(crate) transmit: String,
    /// Whether the transmit sequence has been written to the terminal
    pub(crate) sent: bool,
}

impl Image {
    /// # Errors
    /// Fails if `png` is not a PNG or the size is zero or over [`MAX_CELLS`]
    pub(crate) fn new(png: &[u8], cols: u16, rows: u16) -> Result<Self, MinusError> {
        // 8 byte signature, then the IHDR chunk: 4 bytes length, 4 bytes name
        if png.len() < 33 || &png[..8] != PNG_MAGIC || &png[12..16] != b"IHDR" {
            return Err(MinusError::Image("not a PNG file"));
        }
        if !(1..=MAX_CELLS).contains(&cols) || !(1..=MAX_CELLS).contains(&rows) {
            return Err(MinusError::Image("size must be 1..=297 cells"));
        }
        let id = next_id();
        Ok(Self {
            id,
            transmit: transmit_seq(id, png, cols, rows),
            sent: false,
        })
    }
}

fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Start somewhere unlikely to clash with another program that also uses the terminal
    let start = *START.get_or_init(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        (t ^ std::process::id().rotate_left(16)) & 0x00FF_FFFF
    });
    let id = start.wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed)) & 0x00FF_FFFF;
    if id == 0 { 1 } else { id }
}
static START: OnceLock<u32> = OnceLock::new();

/// Transmit the PNG and create a virtual placement of `cols`x`rows` cells, without a reply
pub(crate) fn transmit_seq(id: u32, png: &[u8], cols: u16, rows: u16) -> String {
    let data = STANDARD.encode(png);
    let mut out = String::with_capacity(data.len() + data.len() / CHUNK * 8 + 64);
    let mut chunks = data.as_bytes().chunks(CHUNK).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        out.push_str("\x1b_G");
        if first {
            _ = write!(out, "a=T,U=1,f=100,i={id},c={cols},r={rows},q=2,");
            first = false;
        }
        _ = write!(out, "m={more};");
        // base64 is ASCII
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push_str("\x1b\\");
    }
    out
}

/// Remove the image and its placements from the terminal
pub(crate) fn delete_seq(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// The text of an image: `rows` lines of `cols` placeholder cells each, ended by a newline
pub(crate) fn placeholder(id: u32, cols: u16, rows: u16) -> String {
    let color = format!(
        "\x1b[38;2;{};{};{}m",
        (id >> 16) & 0xFF,
        (id >> 8) & 0xFF,
        id & 0xFF
    );
    let mark = |n: u16| char::from_u32(DIACRITICS[usize::from(n)]).unwrap_or(PLACEHOLDER);
    let mut out = String::new();
    for r in 0..rows {
        out.push_str(&color);
        for c in 0..cols {
            out.push(PLACEHOLDER);
            out.push(mark(r));
            out.push(mark(c));
        }
        out.push_str("\x1b[39m\n");
    }
    out
}

/// Whether the terminal can show images, found out by asking it the first time
///
/// While the pager is running the input thread owns the terminal, so there it is only
/// guessed from the environment.
pub(crate) fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        // The query would not reach the terminal through tmux unless it passes it on
        if std::env::var_os("TMUX").is_some() {
            return false;
        }
        if !crate::minus_core::RUNMODE.lock().is_uninitialized() {
            return std::env::var_os("KITTY_WINDOW_ID").is_some()
                || std::env::var("TERM_PROGRAM").is_ok_and(|t| t == "ghostty");
        }
        query()
    })
}

/// Ask the terminal to load a 1x1 image, followed by a request that every terminal answers.
/// If the terminal answers the image first it supports the protocol.
#[cfg(unix)]
fn query() -> bool {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    let Ok(mut tty) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/tty")
    else {
        return false;
    };
    // Raw mode, so the reply is not echoed or held back for a newline
    let was_raw = crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    if !was_raw && crossterm::terminal::enable_raw_mode().is_err() {
        return false;
    }
    let ask = tty.write_all(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
    let mut reply = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(200);
    if ask.is_ok() {
        let mut buf = [0u8; 256];
        while Instant::now() < deadline && !reply.ends_with(b"c") {
            match tty.read(&mut buf) {
                Ok(n) if n > 0 => reply.extend_from_slice(&buf[..n]),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
    if !was_raw {
        drop(crossterm::terminal::disable_raw_mode());
    }
    reply.windows(OK.len()).any(|w| w == OK)
}

#[cfg(not(unix))]
const fn query() -> bool {
    false
}

#[cfg(test)]
mod tests;
