use minus::error::MinusError;
use minus::source::InMemorySource;
use std::fmt::Write;

fn main() -> Result<(), MinusError> {
    // Build the source holding the text
    let mut source = InMemorySource::new();
    for i in 0..=100 {
        writeln!(source, "{i}")?;
    }

    let output = minus::Pager::new();
    output.set_data_source(source)?;

    minus::page_all(output)?;
    Ok(())
}
