// This is an example of a pager that pages a file. It is similar to less, but in
// Rust. Hence the name `less-rs`. This example reads the file into an in-memory
// source; see the `file-source` example for paging a file without holding it in
// memory.
//
// This example uses a lot of `.expect()` and does not properly handle them. If
// someone is interested to add proper error handling, you are free to file pull
//requests. Libraries like anyhow and thiserror are generally preferred and minus
//also uses thiserror

use parking_lot::Mutex;
use std::env::args;
use std::fs::File;
use std::io::{BufReader, Read};
use std::sync::Arc;
use std::thread;

fn read_file(
    name: String,
    source: Arc<Mutex<minus::source::InMemorySource>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::open(name)?;
    let mut buff = String::new();
    let mut buf_reader = BufReader::new(file);
    buf_reader.read_to_string(&mut buff)?;
    // Feed the source; minus polls it and updates the display
    source.lock().append(&buff);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Get the file name from the command line
    // Typically, you want to use something like clap here, but we are not doing it
    // here to make the example simple
    let arguments: Vec<String> = args().collect();
    // Check if there are is at least two arguments including the program name
    if arguments.len() < 2 {
        // You probably want to do a graceful exit, but we are panicking here to make
        // example short
        panic!("Not enough arguments");
    }
    // Get the filename
    let filename = arguments[1].clone();
    // Initialize the configuration
    let source = Arc::new(Mutex::new(minus::source::InMemorySource::new()));
    let output = minus::Pager::new();
    output.set_prompt(&filename)?;
    output.set_data_source(source.clone())?;
    // Run the pager in a separate thread and feed the source afterwards
    let res1 = thread::spawn(move || minus::dynamic_paging(output));
    read_file(filename, source)?;
    res1.join().unwrap()?;
    Ok(())
}
