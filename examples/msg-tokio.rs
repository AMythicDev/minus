use minus::error::MinusError;
use minus::source::InMemorySource;
use std::{fmt::Write, time::Duration};
use tokio::{join, task::spawn_blocking, time::sleep};

#[tokio::main]
async fn main() -> Result<(), MinusError> {
    let source = InMemorySource::new();

    let output = minus::Pager::new();
    output.set_data_source(source.clone())?;

    let increment = async {
        for i in 0..=10_u32 {
            writeln!(&source, "{i}")?;
            sleep(Duration::from_millis(100)).await;
        }
        output.send_message("No more output to come")?;
        Result::<_, MinusError>::Ok(())
    };

    let output = output.clone();
    let (res1, res2) = join!(
        spawn_blocking(move || minus::dynamic_paging(output)),
        increment
    );
    res1.unwrap()?;
    res2?;
    Ok(())
}
