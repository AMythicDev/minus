use crossterm::style::{Color, ResetColor, SetForegroundColor};
use minus::{Pager, error::MinusError, page_all, source::InMemorySource};
use std::fmt::Write;

fn main() -> Result<(), MinusError> {
    let mut source = InMemorySource::new();
    for _ in 1..=30 {
        writeln!(
            source,
            "{}These are some lines{}",
            SetForegroundColor(Color::Blue),
            ResetColor
        )?;
    }

    let pager = Pager::new();
    pager.set_data_source(source)?;
    page_all(pager)?;
    Ok(())
}
