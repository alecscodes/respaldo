use std::process::ExitCode;

use laravel::config::Env;

fn main() -> ExitCode {
    match app::storage::prepare(&Env::from_process()) {
        Ok(key) => app::configure().with_env("APP_KEY", key).run(),
        Err(error) => {
            eprintln!("The panel cannot start: {error}");
            ExitCode::FAILURE
        }
    }
}
