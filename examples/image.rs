use minus::{Pager, error::MinusError, source::InMemorySource};
use std::fmt::Write;

// Pages some text with a PNG in the middle: cargo run --example image --features static_output,kitty_graphics -- demo.png
fn main() -> Result<(), MinusError> {
    let path = std::env::args().nth(1).unwrap_or_else(|| "demo.png".into());
    let png = std::fs::read(&path)?;

    let pager = Pager::new();
    let mut source = InMemorySource::new();
    for i in 0..20 {
        writeln!(source, "before {i}")?;
    }
    // On a terminal without kitty graphics the alt text is shown instead
    write!(source, "{}", pager.push_image(&png, 60, 15, "[image]")?)?;
    for i in 0..60 {
        writeln!(source, "after {i}")?;
    }
    pager.set_data_source(source)?;
    minus::page_all(pager)
}
