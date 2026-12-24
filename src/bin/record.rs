use env_logger::{Builder, Env};
use nixbox::{recorder, utils::state_path};

fn main() {
    Builder::from_env(Env::default().default_filter_or("info"))
        .format_timestamp(None)
        .init();

    if let Err(error) = recorder::run_forever(&state_path()) {
        log::error!("{error}");
        std::process::exit(1);
    }
}
