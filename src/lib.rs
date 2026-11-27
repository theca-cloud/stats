//! The collector behind stats.theca.rs. What it keeps: README.md.

pub mod admin;
pub mod api;
pub mod config;
pub mod dashboard;
pub mod error;
pub mod health;
pub mod input;
pub mod sources;
pub mod store;

use std::time::Duration;

use admin::{Admin, SESSION_LIFETIME};
use axum::{Router, http::HeaderValue};
use sqlx::{PgPool, postgres::PgPoolOptions};
use thiserror::Error;
use tokio::net::TcpListener;

pub use config::Config;
pub use health::healthcheck;
use sources::Latest;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    /// The newest CE release, read by `sources::watch`.
    pub latest_ce: Latest,
    /// Where a computer app's update check is sent on to.
    pub computer_manifest: HeaderValue,
    /// The dashboard's login and its sessions.
    pub admin: Admin,
}

impl AppState {
    pub fn new(pool: PgPool, computer_manifest_url: &str, admin: Admin) -> Result<Self, RunError> {
        Ok(Self {
            pool,
            latest_ce: Latest::default(),
            computer_manifest: HeaderValue::from_str(computer_manifest_url)
                .map_err(|_| RunError::ManifestUrl)?,
            admin,
        })
    }
}

pub fn router(state: AppState) -> Router {
    api::routes()
        .merge(admin::routes(state.clone()))
        .with_state(state)
}

#[derive(Debug, Error)]
pub enum RunError {
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migrations: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("listening: {0}")]
    Io(#[from] std::io::Error),
    #[error("COMPUTER_MANIFEST_URL cannot be sent as a Location")]
    ManifestUrl,
    #[error("reading the CE's tags: {0}")]
    Client(#[from] reqwest::Error),
    #[error("ADMIN_PASSWORD_FILE: {0}")]
    Admin(#[from] admin::AdminError),
}

/// Migrates the database, then serves until told to stop.
pub async fn run(config: Config) -> Result<(), RunError> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&config.database_url)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let admin = Admin::new(&config.admin_password_hash, SESSION_LIFETIME)?;
    let state = AppState::new(pool.clone(), &config.computer_manifest_url, admin)?;
    tokio::spawn(clean_up_daily(pool));
    tokio::spawn(sources::watch(
        sources::client()?,
        config.ce_tags_url,
        state.latest_ce.clone(),
    ));
    let listener = TcpListener::bind(config.listen_addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(stopping())
        .await?;
    Ok(())
}

/// What is kept no longer than 13 months is deleted at start and every day.
async fn clean_up_daily(pool: PgPool) {
    loop {
        match store::clean_up(&pool).await {
            Ok(removed) => tracing::info!(?removed, "clean-up"),
            Err(error) => tracing::error!(%error, "clean-up failed"),
        }
        tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
    }
}

/// Resolves on SIGTERM (a container's stop) or Ctrl-C.
async fn stopping() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("a SIGTERM handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
