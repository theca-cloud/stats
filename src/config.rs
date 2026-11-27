use std::{fs, net::SocketAddr};

use thiserror::Error;

use crate::{
    admin,
    sources::{DEFAULT_CE_TAGS_URL, DEFAULT_COMPUTER_MANIFEST_URL},
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{name} is required")]
    Missing { name: String },
    #[error("{name} is invalid: {reason}")]
    Invalid { name: String, reason: String },
}

#[derive(Debug)]
pub struct Config {
    pub database_url: String,
    pub listen_addr: SocketAddr,
    /// Where the CE's release tags are read (a list of `{name}`, GitHub's format).
    pub ce_tags_url: String,
    /// Where a computer app's update check is sent on to.
    pub computer_manifest_url: String,
    /// The dashboard's password, as the argon2id hash (a PHC string) read from
    /// the file `ADMIN_PASSWORD_FILE` names: never the password itself.
    pub admin_password_hash: String,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// The configuration from any source of variables (the environment, in a
    /// test a map). A secret may be given as `NAME`, or as `NAME__FILE`, the
    /// path of a file holding it (compose secrets).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let database_url = secret(&get, "DATABASE_URL")?.ok_or_else(|| ConfigError::Missing {
            name: "DATABASE_URL".to_owned(),
        })?;
        Ok(Self {
            database_url,
            listen_addr: listen_addr(&get)?,
            ce_tags_url: url(&get, "CE_TAGS_URL", DEFAULT_CE_TAGS_URL)?,
            computer_manifest_url: url(
                &get,
                "COMPUTER_MANIFEST_URL",
                DEFAULT_COMPUTER_MANIFEST_URL,
            )?,
            admin_password_hash: admin_password_hash(&get)?,
        })
    }
}

/// The address to listen on (and for the healthcheck to ask), which needs no
/// secret: `LISTEN_ADDR`, else every address on 8080.
pub fn listen_addr(get: &impl Fn(&str) -> Option<String>) -> Result<SocketAddr, ConfigError> {
    match get("LISTEN_ADDR") {
        Some(raw) => raw.parse().map_err(|error| ConfigError::Invalid {
            name: "LISTEN_ADDR".to_owned(),
            reason: format!("{error}"),
        }),
        None => Ok(SocketAddr::from(([0, 0, 0, 0], 8080))),
    }
}

fn secret(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
) -> Result<Option<String>, ConfigError> {
    let file_name = format!("{name}__FILE");
    match (get(name), get(&file_name)) {
        (Some(_), Some(_)) => Err(ConfigError::Invalid {
            name: name.to_owned(),
            reason: format!("set {name} or {file_name}, not both"),
        }),
        (Some(value), None) => Ok(Some(value)),
        (None, Some(path)) => fs::read_to_string(&path)
            .map(|content| Some(content.trim().to_owned()))
            .map_err(|error| ConfigError::Invalid {
                name: file_name,
                reason: format!("{path}: {error}"),
            }),
        (None, None) => Ok(None),
    }
}

/// The hash in the file `ADMIN_PASSWORD_FILE` names, which must be an argon2id
/// PHC string: a bcrypt hash, an empty file, or the password itself is refused
/// here, at start, not at the first login.
fn admin_password_hash(get: &impl Fn(&str) -> Option<String>) -> Result<String, ConfigError> {
    const NAME: &str = "ADMIN_PASSWORD_FILE";
    let invalid = |reason: String| ConfigError::Invalid {
        name: NAME.to_owned(),
        reason,
    };
    let path = get(NAME).ok_or_else(|| ConfigError::Missing {
        name: NAME.to_owned(),
    })?;
    let content = fs::read_to_string(&path).map_err(|error| invalid(format!("{path}: {error}")))?;
    let hash = content.trim();
    admin::parse_argon2id(hash).map_err(|error| invalid(format!("{path}: {error}")))?;
    Ok(hash.to_owned())
}

/// A variable holding an http(s) URL, else its default.
fn url(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: &str,
) -> Result<String, ConfigError> {
    let Some(raw) = get(name) else {
        return Ok(default.to_owned());
    };
    let invalid = |reason: String| ConfigError::Invalid {
        name: name.to_owned(),
        reason,
    };
    let parsed = reqwest::Url::parse(&raw).map_err(|error| invalid(error.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(invalid(format!("{scheme}: is not http or https"))),
    }
}
