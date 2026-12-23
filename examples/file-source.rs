// Pages a file without loading it into memory. `FileSource` indexes the file in the background,
// so the first page shows up immediately even for huge files, and it keeps following the file:
// try `echo more >> some.log` while this is running.
//
//     cargo run --example file-source --features dynamic_output -- /var/log/syslog

use minus::{Pager, dynamic_paging, source::FileSource};
use std::env::args;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let filename = args().nth(1).ok_or("usage: file-source <file>")?;

    let pager = Pager::new();
    pager.set_prompt(&filename)?;
    pager.set_data_source(FileSource::open(&filename)?)?;

    dynamic_paging(pager)?;
    Ok(())
}
