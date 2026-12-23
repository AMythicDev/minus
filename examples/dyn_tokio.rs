use minus::error::MinusError;
use minus::source::InMemorySource;
use std::{fmt::Write, time::Duration};
use tokio::{join, task::spawn_blocking, time::sleep};

#[tokio::main]
async fn main() -> Result<(), MinusError> {
    // The shared source: the app feeds it, minus reads it
    let source = InMemorySource::new();

    let output = minus::Pager::new();
    output.set_data_source(source.clone())?;
    let output2 = output.clone();
    let increment = async move {
        for i in 0..=100_u32 {
            // `source` is a shared handle, so it can be written to without being `mut`
            writeln!(&source, "{i}")?;
            sleep(Duration::from_millis(100)).await;
        }
        Result::<_, MinusError>::Ok(())
    };

    let (res1, res2) = join!(
        spawn_blocking(move || minus::dynamic_paging(output2)),
        increment
    );
    res1.unwrap()?;
    res2?;
    Ok(())
}
