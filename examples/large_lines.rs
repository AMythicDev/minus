use minus::error::MinusError;
use minus::source::InMemorySource;
use std::fmt::Write;

fn main() -> Result<(), MinusError> {
    let mut source = InMemorySource::new();

    for i in 0..30 {
        for _ in 0..=10 {
            write!(source, "{i}. Hello ")?;
        }
        writeln!(source)?;
    }

    let output = minus::Pager::new();
    output.set_data_source(source)?;

    minus::page_all(output)?;
    Ok(())
}
