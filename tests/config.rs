mod common;

use std::{collections::HashMap, fs, path::PathBuf};

use common::password_hash;
use theca_stats::{
    Config,
    config::ConfigError,
    sources::{DEFAULT_CE_TAGS_URL, DEFAULT_COMPUTER_MANIFEST_URL},
};
use uuid::Uuid;

/// A file in the temporary folder, removed when it goes out of scope.
struct File(PathBuf);

impl File {
    fn new(content: &str) -> Self {
        let path = std::env::temp_dir().join(format!("stats-test-{}", Uuid::new_v4()));
        fs::write(&path, content).unwrap();
        Self(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The configuration from exactly these variables.
fn from_only(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let vars: HashMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    Config::from_lookup(|name| vars.get(name).cloned())
}

/// The same, with a good `ADMIN_PASSWORD_FILE` unless the caller gives one.
fn from(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let good = File::new(&password_hash("x"));
    let mut all = pairs.to_vec();
    if !pairs.iter().any(|(name, _)| *name == "ADMIN_PASSWORD_FILE") {
        all.push(("ADMIN_PASSWORD_FILE", good.path()));
    }
    from_only(&all)
}

#[test]
fn the_database_url_is_required_and_the_address_defaults_to_every_interface() {
    assert_eq!(
        from(&[]).unwrap_err(),
        ConfigError::Missing {
            name: "DATABASE_URL".to_owned()
        }
    );
    let config = from(&[("DATABASE_URL", "postgres://a/b")]).unwrap();
    assert_eq!(config.database_url, "postgres://a/b");
    assert_eq!(config.listen_addr.to_string(), "0.0.0.0:8080");
}

#[test]
fn the_address_is_read_and_a_bad_one_is_refused() {
    let url = ("DATABASE_URL", "postgres://a/b");
    let config = from(&[url, ("LISTEN_ADDR", "127.0.0.1:9000")]).unwrap();
    assert_eq!(config.listen_addr.to_string(), "127.0.0.1:9000");
    assert!(matches!(
        from(&[url, ("LISTEN_ADDR", "everywhere")]),
        Err(ConfigError::Invalid { name, .. }) if name == "LISTEN_ADDR"
    ));
}

#[test]
fn a_secret_may_come_from_a_file_which_is_trimmed() {
    let file = File::new("postgres://from-file/db\n");
    let config = from(&[("DATABASE_URL__FILE", file.path())]).unwrap();
    assert_eq!(config.database_url, "postgres://from-file/db");
}

#[test]
fn a_secret_given_twice_or_from_a_missing_file_is_refused() {
    let both = from(&[
        ("DATABASE_URL", "postgres://a/b"),
        ("DATABASE_URL__FILE", "/nowhere"),
    ]);
    assert!(matches!(both, Err(ConfigError::Invalid { name, .. }) if name == "DATABASE_URL"));
    let missing = from(&[("DATABASE_URL__FILE", "/nowhere/at/all")]);
    assert!(matches!(missing, Err(ConfigError::Invalid { name, reason })
            if name == "DATABASE_URL__FILE" && reason.contains("/nowhere/at/all")));
}

#[test]
fn the_sources_default_to_github_and_a_url_that_is_not_http_is_refused() {
    let url = ("DATABASE_URL", "postgres://a/b");
    let config = from(&[url]).unwrap();
    assert_eq!(config.ce_tags_url, DEFAULT_CE_TAGS_URL);
    assert_eq!(config.computer_manifest_url, DEFAULT_COMPUTER_MANIFEST_URL);

    let config = from(&[
        url,
        ("CE_TAGS_URL", "http://127.0.0.1:9/tags"),
        ("COMPUTER_MANIFEST_URL", "https://example.test/m.json"),
    ])
    .unwrap();
    assert_eq!(config.ce_tags_url, "http://127.0.0.1:9/tags");
    assert_eq!(config.computer_manifest_url, "https://example.test/m.json");

    for (name, bad) in [
        ("CE_TAGS_URL", "file:///etc/passwd"),
        ("CE_TAGS_URL", "not a url"),
        ("COMPUTER_MANIFEST_URL", "ftp://example.test/m.json"),
    ] {
        assert!(
            matches!(from(&[url, (name, bad)]), Err(ConfigError::Invalid { name: n, .. }) if n == name),
            "{name}={bad}"
        );
    }
}

#[test]
fn the_admin_password_file_is_required_and_holds_an_argon2id_hash_which_is_trimmed() {
    let url = ("DATABASE_URL", "postgres://a/b");
    assert_eq!(
        from_only(&[url]).unwrap_err(),
        ConfigError::Missing {
            name: "ADMIN_PASSWORD_FILE".to_owned()
        }
    );
    let hash = password_hash("a password");
    let file = File::new(&format!("{hash}\n"));
    let config = from_only(&[url, ("ADMIN_PASSWORD_FILE", file.path())]).unwrap();
    assert_eq!(config.admin_password_hash, hash);
}

#[test]
fn a_file_that_is_not_an_argon2id_hash_stops_the_start_with_a_clear_error() {
    let url = ("DATABASE_URL", "postgres://a/b");
    let bcrypt = "$2b$12$abcdefghijklmnopqrstuuK6UUNHn8XpNPeN4rDq0S2I8JBFTHXe2";
    // A real argon2 hash, of the other variant.
    let argon2i = password_hash("x").replacen("$argon2id$", "$argon2i$", 1);
    assert!(argon2i.starts_with("$argon2i$"));
    for (what, content) in [
        ("a bcrypt hash", bcrypt),
        ("an empty file", ""),
        ("only a newline", "\n"),
        ("the password itself", "hunter2"),
        ("argon2i", argon2i.as_str()),
    ] {
        let file = File::new(content);
        let error = from_only(&[url, ("ADMIN_PASSWORD_FILE", file.path())]).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid { name, reason }
                if name == "ADMIN_PASSWORD_FILE" && reason.contains(file.path())),
            "{what}: {error}"
        );
    }
    // The file does not exist.
    let error = from_only(&[url, ("ADMIN_PASSWORD_FILE", "/nowhere/at/all")]).unwrap_err();
    assert!(
        matches!(&error, ConfigError::Invalid { name, reason }
            if name == "ADMIN_PASSWORD_FILE" && reason.contains("/nowhere/at/all")),
        "{error}"
    );
}
