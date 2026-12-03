//! Typed, validated runtime configuration.
//!
//! Configuration is read exactly once at startup with [`Config::from_env`]. Parsing and
//! cross-field validation live here so the rest of the app receives plain values and cannot
//! accidentally bind a public interface without the explicit `ALLOW_PUBLIC_BIND` opt-in.
//!
//! Defaults favor a local, single-user deployment: loopback only, a fixed port, a local SQLite
//! file, and no authentication. Production deployments set the same knobs through environment
//! files or systemd/Compose environments.

use std::{
    env, fmt,
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail};

/// Local default database path when `DATABASE_URL` is unset.
const DEFAULT_DATABASE_URL: &str = "sqlite://data/customer-hub.db";

/// SQLite durability mode selected by `DB_SYNCHRONOUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbSynchronous {
    /// `synchronous=NORMAL`: fast, may lose the newest transactions on an OS crash.
    Normal,
    /// `synchronous=FULL`: every commit is flushed; slower writes, stronger durability.
    Full,
}

/// Log output format selected by `LOG_FORMAT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable text for local development.
    Text,
    /// One JSON object per line, suitable for container/systemd collectors.
    Json,
}

/// Role granted by a bearer token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthRole {
    /// May read every protected endpoint.
    Read,
    /// May read and mutate.
    Write,
}

/// One named bearer token and the role it grants.
#[derive(Debug, Clone)]
pub struct AuthToken {
    /// Actor label recorded on audit events.
    pub name: String,
    /// Shared secret compared in constant time.
    pub token: String,
    /// Permission granted by this token.
    pub role: AuthRole,
}

/// Fully validated runtime configuration.
///
/// Values are plain data so [`crate::api::AppSettings`] can be built without re-reading the
/// environment. The custom [`fmt::Debug`] implementation keeps the token redacted so a future
/// diagnostic log cannot leak it.
#[derive(Clone)]
pub struct Config {
    /// Address to bind. Non-loopback values require `allow_public_bind`.
    pub host: IpAddr,
    /// Fixed TCP port. Port `0` is rejected because probes and clients need a known target.
    pub port: u16,
    /// SQLite URL, for example `sqlite://data/customer-hub.db`.
    pub database_url: String,
    /// Directory served as the frontend fallback.
    pub static_dir: PathBuf,
    /// Text or JSON tracing output.
    pub log_format: LogFormat,
    /// Maximum SQLite pool connections (in-memory databases are always capped at one).
    pub max_connections: u32,
    /// SQLite busy timeout used when a writer waits for a lock.
    pub busy_timeout: Duration,
    /// SQLite durability mode (`DB_SYNCHRONOUS`).
    pub synchronous: DbSynchronous,
    /// Per-request timeout enforced by the Axum middleware.
    pub request_timeout: Duration,
    /// Maximum graceful-shutdown window before connections are closed.
    pub shutdown_timeout: Duration,
    /// Grace period between reporting not-ready and closing the listener.
    ///
    /// Load balancers need a window to stop routing to a draining instance; the
    /// default is two seconds and may be zero for single-process deployments.
    pub drain_delay: Duration,
    /// Maximum request body size; the router returns `413` above this.
    pub max_body_bytes: usize,
    /// Host names accepted in the `Host` header. `*` disables the check.
    pub allowed_hosts: Vec<String>,
    /// Explicit browser origins allowed to call the API. Empty disables CORS.
    ///
    /// Values are absolute `http(s)://host[:port]` origins; `*` is rejected so a
    /// bearer-token deployment cannot accidentally allow every origin.
    pub cors_allowed_origins: Vec<String>,
    /// Required before binding a non-loopback address.
    pub allow_public_bind: bool,
    /// Optional bearer token required for API requests when set.
    ///
    /// The token is trimmed; an empty value disables auth. Validation requires at least 16
    /// characters so a short accidental value cannot silently become the only credential.
    pub auth_token: Option<String>,
    /// Optional actor name recorded on audit events (`AUTH_ACTOR`).
    ///
    /// A shared bearer token cannot identify a person; this labels the audit trail with the
    /// token's role or the proxy's service name until real per-user identity exists.
    pub auth_actor: Option<String>,
    /// Named bearer tokens (`AUTH_TOKENS`), each with a role.
    ///
    /// An empty list means the API is unauthenticated. The legacy single `AUTH_TOKEN` is
    /// synthesised into a write token named after `AUTH_ACTOR` (or `api`).
    pub auth_tokens: Vec<AuthToken>,
}

impl Config {
    /// Load and validate all runtime configuration once at startup.
    ///
    /// Each variable is parsed independently, then [`Self::validate`] applies the cross-field
    /// rules (public bind, non-empty host allowlist, fixed port, token length). Defaults are
    /// intentionally local-first; see the module documentation.
    pub fn from_env() -> anyhow::Result<Self> {
        let port = parse_port(&env::var("PORT").unwrap_or_else(|_| "3000".into()))?;
        let host = parse_host(&env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into()))?;
        let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.into());
        let static_dir = resolve_static_dir(env::var_os("STATIC_DIR").map(PathBuf::from));
        let log_format =
            parse_log_format(&env::var("LOG_FORMAT").unwrap_or_else(|_| "text".into()))?;

        let max_connections = env::var("DB_MAX_CONNECTIONS")
            .ok()
            .map(|value| parse_u32(&value, "DB_MAX_CONNECTIONS", 1))
            .transpose()?
            .unwrap_or(5);

        let busy_timeout = Duration::from_millis(
            env::var("DB_BUSY_TIMEOUT_MS")
                .ok()
                .map(|value| parse_u64(&value, "DB_BUSY_TIMEOUT_MS", 1))
                .transpose()?
                .unwrap_or(5_000),
        );

        let synchronous = env::var("DB_SYNCHRONOUS")
            .ok()
            .map(|value| parse_synchronous(&value))
            .transpose()?
            .unwrap_or(DbSynchronous::Normal);

        let request_timeout = Duration::from_secs(
            env::var("REQUEST_TIMEOUT_SECS")
                .ok()
                .map(|value| parse_u64(&value, "REQUEST_TIMEOUT_SECS", 1))
                .transpose()?
                .unwrap_or(15),
        );

        let shutdown_timeout = Duration::from_secs(
            env::var("SHUTDOWN_TIMEOUT_SECS")
                .ok()
                .map(|value| parse_u64(&value, "SHUTDOWN_TIMEOUT_SECS", 1))
                .transpose()?
                .unwrap_or(10),
        );

        let drain_delay = Duration::from_secs(
            env::var("SHUTDOWN_DRAIN_SECS")
                .ok()
                .map(|value| parse_u64(&value, "SHUTDOWN_DRAIN_SECS", 0))
                .transpose()?
                .unwrap_or(2),
        );

        let max_body_bytes = env::var("MAX_BODY_BYTES")
            .ok()
            .map(|value| parse_usize(&value, "MAX_BODY_BYTES", 1_024))
            .transpose()?
            .unwrap_or(2 * 1024 * 1024);

        let allowed_hosts = parse_allowed_hosts(env::var("ALLOWED_HOSTS").ok());
        let cors_allowed_origins = parse_cors_origins(env::var("CORS_ALLOWED_ORIGINS").ok())?;
        let allow_public_bind = env::var("ALLOW_PUBLIC_BIND")
            .ok()
            .map(|value| parse_bool(&value, "ALLOW_PUBLIC_BIND"))
            .transpose()?
            .unwrap_or(false);
        let auth_token = env::var("AUTH_TOKEN")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let auth_actor = env::var("AUTH_ACTOR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let mut auth_tokens = parse_auth_tokens(env::var("AUTH_TOKENS").ok())?;
        if auth_tokens.is_empty()
            && let Some(token) = auth_token.clone()
        {
            auth_tokens.push(AuthToken {
                name: auth_actor.clone().unwrap_or_else(|| "api".to_owned()),
                token,
                role: AuthRole::Write,
            });
        }

        let config = Self {
            host,
            port,
            database_url,
            static_dir,
            log_format,
            max_connections,
            busy_timeout,
            synchronous,
            request_timeout,
            shutdown_timeout,
            drain_delay,
            max_body_bytes,
            allowed_hosts,
            cors_allowed_origins,
            allow_public_bind,
            auth_token,
            auth_actor,
            auth_tokens,
        };
        config.validate()?;

        Ok(config)
    }

    /// Cross-field checks that cannot be expressed by parsing a single environment variable.
    ///
    /// The public-bind guard is a deliberate fail-closed default: binding `0.0.0.0` by typo must
    /// not quietly expose an unauthenticated directory. `ALLOWED_HOSTS` must be non-empty because
    /// an empty allowlist would otherwise reject every request at runtime.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.host.is_loopback() && !self.allow_public_bind {
            bail!(
                "HOST is not a loopback address; set ALLOW_PUBLIC_BIND=1 to expose the service, \
                 preferably behind a TLS-terminating reverse proxy"
            );
        }

        if self.allowed_hosts.is_empty() {
            bail!("ALLOWED_HOSTS must contain at least one host name, or * to disable the check");
        }

        if self.port == 0 {
            bail!("PORT must be a fixed port so health checks and clients can reach the service");
        }

        // The legacy token is only used when no named tokens are configured.
        if self.auth_tokens.is_empty()
            && self
                .auth_token
                .as_deref()
                .is_some_and(|token| token.len() < 16)
        {
            bail!("AUTH_TOKEN must be at least 16 characters when set");
        }

        for entry in &self.auth_tokens {
            if entry.name.is_empty() || entry.name.chars().count() > 64 {
                bail!("AUTH_TOKENS names must be 1-64 characters");
            }
            if entry.name.chars().any(char::is_control) {
                bail!("AUTH_TOKENS names must not contain control characters");
            }
            if entry.token.chars().count() < 16 {
                bail!("AUTH_TOKENS tokens must be at least 16 characters");
            }
            if entry.token.chars().any(char::is_control) {
                bail!("AUTH_TOKENS tokens must not contain control characters");
            }
        }
        let mut names = std::collections::HashSet::new();
        if self
            .auth_tokens
            .iter()
            .any(|entry| !names.insert(entry.name.to_ascii_lowercase()))
        {
            bail!("AUTH_TOKENS names must be unique");
        }

        if let Some(actor) = &self.auth_actor {
            if actor.chars().count() > 64 {
                bail!("AUTH_ACTOR must be 64 characters or fewer");
            }
            if actor.chars().any(char::is_control) {
                bail!("AUTH_ACTOR must not contain control characters");
            }
        }

        Ok(())
    }
}

impl fmt::Debug for Config {
    /// Print every field except the bearer token, which is redacted.
    ///
    /// Startup logging may include configuration at debug level; a derived
    /// `Debug` would put the credential in the log stream.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database_url", &self.database_url)
            .field("static_dir", &self.static_dir)
            .field("log_format", &self.log_format)
            .field("max_connections", &self.max_connections)
            .field("busy_timeout", &self.busy_timeout)
            .field("synchronous", &self.synchronous)
            .field("request_timeout", &self.request_timeout)
            .field("shutdown_timeout", &self.shutdown_timeout)
            .field("drain_delay", &self.drain_delay)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("cors_allowed_origins", &self.cors_allowed_origins)
            .field("allow_public_bind", &self.allow_public_bind)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[redacted]"),
            )
            .field("auth_actor", &self.auth_actor)
            .field(
                "auth_tokens",
                &self
                    .auth_tokens
                    .iter()
                    .map(|entry| format!("{}:{:?}:[redacted]", entry.name, entry.role))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Parse common truthy/falsy spellings and report the variable name on failure.
fn parse_bool(value: &str, name: &str) -> anyhow::Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => bail!("{name} must be true or false, got '{other}'"),
    }
}

/// Split a comma-separated `ALLOWED_HOSTS` value into lower-case, trimmed entries.
///
/// An unset variable gets the loopback defaults. Empty entries are ignored so a trailing comma is
/// harmless, but an entirely empty value becomes an empty list and fails validation.
fn parse_allowed_hosts(value: Option<String>) -> Vec<String> {
    let Some(value) = value else {
        return vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
    };

    value
        .split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(|host| host.to_ascii_lowercase())
        .collect()
}

/// Parse `PORT` as a `u16`; out-of-range and non-numeric values get a clear message.
fn parse_port(value: &str) -> anyhow::Result<u16> {
    value.parse().with_context(|| "PORT must be a valid number")
}

/// Parse `HOST` as an IP address; hostnames are rejected because bind needs an address.
fn parse_host(value: &str) -> anyhow::Result<IpAddr> {
    value
        .parse()
        .with_context(|| "HOST must be a valid IP address, such as 127.0.0.1 or 0.0.0.0")
}

/// Parse `LOG_FORMAT`; `plain` is accepted as an alias for `text`.
fn parse_log_format(value: &str) -> anyhow::Result<LogFormat> {
    match value.trim().to_ascii_lowercase().as_str() {
        "text" | "plain" => Ok(LogFormat::Text),
        "json" => Ok(LogFormat::Json),
        other => bail!("LOG_FORMAT must be 'text' or 'json', got '{other}'"),
    }
}

/// Parse `AUTH_TOKENS` entries shaped as `name:role:token`.
///
/// Names and roles are case-insensitive on input; roles accept `read`/`reader` and
/// `write`/`writer`. Missing roles default to `write` for backwards compatibility.
fn parse_auth_tokens(value: Option<String>) -> anyhow::Result<Vec<AuthToken>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut tokens = Vec::new();
    for raw in value.split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let mut parts = raw.splitn(3, ':');
        let name = parts.next().unwrap_or_default().trim();
        let second = parts
            .next()
            .ok_or_else(|| anyhow::anyhow!("AUTH_TOKENS entries must look like name:role:token"))?;
        let (role, token) = match parts.next() {
            Some(token) => (second.trim(), token.trim()),
            None => ("write", second.trim()),
        };
        let role = match role.to_ascii_lowercase().as_str() {
            "read" | "reader" => AuthRole::Read,
            "write" | "writer" => AuthRole::Write,
            other => bail!("AUTH_TOKENS role must be read or write, got '{other}'"),
        };
        if name.is_empty() {
            bail!("AUTH_TOKENS entries must include a name");
        }
        tokens.push(AuthToken {
            name: name.to_owned(),
            token: token.to_owned(),
            role,
        });
    }
    Ok(tokens)
}

/// Parse `DB_SYNCHRONOUS`.
fn parse_synchronous(value: &str) -> anyhow::Result<DbSynchronous> {
    match value.trim().to_ascii_lowercase().as_str() {
        "normal" => Ok(DbSynchronous::Normal),
        "full" => Ok(DbSynchronous::Full),
        other => bail!("DB_SYNCHRONOUS must be 'normal' or 'full', got '{other}'"),
    }
}

/// Parse `CORS_ALLOWED_ORIGINS` into validated, deduplicated origins.
///
/// Only an absolute `http(s)://authority` form is accepted; wildcards are
/// rejected because the service can be configured with a shared bearer token.
fn parse_cors_origins(value: Option<String>) -> anyhow::Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };

    let mut origins = Vec::new();
    for raw in value.split(',') {
        let origin = raw.trim().trim_end_matches('/');
        if origin.is_empty() {
            continue;
        }
        if origin == "*" {
            bail!("CORS_ALLOWED_ORIGINS must list explicit origins; `*` is not supported");
        }
        let Some((scheme, authority)) = origin.split_once("://") else {
            bail!(
                "CORS_ALLOWED_ORIGINS entries must look like https://app.example.com, got '{origin}'"
            );
        };
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            bail!("CORS_ALLOWED_ORIGINS entries must use http or https, got '{origin}'");
        }
        if authority.is_empty()
            || authority.contains('/')
            || authority.contains(char::is_whitespace)
        {
            bail!(
                "CORS_ALLOWED_ORIGINS entries must contain only a scheme and authority, got '{origin}'"
            );
        }
        let normalized = format!("{scheme}://{}", authority.to_ascii_lowercase());
        if !origins.contains(&normalized) {
            origins.push(normalized);
        }
    }
    Ok(origins)
}

/// Parse a positive `u32` environment value with a named minimum.
fn parse_u32(value: &str, name: &str, minimum: u32) -> anyhow::Result<u32> {
    let parsed: u32 = value
        .parse()
        .with_context(|| format!("{name} must be a positive number"))?;
    if parsed < minimum {
        bail!("{name} must be at least {minimum}");
    }
    Ok(parsed)
}

/// Parse a positive `u64` environment value with a named minimum.
fn parse_u64(value: &str, name: &str, minimum: u64) -> anyhow::Result<u64> {
    let parsed: u64 = value
        .parse()
        .with_context(|| format!("{name} must be a positive number"))?;
    if parsed < minimum {
        bail!("{name} must be at least {minimum}");
    }
    Ok(parsed)
}

/// Parse a positive `usize` environment value with a named minimum.
fn parse_usize(value: &str, name: &str, minimum: usize) -> anyhow::Result<usize> {
    let parsed: usize = value
        .parse()
        .with_context(|| format!("{name} must be a positive number"))?;
    if parsed < minimum {
        bail!("{name} must be at least {minimum}");
    }
    Ok(parsed)
}

/// Resolve the frontend directory.
///
/// Prefer an explicit `STATIC_DIR`, then `static/` in the current directory, then `static/`
/// next to the running executable. This keeps `cargo run`, `cargo test`, and packaged binaries
/// working without requiring a particular working directory. The fallback is returned even if
/// it does not exist, so the server can report a clear 404 rather than failing startup.
fn resolve_static_dir(configured: Option<PathBuf>) -> PathBuf {
    if let Some(directory) = configured {
        return directory;
    }

    let from_working_directory = PathBuf::from("static");
    if from_working_directory.is_dir() {
        return from_working_directory;
    }

    if let Ok(executable) = env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let beside_binary = parent.join("static");
        if beside_binary.is_dir() {
            return beside_binary;
        }
    }

    from_working_directory
}

/// Create the parent directory of a file path if it does not already exist.
///
/// Used before SQLite creation and before writing a backup. A path with no parent (a bare file
/// name) is intentionally left alone.
pub fn ensure_parent_directory(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create directory {}", parent.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Unit tests for parsing, defaults, and cross-field validation.
    //!
    //! Environment mutation is avoided here; process-level environment coverage lives in
    //! `tests/startup.rs`, which spawns the real binary.

    use super::*;

    #[test]
    fn parses_valid_configuration_values() {
        assert_eq!(parse_port("3000").unwrap(), 3000);
        assert_eq!(parse_port("0").unwrap(), 0);
        assert_eq!(parse_host("127.0.0.1").unwrap().to_string(), "127.0.0.1");
        assert_eq!(parse_host("::1").unwrap().to_string(), "::1");
        assert_eq!(parse_log_format("JSON").unwrap(), LogFormat::Json);
        assert_eq!(parse_log_format("text").unwrap(), LogFormat::Text);
        assert_eq!(parse_log_format("plain").unwrap(), LogFormat::Text);
        assert_eq!(parse_u32("5", "DB_MAX_CONNECTIONS", 1).unwrap(), 5);
        assert_eq!(parse_u64("5000", "DB_BUSY_TIMEOUT_MS", 1).unwrap(), 5_000);
        assert_eq!(parse_usize("2048", "MAX_BODY_BYTES", 1).unwrap(), 2_048);
    }

    #[test]
    fn rejects_invalid_configuration_values() {
        assert!(parse_port("not-a-port").is_err());
        assert!(parse_port("70000").is_err());
        assert!(parse_host("localhost").is_err());
        assert!(parse_log_format("xml").is_err());
        assert!(parse_u32("0", "DB_MAX_CONNECTIONS", 1).is_err());
        assert!(parse_u64("0", "REQUEST_TIMEOUT_SECS", 1).is_err());
        assert!(parse_usize("0", "MAX_BODY_BYTES", 1_024).is_err());
    }

    #[test]
    fn explicit_static_directory_is_used_as_given() {
        assert_eq!(
            resolve_static_dir(Some(PathBuf::from("/tmp/customer-hub-static"))),
            PathBuf::from("/tmp/customer-hub-static")
        );
    }

    #[test]
    fn default_static_directory_is_relative_to_the_working_directory() {
        assert_eq!(resolve_static_dir(None), PathBuf::from("static"));
    }

    #[test]
    fn numeric_limits_reject_zero_and_small_values() {
        for value in ["0", "1023"] {
            assert!(
                parse_usize(value, "MAX_BODY_BYTES", 1_024).is_err(),
                "{value}"
            );
        }
        for value in ["0", "9"] {
            assert!(
                parse_u64(value, "REQUEST_TIMEOUT_SECS", 10).is_err(),
                "{value}"
            );
        }
        assert_eq!(parse_usize("1024", "MAX_BODY_BYTES", 1_024).unwrap(), 1_024);
        assert_eq!(parse_u64("10", "REQUEST_TIMEOUT_SECS", 10).unwrap(), 10);
    }

    fn test_config(host: &str, port: u16, allowed: &[&str], allow_public_bind: bool) -> Config {
        Config {
            host: host.parse().unwrap(),
            port,
            database_url: "sqlite::memory:".into(),
            static_dir: PathBuf::from("static"),
            log_format: LogFormat::Text,
            max_connections: 5,
            busy_timeout: Duration::from_secs(5),
            synchronous: DbSynchronous::Normal,
            request_timeout: Duration::from_secs(15),
            shutdown_timeout: Duration::from_secs(10),
            drain_delay: Duration::from_secs(2),
            max_body_bytes: 2 * 1024 * 1024,
            allowed_hosts: allowed.iter().map(|host| (*host).to_owned()).collect(),
            cors_allowed_origins: Vec::new(),
            allow_public_bind,
            auth_token: None,
            auth_actor: None,
            auth_tokens: Vec::new(),
        }
    }

    #[test]
    fn public_bind_requires_an_explicit_opt_in() {
        let loopback = test_config("127.0.0.1", 3000, &["localhost"], false);
        assert!(loopback.validate().is_ok());

        let public = test_config("0.0.0.0", 3000, &["localhost"], false);
        assert!(public.validate().is_err());

        let opted_in = test_config("0.0.0.0", 3000, &["localhost"], true);
        assert!(opted_in.validate().is_ok());
    }

    #[test]
    fn configuration_requires_allowed_hosts_and_a_fixed_port() {
        assert!(
            test_config("127.0.0.1", 3000, &[], false)
                .validate()
                .is_err()
        );
        assert!(
            test_config("127.0.0.1", 0, &["localhost"], false)
                .validate()
                .is_err()
        );

        let mut weak_token = test_config("127.0.0.1", 3000, &["localhost"], false);
        weak_token.auth_token = Some("short".into());
        assert!(weak_token.validate().is_err());

        let mut strong_token = test_config("127.0.0.1", 3000, &["localhost"], false);
        strong_token.auth_token = Some("a-token-with-enough-length".into());
        assert!(strong_token.validate().is_ok());

        let mut actor = test_config("127.0.0.1", 3000, &["localhost"], false);
        actor.auth_actor = Some("api".into());
        assert!(actor.validate().is_ok());
        actor.auth_actor = Some("x".repeat(65));
        assert!(actor.validate().is_err());
        actor.auth_actor = Some("bad\nactor".into());
        assert!(actor.validate().is_err());
    }

    #[test]
    fn parses_boolean_and_host_allowlists() {
        for value in ["1", "true", "YES", "on"] {
            assert!(parse_bool(value, "FLAG").unwrap());
        }
        for value in ["0", "false", "no", "OFF"] {
            assert!(!parse_bool(value, "FLAG").unwrap());
        }
        assert!(parse_bool("maybe", "FLAG").is_err());

        assert_eq!(
            parse_allowed_hosts(Some(" LocalHost, 127.0.0.1 ,, ::1 ".into())),
            vec!["localhost", "127.0.0.1", "::1"]
        );
        assert_eq!(
            parse_allowed_hosts(None),
            vec!["localhost", "127.0.0.1", "::1"]
        );
    }

    #[test]
    fn parses_durability_and_cors_origins() {
        assert_eq!(parse_synchronous("FULL").unwrap(), DbSynchronous::Full);
        assert_eq!(parse_synchronous("normal").unwrap(), DbSynchronous::Normal);
        assert!(parse_synchronous("turbo").is_err());

        assert_eq!(
            parse_cors_origins(Some(
                " https://App.Example.com/ , http://localhost:5173,, https://app.example.com "
                    .into()
            ))
            .unwrap(),
            vec!["https://app.example.com", "http://localhost:5173"]
        );
        assert!(parse_cors_origins(Some("*".into())).is_err());
        assert!(parse_cors_origins(Some("app.example.com".into())).is_err());
        assert!(parse_cors_origins(Some("https://app.example.com/path".into())).is_err());
        assert_eq!(parse_cors_origins(None).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn parses_named_auth_tokens() {
        let tokens = parse_auth_tokens(Some(
            "alice:read:aaaaaaaaaaaaaaaa, bob:writer:bbbbbbbbbbbbbbbb".into(),
        ))
        .unwrap();
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].name, "alice");
        assert_eq!(tokens[0].role, AuthRole::Read);
        assert_eq!(tokens[1].role, AuthRole::Write);
        assert!(parse_auth_tokens(Some("alice:admin:aaaaaaaaaaaaaaaa".into())).is_err());
        assert!(parse_auth_tokens(Some("alice".into())).is_err());

        let mut config = test_config("127.0.0.1", 3000, &["localhost"], false);
        config.auth_tokens = vec![
            AuthToken {
                name: "alice".into(),
                token: "aaaaaaaaaaaaaaaa".into(),
                role: AuthRole::Read,
            },
            AuthToken {
                name: "bob".into(),
                token: "bbbbbbbbbbbbbbbb".into(),
                role: AuthRole::Write,
            },
        ];
        assert!(config.validate().is_ok());
        config.auth_tokens[1].name = "ALICE".into();
        assert!(
            config.validate().is_err(),
            "names are unique case-insensitively"
        );
        config.auth_tokens[1].name = "bob".into();
        config.auth_tokens[1].token = "short".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn debug_output_redacts_the_token() {
        let mut config = test_config("127.0.0.1", 3000, &["localhost"], false);
        config.auth_token = Some("super-secret-token-value".into());
        config.auth_tokens = vec![AuthToken {
            name: "reader".into(),
            token: "named-secret-token-value".into(),
            role: AuthRole::Read,
        }];
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("super-secret-token-value"));
        assert!(!rendered.contains("named-secret-token-value"));
        assert!(rendered.contains("[redacted]"));
    }
}
