//! What clients send, checked. Everything that reaches the database passes
//! through here: a closed set of components, versions that are semver, platform
//! names from a list (anything else is `other`, so a stranger can't grow the
//! tables with random strings), and report counts only in their buckets.

use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::Error;

/// The two things that check for updates and report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    Instance,
    Computer,
}

impl Component {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "instance" => Ok(Self::Instance),
            "computer" => Ok(Self::Computer),
            other => Err(Error::bad_request(
                "unknown_component",
                format!(
                    "unknown component {:?}: instance or computer",
                    truncated(other)
                ),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "instance",
            Self::Computer => "computer",
        }
    }
}

const OSES: &[&str] = &["linux", "macos", "windows", "freebsd", "android", "ios"];
const ARCHES: &[&str] = &["x86_64", "aarch64", "arm", "x86", "riscv64"];
const PACKAGES: &[&str] = &["dmg", "exe", "appimage", "deb", "rpm", "cli", "ce", "dev"];
const OTHER: &str = "other";

/// A version and the system it runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub package: String,
}

impl Platform {
    pub fn new(
        version: &str,
        os: Option<&str>,
        arch: Option<&str>,
        package: Option<&str>,
    ) -> Result<Self, Error> {
        // MAJOR.MINOR.PATCH only: a pre-release or build part is free text a stranger
        // could use to mint a row per request. No client sends one: the app inside a
        // release candidate's image reports the last release's version.
        let parsed = (version.len() <= 32)
            .then(|| semver::Version::parse(version).ok())
            .flatten()
            .filter(|parsed| parsed.pre.is_empty() && parsed.build.is_empty())
            .ok_or_else(|| {
                Error::bad_request(
                    "invalid_version",
                    format!(
                        "{:?} is not a MAJOR.MINOR.PATCH version",
                        truncated(version)
                    ),
                )
            })?;
        Ok(Self {
            version: parsed.to_string(),
            os: known(os, OSES),
            arch: known(arch, ARCHES),
            package: known(package, PACKAGES),
        })
    }
}

/// The name from the list, whatever its case, else `other`.
fn known(raw: Option<&str>, list: &[&str]) -> String {
    raw.map(str::to_ascii_lowercase)
        .filter(|value| list.contains(&value.as_str()))
        .unwrap_or_else(|| OTHER.to_owned())
}

/// Which "first check" an update check is: of its UTC day, ISO week, month.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Firsts {
    pub day: bool,
    pub week: bool,
    pub month: bool,
}

impl Firsts {
    /// `d`, `w` and `m`, in any order; nothing is a check that is none of them.
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let mut firsts = Self::default();
        for letter in raw.chars() {
            match letter {
                'd' => firsts.day = true,
                'w' => firsts.week = true,
                'm' => firsts.month = true,
                _ => {
                    return Err(Error::bad_request(
                        "invalid_new",
                        "new holds d, w and m, in any order",
                    ));
                }
            }
        }
        Ok(firsts)
    }
}

/// A report, checked.
#[derive(Debug)]
pub struct Report {
    pub uuid: Uuid,
    pub component: Component,
    pub platform: Platform,
    pub counts: Value,
}

#[derive(Deserialize)]
struct Raw {
    uuid: Uuid,
    component: String,
    version: String,
    os: Option<String>,
    arch: Option<String>,
    package: Option<String>,
    counts: Map<String, Value>,
}

impl Report {
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        let raw: Raw = serde_json::from_slice(body)
            .map_err(|error| Error::bad_request("invalid_report", error.to_string()))?;
        let component = Component::parse(&raw.component)?;
        Ok(Self {
            uuid: raw.uuid,
            component,
            platform: Platform::new(
                &raw.version,
                raw.os.as_deref(),
                raw.arch.as_deref(),
                raw.package.as_deref(),
            )?,
            counts: Value::Object(counts(component, &raw.counts)?),
        })
    }
}

const COUNT: &[&str] = &["0", "1", "2-10", "11-100", "101-1000", ">1000"];
const BYTES: &[&str] = &["<1 GB", "<10 GB", "<100 GB", "<1 TB", "<10 TB", ">=10 TB"];
const STORAGE_KINDS: &[&str] = &["fs", "s3", "both"];
const CLIENT_KINDS: &[&str] = &["web", "computer", "mobile", "other"];

/// What a count's value looks like.
enum Shape {
    /// A number of things, in its bucket.
    Count,
    /// A size, in its bucket.
    Bytes,
    StorageKinds,
    Bool,
    /// A short label (an operating system's version).
    Text,
    /// A count per kind of client.
    Clients,
}

const INSTANCE: &[(&str, Shape)] = &[
    ("accounts", Shape::Count),
    ("accounts_active_30d", Shape::Count),
    ("organizations", Shape::Count),
    ("libraries", Shape::Count),
    ("stored_bytes", Shape::Bytes),
    ("storage_kinds", Shape::StorageKinds),
    ("oidc", Shape::Bool),
    ("clients_1d", Shape::Clients),
    ("clients_30d", Shape::Clients),
];

const COMPUTER: &[(&str, Shape)] = &[
    ("os_version", Shape::Text),
    ("gui", Shape::Bool),
    ("accounts", Shape::Count),
    ("sync_pairs", Shape::Count),
    ("drives", Shape::Count),
    ("service", Shape::Bool),
];

/// The report's counts: the keys this component knows, each in its buckets.
/// A key we don't know is dropped (a newer client than this collector), a key
/// we know with a value outside its buckets refuses the whole report.
fn counts(component: Component, raw: &Map<String, Value>) -> Result<Map<String, Value>, Error> {
    let known = match component {
        Component::Instance => INSTANCE,
        Component::Computer => COMPUTER,
    };
    let mut kept = Map::new();
    for (key, shape) in known {
        if let Some(value) = raw.get(*key) {
            kept.insert((*key).to_owned(), shape.check(key, value)?);
        }
    }
    Ok(kept)
}

impl Shape {
    fn check(&self, key: &str, value: &Value) -> Result<Value, Error> {
        let refused =
            |what: &str| Error::bad_request("invalid_counts", format!("counts.{key}: {what}"));
        match self {
            Self::Count => in_list(value, COUNT).ok_or_else(|| refused("not a count bucket")),
            Self::Bytes => in_list(value, BYTES).ok_or_else(|| refused("not a size bucket")),
            Self::StorageKinds => {
                in_list(value, STORAGE_KINDS).ok_or_else(|| refused("not fs, s3 or both"))
            }
            Self::Bool => value
                .is_boolean()
                .then(|| value.clone())
                .ok_or_else(|| refused("not a boolean")),
            Self::Text => value
                .as_str()
                .filter(|text| label(text))
                .map(|text| Value::String(text.to_owned()))
                .ok_or_else(|| refused("not a short label")),
            Self::Clients => {
                let per_kind = value.as_object().ok_or_else(|| refused("not an object"))?;
                let mut kept = Map::new();
                for kind in CLIENT_KINDS {
                    if let Some(count) = per_kind.get(*kind) {
                        kept.insert(
                            (*kind).to_owned(),
                            in_list(count, COUNT)
                                .ok_or_else(|| refused(&format!("{kind} is not a count bucket")))?,
                        );
                    }
                }
                Ok(Value::Object(kept))
            }
        }
    }
}

/// Where a bucket comes in its list (counts, then sizes, then the rest), so a
/// distribution reads from small to large. Unknown values come last.
pub fn bucket_rank(bucket: &str) -> usize {
    [COUNT, BYTES, STORAGE_KINDS]
        .iter()
        .flat_map(|list| list.iter())
        .position(|known| *known == bucket)
        .unwrap_or(usize::MAX)
}

/// What a count bucket stands for when the buckets are added up: about the middle
/// of it (an estimate, and the dashboard says so).
pub fn bucket_midpoint(bucket: &str) -> Option<u64> {
    match bucket {
        "0" => Some(0),
        "1" => Some(1),
        "2-10" => Some(6),
        "11-100" => Some(56),
        "101-1000" => Some(550),
        ">1000" => Some(1000),
        _ => None,
    }
}

fn in_list(value: &Value, list: &[&str]) -> Option<Value> {
    value
        .as_str()
        .filter(|text| list.contains(text))
        .map(|text| Value::String(text.to_owned()))
}

/// One to 40 characters of letters, digits, spaces and `._-+`.
fn label(text: &str) -> bool {
    (1..=40).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-+".contains(c))
}

/// A value from a client, cut short enough to show in a message.
fn truncated(raw: &str) -> String {
    raw.chars().take(40).collect()
}
