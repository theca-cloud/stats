use std::process::ExitCode;

use theca_stats::{Config, RunError, config::listen_addr, healthcheck, run};
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    match std::env::args().nth(1).as_deref() {
        None => report(serve().map_err(|error| error.to_string())),
        Some("healthcheck") => report(check()),
        Some(_) => {
            eprintln!("usage: theca-stats [healthcheck]");
            ExitCode::from(2)
        }
    }
}

fn report(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Result<(), RunError> {
    let config = Config::from_env()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(config))
}

fn check() -> Result<(), String> {
    let addr = listen_addr(&|name| std::env::var(name).ok()).map_err(|error| error.to_string())?;
    healthcheck(addr).map_err(|error| error.to_string())
}
