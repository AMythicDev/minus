use minus::error::MinusError;
use minus::source::InMemorySource;
use parking_lot::Mutex;
use std::{sync::Arc, time::Duration};
use tokio::{join, task::spawn_blocking, time::sleep};

#[tokio::main]
async fn main() -> Result<(), MinusError> {
    let source = Arc::new(Mutex::new(InMemorySource::new()));

    let output = minus::Pager::new();
    output.set_data_source(source.clone())?;

    let increment = async {
        for i in 0..=10_u32 {
            source.lock().append(&format!("{i}\n"));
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
