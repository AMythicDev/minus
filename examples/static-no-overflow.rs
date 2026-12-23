use minus::error::MinusError;
use minus::{Pager, page_all, source::InMemorySource};
use std::fmt::Write;

fn main() -> Result<(), MinusError> {
    let mut source = InMemorySource::new();
    for i in 0..=10u32 {
        writeln!(source, "{i}")?;
    }

    let pager = Pager::new();
    pager.set_run_no_overflow(true)?;
    pager.set_data_source(source)?;
    page_all(pager)?;
    Ok(())
}
