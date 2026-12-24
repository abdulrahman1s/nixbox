//! nixbox-record, see src/activity/recorder.rs.

fn main() {
    if let Err(error) = nixbox::activity::recorder::main() {
        eprintln!("nixbox-record: {error}");
        std::process::exit(1);
    }
}
