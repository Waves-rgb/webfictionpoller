//! Runtime configuration of the binary.
//!
//! Sources, each overriding the ones before it: the defaults; an optional
//! TOML file (`WFP_CONFIG`, else `webfictionpoller.toml` in the working
//! directory when one is there); environment variables named
//! `WFP_<SECTION>__<KEY>` (`WFP_SERVER__ADDR`); and last the names the
//! legacy deployment already sets (`ADDR`, `DATABASE_URL`, `DB_PATH`, …),
//! so the compose file in use starts this binary unchanged.
//!
//! No secret passes through here as a value. A secret is named by a
//! [`SecretSource`] — an environment variable, or a file that holds it (a
//! container secret) — and is read only when it is used.

use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};
use wf_core::{Error, Result};

/// How environment variables and files are read; the process in production,
/// a map in tests.
pub type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Everything the binary needs to know to run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Config {
    /// The listener and what sits in front of it.
    pub server: Server,
    /// Where the data lives.
    pub store: Store,
    /// Directories and files under the owner's control.
    pub paths: Paths,
    /// The outbound fetch pipeline.
    pub http: Http,
    /// Polling and the worker pool.
    pub sync: Sync,
    /// Metasearch.
    pub search: Search,
    /// atsu.moe account sync.
    pub atsu: Atsu,
    /// Housekeeping the app schedules itself.
    pub maintenance: Maintenance,
    /// Logging.
    pub log: Log,
}

/// The listener and what sits in front of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Server {
    /// `host:port` to listen on; a bare `:port` listens on every address.
    pub addr: String,
    /// Where users reach this instance from outside, e.g.
    /// `https://wfp.example.org` (no trailing slash). The atsu.moe OAuth
    /// redirect is derived from it unless `atsu.redirect_uri` is set.
    pub public_url: Option<String>,
    /// When session cookies carry `Secure`.
    pub cookie_secure: CookieSecure,
    /// Whether `X-Forwarded-For` and `X-Forwarded-Proto` from the peer may
    /// be trusted. Only behind a reverse proxy that sets them.
    pub trust_proxy_headers: bool,
}

/// The `Secure` attribute on cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CookieSecure {
    /// On requests that arrived over https (directly, or as a trusted proxy
    /// reports it).
    #[default]
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

/// Where the data lives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Store {
    /// A Postgres URL (`postgres://…`). When set it wins over the SQLite
    /// path, as `DATABASE_URL` did before.
    pub database_url: Option<String>,
    /// The SQLite file used when no Postgres URL is set.
    pub sqlite_path: PathBuf,
}

/// Directories and files under the owner's control. Relative paths are
/// taken from the working directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Paths {
    /// The root the other paths hang under when they are relative.
    pub data_dir: PathBuf,
    /// Chapter content, images and covers.
    pub blobs: PathBuf,
    /// The outbound HTTP cache.
    pub http_cache: PathBuf,
    /// Declarative providers (`*.toml`); `data_dir/providers` when unset.
    pub providers: Option<PathBuf>,
    /// The key that opens sealed secrets. Generated on first use. It must
    /// be on a volume: losing it loses every sealed secret.
    pub secret_key: PathBuf,
    /// A daily log file beside the console output; none when unset.
    pub log_dir: Option<PathBuf>,
}

/// The outbound fetch pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Http {
    /// A `FlareSolverr` sidecar, `http://host:8191`.
    pub flaresolverr_url: Option<String>,
    /// Whether the browser-profile client may be used on the escalation
    /// ladder.
    pub impersonation: bool,
    /// Whether a request may leave this instance. `false` refuses every
    /// outbound one and logs what it would have asked for: a rehearsal of a
    /// deployment against real data, or a restore that must not reach any
    /// site. (`WFP_HTTP__FETCHING=false`.)
    pub fetching: bool,
}

/// Polling and the worker pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Sync {
    /// Jobs run at once.
    pub workers: usize,
}

/// Metasearch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Search {
    /// How long one engine may take before its results are given up on.
    pub timeout_secs: u64,
    /// Engines left out of every search, by provider id.
    pub disabled: Vec<String>,
}

/// atsu.moe account sync. The client secret and the rich path's session
/// cookie are read from the environment when the deployment provides them,
/// and otherwise kept on the sync page: see [`crate::atsu`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Atsu {
    /// The developer app's client id. Account sync is off until it is set.
    pub client_id: Option<String>,
    /// The OAuth redirect URI. Derived from `server.public_url` when unset.
    pub redirect_uri: Option<String>,
    /// How often connected accounts are synchronised.
    pub sync_interval_secs: u64,
    /// How often the site's deployment version is watched for change.
    pub churn_interval_secs: u64,
    /// Which way changes flow: `pull`, `push` or `both`.
    pub direction: String,
    /// The unofficial path's progress write-back. Off.
    pub write_back: bool,
}

/// Housekeeping the app schedules itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Maintenance {
    /// How often old events and orphaned blobs are pruned.
    pub gc_interval_secs: u64,
    /// How long after startup the first prune is queued.
    pub gc_first_delay_secs: u64,
}

/// Logging.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Log {
    /// A `tracing` `EnvFilter` directive list, e.g. `info` or
    /// `info,wf_sync=debug`.
    pub filter: String,
    /// Console format.
    pub format: LogFormat,
}

/// Console log format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Human-readable.
    #[default]
    Pretty,
    /// One JSON object per line.
    Json,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            addr: ":8080".to_owned(),
            public_url: None,
            cookie_secure: CookieSecure::Auto,
            trust_proxy_headers: false,
        }
    }
}

impl Default for Store {
    fn default() -> Self {
        Self {
            database_url: None,
            sqlite_path: PathBuf::from("data/wfp.db"),
        }
    }
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            blobs: PathBuf::from("data/blobs"),
            http_cache: PathBuf::from("data/http-cache"),
            providers: None,
            secret_key: PathBuf::from("data/secret.key"),
            log_dir: None,
        }
    }
}

impl Default for Http {
    fn default() -> Self {
        Self {
            flaresolverr_url: None,
            impersonation: true,
            fetching: true,
        }
    }
}

impl Default for Sync {
    fn default() -> Self {
        Self { workers: 6 }
    }
}

impl Default for Search {
    fn default() -> Self {
        Self {
            timeout_secs: 6,
            disabled: Vec::new(),
        }
    }
}

impl Default for Atsu {
    fn default() -> Self {
        Self {
            client_id: None,
            redirect_uri: None,
            sync_interval_secs: 6 * 3600,
            churn_interval_secs: 6 * 3600,
            direction: "pull".to_owned(),
            write_back: false,
        }
    }
}

impl Default for Maintenance {
    fn default() -> Self {
        Self {
            gc_interval_secs: 24 * 3600,
            gc_first_delay_secs: 5 * 60,
        }
    }
}

impl Default for Log {
    fn default() -> Self {
        Self {
            filter: "info".to_owned(),
            format: LogFormat::Pretty,
        }
    }
}

/// The path atsu.moe sends the browser back to after consent.
pub const ATSU_CALLBACK_PATH: &str = "/sync/atsu/callback";

/// Which database to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Database {
    /// A SQLite file.
    Sqlite(PathBuf),
    /// Postgres, by URL.
    Postgres(String),
}

impl Config {
    /// Reads the configuration from the file and the environment.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the file does not parse, a value has
    /// the wrong shape, or the result contradicts itself.
    pub fn load() -> Result<Self> {
        Self::load_with(&process_env)
    }

    /// [`Config::load`] with the environment read through `get`.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when `WFP_CONFIG` names a file that is not
    /// there or does not parse, or as [`Config::assemble`].
    pub fn load_with(get: Lookup<'_>) -> Result<Self> {
        Self::assemble(&Self::figment(get)?, get)
    }

    fn figment(get: Lookup<'_>) -> Result<Figment> {
        let named = get("WFP_CONFIG");
        let path: PathBuf = named.clone().map_or_else(
            || Path::new("webfictionpoller.toml").to_path_buf(),
            PathBuf::from,
        );
        let mut figment = Figment::from(Serialized::defaults(Self::default()));
        if let Some(named) = named {
            // A file the operator named must be there and must parse.
            if !path.is_file() {
                return Err(Error::invalid(format!(
                    "WFP_CONFIG names {named}, which is not a file"
                )));
            }
            figment = figment.merge(Toml::file_exact(&path));
        } else if path.is_file() {
            figment = figment.merge(Toml::file(&path));
        }
        Ok(figment.merge(Env::prefixed("WFP_").split("__")))
    }

    /// Extracts the configuration and lays the legacy variable names over it.
    ///
    /// # Errors
    /// As [`Config::load`].
    pub fn assemble(figment: &Figment, get: Lookup<'_>) -> Result<Self> {
        let mut config: Self = figment
            .extract()
            .map_err(|err| Error::invalid(format!("configuration: {err}")))?;
        // The legacy names, as the Go program read them: `DATABASE_URL`
        // wins over `DB_PATH`.
        // One set to nothing was not set: a compose file that passes an empty
        // `LOG_DIR=` through must not make the log directory "".
        let given = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        if let Some(addr) = given("ADDR") {
            config.server.addr = addr;
        }
        if let Some(url) = given("DATABASE_URL") {
            config.store.database_url = Some(url);
        } else if let Some(path) = given("DB_PATH") {
            config.store.sqlite_path = PathBuf::from(path);
        }
        if let Some(dir) = given("STORAGE_FS_ROOT") {
            config.paths.blobs = PathBuf::from(dir);
        }
        if let Some(dir) = given("PROVIDERS_DIR") {
            config.paths.providers = Some(PathBuf::from(dir));
        }
        if let Some(path) = given("SECRET_KEY_PATH") {
            config.paths.secret_key = PathBuf::from(path);
        }
        if let Some(dir) = given("LOG_DIR") {
            config.paths.log_dir = Some(PathBuf::from(dir));
        }
        if let Some(value) = given("COOKIE_SECURE") {
            config.server.cookie_secure = match value.trim() {
                "false" => CookieSecure::Never,
                _ => CookieSecure::Always,
            };
        }
        if let Some(value) = given("FLARESOLVERR_URL") {
            config.http.flaresolverr_url = Some(value);
        }
        config.validate()?;
        Ok(config)
    }

    /// The database the configuration points at.
    #[must_use]
    pub fn database(&self) -> Database {
        match &self.store.database_url {
            Some(url) => Database::Postgres(url.clone()),
            None => Database::Sqlite(self.store.sqlite_path.clone()),
        }
    }

    /// The directory declarative providers are read from.
    #[must_use]
    pub fn providers_dir(&self) -> PathBuf {
        self.paths
            .providers
            .clone()
            .unwrap_or_else(|| self.paths.data_dir.join("providers"))
    }

    /// The addresses to listen on, in the order to try them. A bare
    /// `:port` listens on every address, as `net.Listen` did before: one
    /// socket for both families where IPv6 is there, the IPv4 one where
    /// it is not.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when `server.addr` is neither `:port` nor
    /// `host:port`.
    pub fn listen_addrs(&self) -> Result<Vec<std::net::SocketAddr>> {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

        let text = self.server.addr.trim();
        if let Some(port) = text.strip_prefix(':')
            && let Ok(port) = port.parse::<u16>()
        {
            return Ok(vec![
                SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            ]);
        }
        let addr: SocketAddr = text.parse().map_err(|_| {
            Error::invalid(format!(
                "server.addr {:?} is not host:port",
                self.server.addr
            ))
        })?;
        Ok(vec![addr])
    }

    /// The outward origin, `https://wfp.example.org`, never with a trailing
    /// slash. The app is served at the root of that origin, so a path, a
    /// query or credentials in the setting are refused rather than dropped.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when `server.public_url` is set and is not
    /// such an origin.
    pub fn public_url(&self) -> Result<Option<String>> {
        let Some(text) = &self.server.public_url else {
            return Ok(None);
        };
        let url: url::Url = text
            .parse()
            .map_err(|_| Error::invalid(format!("server.public_url {text:?} is not a URL")))?;
        let origin_only = matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/";
        if !origin_only {
            // The rejected setting is not repeated: it may hold credentials.
            return Err(Error::invalid(
                "server.public_url must be an http(s) origin such as \
                 https://wfp.example.org, without a path, a query or credentials",
            ));
        }
        Ok(Some(url.as_str().trim_end_matches('/').to_owned()))
    }

    /// The settings that hold no secrets, as a line for the log at startup.
    #[must_use]
    pub fn summary(&self) -> String {
        let database = match self.database() {
            Database::Sqlite(path) => format!("sqlite:{}", path.display()),
            // Never the URL: it carries the password.
            Database::Postgres(_) => "postgres".to_owned(),
        };
        format!(
            "listening on {}; {database}; data in {}; workers {}; fetching {}",
            self.server.addr,
            self.paths.data_dir.display(),
            self.sync.workers,
            if self.http.fetching { "on" } else { "off" }
        )
    }

    fn validate(&self) -> Result<()> {
        if self.sync.workers == 0 {
            return Err(Error::invalid("sync.workers must be at least 1"));
        }
        for (name, secs) in [
            ("search.timeout_secs", self.search.timeout_secs),
            ("atsu.sync_interval_secs", self.atsu.sync_interval_secs),
            ("atsu.churn_interval_secs", self.atsu.churn_interval_secs),
            (
                "maintenance.gc_interval_secs",
                self.maintenance.gc_interval_secs,
            ),
        ] {
            if secs == 0 {
                return Err(Error::invalid(format!("{name} must be greater than zero")));
            }
        }
        if !matches!(self.atsu.direction.as_str(), "pull" | "push" | "both") {
            return Err(Error::invalid("atsu.direction must be pull, push or both"));
        }
        if self.paths.blobs == self.paths.http_cache {
            return Err(Error::invalid(
                "paths.blobs and paths.http_cache must differ",
            ));
        }
        self.listen_addrs()?;
        self.public_url()?;
        self.atsu_redirect_uri()?;
        Ok(())
    }

    /// The OAuth redirect URI: as configured, or under the public URL.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when it is derived and no public URL is set,
    /// or when the configured one is not an http(s) URL.
    pub fn atsu_redirect_uri(&self) -> Result<Option<String>> {
        match &self.atsu.redirect_uri {
            Some(uri) => {
                let parsed: url::Url = uri.parse().map_err(|_| {
                    Error::invalid(format!("atsu.redirect_uri {uri:?} is not a URL"))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::invalid("atsu.redirect_uri must be http or https"));
                }
                Ok(Some(uri.clone()))
            }
            None => Ok(self
                .public_url()?
                .map(|base| format!("{base}{ATSU_CALLBACK_PATH}"))),
        }
    }
}

/// The process environment, blank values read as unset.
pub(crate) fn process_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use figment::Jail;
    use std::collections::BTreeMap;

    fn base() -> Figment {
        Figment::from(Serialized::defaults(Config::default()))
    }

    fn from_env(pairs: &[(&str, &str)]) -> Result<Config> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::assemble(&base(), &|name| map.get(name).cloned())
    }

    #[test]
    fn defaults_are_sane() {
        let config = from_env(&[]).unwrap();
        assert_eq!(config.server.addr, ":8080");
        assert_eq!(config.database(), Database::Sqlite("data/wfp.db".into()));
        // A bare port listens on every address, both families first.
        assert_eq!(
            config.listen_addrs().unwrap(),
            vec![
                "[::]:8080".parse().unwrap(),
                "0.0.0.0:8080".parse().unwrap()
            ]
        );
        assert_eq!(config.providers_dir(), PathBuf::from("data/providers"));
        assert_eq!(config.atsu_redirect_uri().unwrap(), None);
        assert_eq!(ATSU_CALLBACK_PATH, "/sync/atsu/callback");
        assert!(!config.summary().contains("postgres://"));
    }

    #[test]
    fn the_legacy_names_still_configure_the_binary() {
        let config = from_env(&[
            ("ADDR", "127.0.0.1:9000"),
            ("DB_PATH", "/data/legacy.db"),
            ("SECRET_KEY_PATH", "/data/secret.key"),
            ("PROVIDERS_DIR", "/data/providers"),
            ("STORAGE_FS_ROOT", "/data/blobs"),
            ("LOG_DIR", "/data/logs"),
            ("COOKIE_SECURE", "false"),
            ("FLARESOLVERR_URL", "http://flaresolverr:8191"),
        ])
        .unwrap();
        assert_eq!(config.server.addr, "127.0.0.1:9000");
        assert_eq!(
            config.listen_addrs().unwrap(),
            vec!["127.0.0.1:9000".parse().unwrap()]
        );
        assert_eq!(
            config.database(),
            Database::Sqlite("/data/legacy.db".into())
        );
        assert_eq!(config.paths.secret_key, PathBuf::from("/data/secret.key"));
        assert_eq!(config.providers_dir(), PathBuf::from("/data/providers"));
        assert_eq!(config.paths.blobs, PathBuf::from("/data/blobs"));
        assert_eq!(config.paths.log_dir, Some("/data/logs".into()));
        assert_eq!(config.server.cookie_secure, CookieSecure::Never);
        assert_eq!(
            config.http.flaresolverr_url.as_deref(),
            Some("http://flaresolverr:8191")
        );
    }

    #[test]
    // `Jail::expect_with` takes a closure returning figment's large error.
    #[allow(clippy::result_large_err)]
    fn fetching_off_is_a_setting_and_is_said_at_startup() {
        // The environment is read as the figment is built, so that happens
        // inside the jail, where the variable exists.
        let mut assembled: Option<Result<Config>> = None;
        Jail::expect_with(|jail| {
            jail.set_env("WFP_HTTP__FETCHING", "false");
            let figment = base().merge(Env::prefixed("WFP_").split("__"));
            assembled = Some(Config::assemble(&figment, &|_| None));
            Ok(())
        });
        let config = assembled.expect("assembled inside the jail").unwrap();
        assert!(!config.http.fetching);
        let summary = config.summary();
        assert!(summary.ends_with("fetching off"), "{summary}");
        assert!(
            Config::default().summary().ends_with("fetching on"),
            "and on unless said otherwise"
        );
    }

    #[test]
    fn a_legacy_name_set_to_nothing_was_not_set() {
        let config = from_env(&[
            ("DATABASE_URL", ""),
            ("LOG_DIR", " "),
            ("FLARESOLVERR_URL", "\t"),
        ])
        .unwrap();
        assert_eq!(
            config.database(),
            Database::Sqlite("data/wfp.db".into()),
            "an empty URL does not take the place of the SQLite file"
        );
        assert_eq!(config.paths.log_dir, None);
        assert_eq!(config.http.flaresolverr_url, None);
    }

    #[test]
    fn a_database_url_wins_over_the_sqlite_path_and_never_reaches_a_summary() {
        let config = from_env(&[
            ("DB_PATH", "/data/legacy.db"),
            (
                "DATABASE_URL",
                "postgres://wfp:sekret@db:5432/webfictionpoller",
            ),
        ])
        .unwrap();
        assert_eq!(
            config.database(),
            Database::Postgres("postgres://wfp:sekret@db:5432/webfictionpoller".into())
        );
        assert!(!config.summary().contains("sekret"), "{}", config.summary());
        assert!(!format!("{config:?}").is_empty());
    }

    #[test]
    fn cookie_secure_is_unless_literally_false_as_before() {
        for (value, expected) in [
            ("false", CookieSecure::Never),
            ("FALSE", CookieSecure::Always),
            ("true", CookieSecure::Always),
            ("1", CookieSecure::Always),
        ] {
            assert_eq!(
                from_env(&[("COOKIE_SECURE", value)])
                    .unwrap()
                    .server
                    .cookie_secure,
                expected,
                "{value}"
            );
        }
    }

    #[test]
    // `Jail::expect_with` takes a closure returning figment's large error.
    #[allow(clippy::result_large_err)]
    fn a_file_fills_sections_and_env_names_fill_keys() {
        // The environment is read as the figment is built, so that happens
        // inside the jail, where these variables exist.
        let mut assembled: Option<Result<Config>> = None;
        Jail::expect_with(|jail| {
            jail.set_env("WFP_SERVER__ADDR", "127.0.0.1:4300");
            jail.set_env("WFP_SERVER__COOKIE_SECURE", "never");
            jail.set_env("WFP_SYNC__WORKERS", "3");
            let figment = base()
                .merge(Toml::string(
                    "[server]\npublic_url = \"https://wfp.example.org/\"\n[search]\ndisabled = \
                     [\"ao3\"]\n",
                ))
                .merge(Env::prefixed("WFP_").split("__"));
            assembled = Some(Config::assemble(&figment, &|_| None));
            Ok(())
        });
        let config = assembled.expect("assembled inside the jail").unwrap();
        assert_eq!(config.server.addr, "127.0.0.1:4300");
        assert_eq!(config.server.cookie_secure, CookieSecure::Never);
        assert_eq!(config.sync.workers, 3);
        assert_eq!(config.search.disabled, vec!["ao3".to_owned()]);
        assert_eq!(
            config.public_url().unwrap().as_deref(),
            Some("https://wfp.example.org")
        );
        assert_eq!(
            config.atsu_redirect_uri().unwrap().as_deref(),
            Some("https://wfp.example.org/sync/atsu/callback")
        );
    }

    #[test]
    fn a_bad_value_names_its_key() {
        let figment = base().merge(Toml::string("[sync]\nworkers = 0\n"));
        let err = Config::assemble(&figment, &|_| None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.workers"), "{err}");

        let err = from_env(&[("ADDR", "nope")]).unwrap_err().to_string();
        assert!(err.contains("server.addr"), "{err}");
        for addr in ["8080", ":http", ":99999"] {
            let err = from_env(&[("ADDR", addr)]).unwrap_err().to_string();
            assert!(err.contains("server.addr"), "{addr}: {err}");
        }

        // An origin, or nothing.
        for public_url in [
            "https://wfp.example.org/wfp",
            "https://wfp.example.org?next=1",
            "https://someone:hunter2@wfp.example.org",
            "ftp://wfp.example.org",
        ] {
            let figment = base().merge(Toml::string(&format!(
                "[server]\npublic_url = {public_url:?}\n"
            )));
            let err = Config::assemble(&figment, &|_| None)
                .unwrap_err()
                .to_string();
            assert!(err.contains("server.public_url"), "{public_url}: {err}");
            assert!(!err.contains("hunter2"), "{err}");
        }
        let public_url = from_env(&[]).unwrap().public_url().unwrap();
        assert_eq!(public_url, None);

        let figment = base().merge(Toml::string(
            "[server]\npublic_url = \"http://192.168.1.104:8080/\"\n",
        ));
        let config = Config::assemble(&figment, &|_| None).unwrap();
        assert_eq!(
            config.atsu_redirect_uri().unwrap().as_deref(),
            Some("http://192.168.1.104:8080/sync/atsu/callback")
        );
    }

    #[test]
    // `Jail::expect_with` takes a closure returning figment's large error.
    #[allow(clippy::result_large_err)]
    fn a_named_file_is_read_and_a_missing_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.toml");
        std::fs::write(&good, "[sync]\nworkers = 2\n").unwrap();
        let missing = dir.path().join("missing.toml");
        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "[sync]\nworkers = \"two\"\n").unwrap();

        // The environment belongs to the whole process, so it is read in a
        // jail, apart from the test that sets variables in it.
        let mut loaded: Vec<Result<Config>> = Vec::new();
        Jail::expect_with(|_jail| {
            for name in [&good, &missing, &broken] {
                loaded.push(Config::load_with(&|key| {
                    (key == "WFP_CONFIG").then(|| name.display().to_string())
                }));
            }
            Ok(())
        });
        let mut loaded = loaded.into_iter();
        assert_eq!(loaded.next().unwrap().unwrap().sync.workers, 2);
        let err = loaded.next().unwrap().unwrap_err().to_string();
        assert!(err.contains("WFP_CONFIG"), "{err}");
        let err = loaded.next().unwrap().unwrap_err().to_string();
        assert!(err.contains("workers"), "{err}");
    }
}
