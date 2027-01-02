//! Configuration: a plain serde struct, so a host can read it from a `[cms]` section of its own
//! config file, or set it in code.

use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Where the router is nested, e.g. `/cms`. Empty (or `/`) for the root.
    pub base_path: String,
    /// The public origin, e.g. `https://cms.example.com`. Used for absolute URLs in the specs.
    pub public_url: Option<String>,
    /// Holds the database file and media unless they are set separately.
    pub data_dir: PathBuf,
    /// The SQLite database file. Default: `<data_dir>/hazel-cms.db`.
    pub database: Option<PathBuf>,
    /// The directory of model files.
    pub models_dir: PathBuf,
    /// Where uploaded media go. Default: `<data_dir>/media`. Not used with `[cms.media.s3]`.
    pub media_dir: Option<PathBuf>,
    /// Upload limits, and S3 instead of the media directory (`[cms.media]`).
    pub media: MediaConfig,
    /// Login, sessions and API keys (`[cms.auth]`).
    pub auth: hazel_cms_http::AuthConfig,
    /// Serve the built-in admin UI under `<base_path>/admin/` (`admin_ui = false` turns it off,
    /// e.g. when a host app renders the admin components itself).
    pub admin_ui: bool,
    /// Revisions kept per entry, besides every revision that was published. 0 keeps all.
    pub keep_revisions: u32,
    /// Days the event log keeps changes, for the admin's "Recent changes" and for clients that
    /// reconnect (the SSE streams resume from it). 0 keeps all.
    pub event_retention_days: u32,
    /// Days that deleted entries stay in the trash, with their history. 0 keeps them until someone deletes them for
    /// good.
    pub trash_days: u32,
    /// The key that encrypts webhook signing secrets, 32 bytes in base64 (e.g. from
    /// `openssl rand -base64 32`). Best set from the environment (`HAZEL_CMS__SECRET_KEY`).
    /// Without it, the key is kept in `secret_key_file`.
    pub secret_key: Option<String>,
    /// Where the key is kept when `secret_key` is not set; created on first start. Default:
    /// `<data_dir>/hazel-cms.key`. Back it up with the database, but keep it out of copies of the
    /// database you hand to others.
    pub secret_key_file: Option<PathBuf>,
    /// Full-text search (`[cms.search]`).
    pub search: SearchConfig,
    /// Webhooks (`[cms.webhooks]`).
    pub webhooks: WebhooksConfig,
    /// Shared spaces (`[cms.spaces]`).
    pub spaces: SpacesConfig,
    /// People who edit one entry at the same time see each other type, over a WebSocket. Off, their
    /// changes are merged when they save.
    pub live_editing: bool,
    /// The MCP endpoint for AI agents (`[cms.mcp]`).
    pub mcp: McpConfig,
    /// The content languages, the default first, e.g. `["en", "de"]`. Models with
    /// `localized: true` keep a version per language.
    pub locales: Vec<String>,
    /// The time zone list filters work out `today` in, e.g. `Europe/Berlin` (an event without an
    /// end time stays upcoming until the end of its day there). Default: the system's time zone.
    pub time_zone: Option<String>,
}

/// `[cms.spaces]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpacesConfig {
    /// The least role that may create shared spaces: `viewer` (everyone with a role), `author`,
    /// `editor` (the default) or `admin`.
    pub create: hazel_cms_core::Role,
}

impl Default for SpacesConfig {
    fn default() -> Self {
        Self {
            create: hazel_cms_core::Role::Editor,
        }
    }
}

/// `[cms.mcp]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Serve `{base_path}/mcp`. Callers read what they could read through the APIs.
    pub enabled: bool,
    /// Callers may also create pages and change drafts, as far as their role or API key allows.
    /// Nothing is published or deleted this way.
    pub write_drafts: bool,
}

/// `[cms.search]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchConfig {
    /// `default` (words match as prefixes, diacritics ignored), `trigram` (substrings, any
    /// language) or a language for stemming: `german`, `english`, `french`, … Several languages
    /// are a list in the file, `["german", "english"]`, and `german, english` here. Changing it
    /// rebuilds the index at the next start.
    #[serde(deserialize_with = "one_or_more")]
    pub mode: String,
}

/// A text, or a list of them, which are joined with commas.
fn one_or_more<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, expecting = "a search mode, or a list of languages")]
    enum OneOrMore {
        One(String),
        More(Vec<String>),
    }
    match OneOrMore::deserialize(d)? {
        OneOrMore::One(s) => Ok(s),
        OneOrMore::More(l) if l.is_empty() => Err(serde::de::Error::custom("the list of languages is empty")),
        OneOrMore::More(l) => Ok(l.join(", ")),
    }
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self { mode: "default".into() }
    }
}

/// `[cms.webhooks]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebhooksConfig {
    /// Changes within this many milliseconds of each other go out as one delivery.
    pub debounce_ms: u64,
}

impl Default for WebhooksConfig {
    fn default() -> Self {
        Self { debounce_ms: 2000 }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_path: String::new(),
            public_url: None,
            data_dir: PathBuf::from("data"),
            database: None,
            models_dir: PathBuf::from("models"),
            media_dir: None,
            media: MediaConfig::default(),
            auth: hazel_cms_http::AuthConfig::default(),
            admin_ui: true,
            keep_revisions: 50,
            event_retention_days: 30,
            trash_days: 30,
            secret_key: None,
            secret_key_file: None,
            search: SearchConfig::default(),
            webhooks: WebhooksConfig::default(),
            spaces: SpacesConfig::default(),
            live_editing: true,
            mcp: McpConfig::default(),
            locales: Vec::new(),
            time_zone: None,
        }
    }
}

/// `[cms.media]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaConfig {
    /// The largest upload, in MB. It is held in memory while it is looked into.
    pub max_size_mb: u64,
    /// The largest upload with `?opaque=true`, in MB, which goes to disk as it comes. 0 (the default): as `max_size_mb`.
    pub opaque_max_size_mb: u64,
    /// Accepted types, sniffed from the bytes: `image/png`, or `image/*` for a family. `application/octet-stream`, named
    /// as such, lets an upload ask with `?opaque=true` to be stored without being looked into.
    pub allowed_types: Vec<String>,
    /// Deletes a file once no entry has used it for this many days: not in its draft, its published copy, a version in its
    /// history or a text people are typing. One in the trash uses its files, too. 0 (the default) keeps unused files in the library.
    pub delete_unused_after_days: u32,
    /// Keep media in S3 (or an S3-compatible store) instead of `media_dir`.
    pub s3: Option<crate::S3Media>,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            max_size_mb: 20,
            opaque_max_size_mb: 0,
            allowed_types: hazel_cms_http::DEFAULT_ALLOWED_TYPES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            delete_unused_after_days: 0,
            s3: None,
        }
    }
}

impl Config {
    pub fn database_path(&self) -> PathBuf {
        self.database
            .clone()
            .unwrap_or_else(|| self.data_dir.join("hazel-cms.db"))
    }

    pub fn secret_key_path(&self) -> PathBuf {
        self.secret_key_file
            .clone()
            .unwrap_or_else(|| self.data_dir.join("hazel-cms.key"))
    }

    pub fn media_path(&self) -> PathBuf {
        self.media_dir.clone().unwrap_or_else(|| self.data_dir.join("media"))
    }
}

/// Loads any config struct from a TOML file (optional) plus environment overrides.
///
/// Environment variables start with `prefix` and use `__` between levels: with prefix
/// `HAZEL_`, `HAZEL_LISTEN` sets `listen` and `HAZEL_CMS__BASE_PATH` sets `cms.base_path`.
pub fn load<T>(file: Option<&Path>, prefix: &str) -> Result<T, Box<figment::Error>>
where
    T: Serialize + for<'de> Deserialize<'de> + Default,
{
    let mut figment = Figment::from(Serialized::defaults(T::default()));
    if let Some(file) = file {
        if !file.exists() {
            let msg = format!("config file {} does not exist", file.display());
            return Err(Box::new(figment::Error::from(msg)));
        }
        figment = figment.merge(Toml::file(file));
    }
    figment
        .merge(Env::prefixed(prefix).split("__"))
        .extract()
        .map_err(Box::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, Serialize, Deserialize)]
    #[serde(default)]
    struct HostConfig {
        listen: String,
        cms: Config,
    }

    #[test]
    #[allow(clippy::result_large_err)]
    fn reads_a_cms_section_and_env_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("host.toml");
        std::fs::write(
            &file,
            "listen = \"0.0.0.0:1\"\n[cms]\nbase_path = \"/cms\"\nmodels_dir = \"m\"\n",
        )
        .unwrap();
        figment::Jail::expect_with(|jail| {
            jail.set_env("TESTHOST_CMS__DATA_DIR", "/srv/data");
            let c: HostConfig = load(Some(&file), "TESTHOST_").unwrap();
            assert_eq!(c.listen, "0.0.0.0:1");
            assert_eq!(c.cms.base_path, "/cms");
            assert_eq!(c.cms.models_dir, PathBuf::from("m"));
            assert_eq!(c.cms.database_path(), PathBuf::from("/srv/data/hazel-cms.db"));
            Ok(())
        });
    }

    #[test]
    #[allow(clippy::result_large_err)]
    fn search_takes_one_language_or_several() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.toml");
        let mode = |toml: &str| {
            std::fs::write(&file, format!("[cms.search]\nmode = {toml}\n")).unwrap();
            load::<HostConfig>(Some(&file), "NOPE_").map(|c| c.cms.search.mode)
        };
        assert_eq!(mode("\"german\"").unwrap(), "german");
        assert_eq!(mode("[\"german\", \"english\"]").unwrap(), "german, english");
        assert!(mode("[]").is_err());
        assert!(mode("3").is_err());
        figment::Jail::expect_with(|jail| {
            for value in ["german, english", "[german, english]"] {
                jail.set_env("SEARCHTEST_CMS__SEARCH__MODE", value);
                let c: HostConfig = load(None, "SEARCHTEST_").unwrap();
                assert_eq!(c.cms.search.mode, "german, english");
            }
            Ok(())
        });
    }

    #[test]
    fn rejects_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.toml");
        std::fs::write(&file, "[cms]\nbase_pth = \"/x\"\n").unwrap();
        assert!(load::<HostConfig>(Some(&file), "NOPE_").is_err());
    }
}
