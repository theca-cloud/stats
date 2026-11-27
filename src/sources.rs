//! What the update checks answer from. The latest CE is read from GitHub's tags
//! (the CE publishes no GitHub release, only tags), the computer app's latest
//! release is its manifest on GitHub, which the check redirects to.

use std::{
    sync::{Arc, RwLock},
    time::Duration,
};

use reqwest::StatusCode;
use semver::Version;
use serde::Deserialize;
use thiserror::Error;

pub const DEFAULT_CE_TAGS_URL: &str =
    "https://api.github.com/repos/theca-cloud/ce/tags?per_page=100";
pub const DEFAULT_COMPUTER_MANIFEST_URL: &str =
    "https://github.com/theca-cloud/computer/releases/latest/download/latest.json";
/// Where an instance's admin reads about the CE.
pub const CE_PAGE: &str = "https://hub.docker.com/r/thecacloud/ce";

/// GitHub's anonymous API allows 60 requests an hour: one an hour is far below.
const EVERY: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("asking the source: {0}")]
    Request(#[from] reqwest::Error),
    #[error("the source answered {0}")]
    Status(StatusCode),
    #[error("the source did not answer a list of tags: {0}")]
    Body(#[from] serde_json::Error),
    #[error("none of the tags is a release")]
    NoRelease,
}

/// The newest CE release we know, shared by the task that reads it and the
/// requests that answer with it.
#[derive(Clone, Default)]
pub struct Latest(Arc<RwLock<Option<String>>>);

impl Latest {
    pub fn get(&self) -> Option<String> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, version: &Version) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(version.to_string());
    }
}

#[derive(Deserialize)]
struct Tag {
    name: String,
}

/// The highest release among GitHub's tags: a leading `v` is dropped (0.x's
/// tags had one), what isn't a semantic version is ignored, and so is a
/// pre-release. The order of the list is no help: GitHub puts `v0.2.0` first.
/// (One page of 100 tags: the CE is nowhere near that many.)
fn highest(body: &[u8]) -> Result<Version, SourceError> {
    let tags: Vec<Tag> = serde_json::from_slice(body)?;
    tags.iter()
        .filter_map(|tag| Version::parse(tag.name.strip_prefix('v').unwrap_or(&tag.name)).ok())
        .filter(|version| version.pre.is_empty())
        .max()
        .ok_or(SourceError::NoRelease)
}

pub fn client() -> Result<reqwest::Client, reqwest::Error> {
    // reqwest brings no TLS provider of its own and panics without one, even
    // for plain http: ring, as core does (no C build). Already installed: fine.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("theca-stats/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .build()
}

/// Reads the tags once. A read that fails, or finds no release, leaves what was
/// known as it was.
pub async fn refresh(
    client: &reqwest::Client,
    url: &str,
    latest: &Latest,
) -> Result<(), SourceError> {
    let response = client.get(url).send().await?;
    if !response.status().is_success() {
        return Err(SourceError::Status(response.status()));
    }
    let version = highest(&response.bytes().await?)?;
    latest.set(&version);
    Ok(())
}

/// Reads the tags now and every hour.
pub async fn watch(client: reqwest::Client, url: String, latest: Latest) {
    loop {
        match refresh(&client, &url, &latest).await {
            Ok(()) => tracing::info!(latest = ?latest.get(), "read the CE's tags"),
            Err(error) => tracing::warn!(%error, "could not read the CE's tags"),
        }
        tokio::time::sleep(EVERY).await;
    }
}
