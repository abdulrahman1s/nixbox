use std::path::Path;
use std::process::ExitCode;

use nixbox::commands::pin;

fn main() -> ExitCode {
    let given: Vec<String> = std::env::args().skip(1).collect();
    pin::run(&given.iter().map(Path::new).collect::<Vec<_>>())
}
