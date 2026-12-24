//! nixbox-pin, see src/apps/pin.rs.

use std::path::Path;

use nixbox::pin;

fn main() {
    let given: Vec<String> = std::env::args().skip(1).collect();
    let [apps, versions] = given.as_slice() else {
        eprintln!("{}", pin::USAGE);
        std::process::exit(1);
    };
    if let Err(error) = pin::main(Path::new(apps), Path::new(versions)) {
        eprintln!("nixbox-pin: {error}");
        std::process::exit(1);
    }
}
