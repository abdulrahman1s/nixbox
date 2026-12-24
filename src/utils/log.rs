use std::io::Write;

/// Messages of the program go to the error output as `nixbox: …`; RUST_LOG
/// says how many.
pub fn start_logging(program: &'static str) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .format(move |out, record| writeln!(out, "{program}: {}", record.args()))
        .init();
}
