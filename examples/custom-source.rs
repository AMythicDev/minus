// A custom `DataSource`: the text does not exist anywhere. Line `n` is computed when minus asks
// for it, so a source with millions of lines costs no memory at all, and jumping to any line
// (try `5000000G`, or `G` for the end) is instant.
//
//     cargo run --example custom-source --features dynamic_output,search
//     cargo run --example custom-source --features dynamic_output,search -- 100000000
//
// Anything that can answer "how many lines?" and "what is line n?" can be paged the same way:
// a database table, a memory-mapped file, a log kept in a ring buffer, and so on.

use minus::{Pager, dynamic_paging, source::DataSource};
use std::{borrow::Cow, env::args};

/// `lines` lines of made up log output, none of which is stored
struct GeneratedLog {
    lines: usize,
}

impl DataSource for GeneratedLog {
    fn line_count(&self) -> usize {
        self.lines
    }

    // A line without its trailing newline, like `str::lines` gives it. `None` past the end.
    fn line(&self, idx: usize) -> Option<Cow<'_, str>> {
        if idx >= self.lines {
            return None;
        }
        let level = ["INFO", "INFO", "INFO", "WARN", "ERROR"][idx % 5];
        Some(Cow::Owned(format!(
            "2026-12-23 {:02}:{:02}:{:02} {level:<5} request {idx} handled in {} ms",
            (idx / 3600) % 24,
            (idx / 60) % 60,
            idx % 60,
            (idx * 7) % 113
        )))
    }

    // The text never changes, so minus doesn't have to keep checking it for new data.
    fn is_complete(&self) -> bool {
        true
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let lines = match args().nth(1) {
        Some(n) => n.parse()?,
        None => 10_000_000,
    };

    let pager = Pager::new();
    pager.set_prompt(format!("{lines} generated lines"))?;
    pager.set_data_source(GeneratedLog { lines })?;

    dynamic_paging(pager)?;
    Ok(())
}
