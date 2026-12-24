use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let given: Vec<_> = std::env::args_os().skip(1).collect();
    nixbox::tools::inspect::run(&given.iter().map(Path::new).collect::<Vec<_>>())
}
