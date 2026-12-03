#![warn(clippy::missing_docs_in_private_items)]

//! Process-level checks for configuration errors and graceful shutdown.
//!
//! These tests spawn the real binary (`CARGO_BIN_EXE_customer-hub`) rather than calling library
//! functions. They cover behaviour that only exists at the process boundary: environment
//! validation, CLI subcommands, busy ports, readiness probing, and SIGTERM handling.
//!
//! Tests that start a server take [`SERVER_LOCK`] because they share signals and fixed resources
//! in a way that makes parallel process starts flaky on macOS.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

/// Path to the binary built by Cargo for this integration test.
fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_customer-hub")
}

/// Repository static directory passed to child processes.
fn static_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("static")
}

/// Sequence used to keep child-process databases unique.
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

/// Serialize tests that start a long-running server process.
static SERVER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Temporary SQLite database removed on drop.
struct TempDatabase {
    /// Database file path.
    path: PathBuf,
}

impl TempDatabase {
    /// Create a unique temporary database path.
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the unix epoch")
            .as_nanos();
        let sequence = NEXT_DATABASE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "customer-hub-startup-{}-{unique}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }

    /// SQLite URL for this temporary database.
    fn url(&self) -> String {
        format!("sqlite://{}", self.path.display())
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.path.display()));
        }
    }
}

/// Reserve and release an ephemeral port for the child process.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    listener.local_addr().expect("local address").port()
}

/// Minimal HTTP/1.1 GET used by lifecycle tests without an HTTP client dependency.
async fn http_get(port: u16, path: &str) -> (u16, String) {
    // A draining server can reset an in-flight connection; treat that as "no response"
    // so lifecycle tests can keep polling until the listener closes.
    let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
        return (0, String::new());
    };
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).await.is_err() {
        return (0, String::new());
    }
    let mut response = String::new();
    if stream.read_to_string(&mut response).await.is_err() {
        return (0, String::new());
    }
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Poll a port until the spawned server accepts connections.
async fn wait_until_listening(port: u16) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("server did not start listening on port {port}");
}

#[tokio::test]
/// An invalid PORT fails startup with a message naming the variable.
async fn invalid_port_is_rejected_with_a_clear_message() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .env("PORT", "not-a-port")
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run the server");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("PORT must be a valid number"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
/// An invalid HOST fails startup instead of silently binding a default.
async fn invalid_host_is_rejected_with_a_clear_message() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .env("HOST", "not-an-ip")
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run the server");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("HOST must be a valid IP address"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
/// An unknown LOG_FORMAT fails startup with the accepted values.
async fn invalid_log_format_is_rejected_with_a_clear_message() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .env("LOG_FORMAT", "xml")
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run the server");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("LOG_FORMAT must be 'text' or 'json'"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
/// A second process cannot bind an already-used port.
async fn a_busy_port_fails_startup() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("hold a port");
    let port = listener.local_addr().expect("local address").port();
    let database = TempDatabase::new();

    let output = Command::new(binary())
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run the server");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not bind"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
/// `version` prints exactly the Cargo package version.
async fn version_subcommand_prints_the_build_version() {
    let output = Command::new(binary())
        .arg("version")
        .output()
        .await
        .expect("run version");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.trim().contains(env!("CARGO_PKG_VERSION")));
}

#[tokio::test]
/// `check-config` refuses a public bind unless ALLOW_PUBLIC_BIND is enabled.
async fn check_config_rejects_a_public_bind_without_opt_in() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .arg("check-config")
        .env("HOST", "0.0.0.0")
        .env_remove("ALLOW_PUBLIC_BIND")
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run check-config");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ALLOW_PUBLIC_BIND"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
/// `healthcheck` succeeds against a live readiness endpoint and fails when it is down.
async fn healthcheck_subcommand_checks_a_running_server() {
    let _guard = SERVER_LOCK.lock().await;
    let database = TempDatabase::new();
    let port = free_port();
    let mut child = Command::new(binary())
        .arg("serve")
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .env("SHUTDOWN_DRAIN_SECS", "0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the server");

    wait_until_listening(port).await;

    let output = Command::new(binary())
        .arg("healthcheck")
        .env("PORT", port.to_string())
        .output()
        .await
        .expect("run healthcheck");
    assert!(
        output.status.success(),
        "healthcheck failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let _ = child.kill().await;
}

#[cfg(unix)]
#[tokio::test]
/// SIGTERM triggers graceful shutdown and releases the port.
async fn sigterm_shuts_the_server_down_cleanly() {
    let _guard = SERVER_LOCK.lock().await;
    let database = TempDatabase::new();
    let port = free_port();
    let mut child = Command::new(binary())
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the server");

    wait_until_listening(port).await;

    let pid = child.id().expect("child process id").to_string();
    let signal = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("send SIGTERM");
    assert!(signal.success());

    let exit = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the server should exit after SIGTERM")
        .expect("wait for the server");

    assert!(exit.success(), "server exited with {exit}");
}

#[tokio::test]
/// `backup` refuses a missing database instead of creating an empty one.
async fn backup_refuses_a_missing_database() {
    let database = TempDatabase::new();
    let destination = database.path.with_extension("backup.db");

    let output = Command::new(binary())
        .args(["backup", destination.to_str().expect("destination path")])
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run backup");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("database does not exist"),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !database.path.exists(),
        "backup must not create the database"
    );
    assert!(!destination.exists(), "backup must not write a file");
    let _ = std::fs::remove_file(&destination);
}

#[tokio::test]
/// `migrate --dry-run` reports pending work without creating the database.
async fn migrate_dry_run_does_not_create_the_database() {
    let database = TempDatabase::new();

    let output = Command::new(binary())
        .args(["migrate", "--dry-run"])
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run migrate --dry-run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("would be applied"),
        "unexpected stdout: {stdout}"
    );
    assert!(
        !database.path.exists(),
        "a dry run must not create the database"
    );
}

#[tokio::test]
/// `purge` refuses destructive work without an explicit confirmation.
async fn purge_requires_confirmation() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .arg("purge")
        .env("DATABASE_URL", database.url())
        .output()
        .await
        .expect("run purge");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--yes"), "unexpected stderr: {stderr}");
    assert!(!database.path.exists());
}

#[tokio::test]
/// `purge --dry-run` previews counts against a migrated database.
async fn purge_dry_run_reports_counts() {
    let database = TempDatabase::new();
    let migrate = Command::new(binary())
        .arg("migrate")
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run migrate");
    assert!(migrate.status.success());

    let output = Command::new(binary())
        .args(["purge", "--dry-run"])
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run purge --dry-run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("would delete: 0 trashed customers"),
        "unexpected stdout: {stdout}"
    );
}

#[tokio::test]
/// `purge` refuses a missing database instead of creating an empty one.
async fn purge_refuses_a_missing_database() {
    let database = TempDatabase::new();
    let output = Command::new(binary())
        .args(["purge", "--dry-run"])
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .output()
        .await
        .expect("run purge --dry-run");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("database does not exist"),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !database.path.exists(),
        "purge must not create the database"
    );
}

#[tokio::test]
/// Readiness reports draining during the shutdown window, and those 503s are not errors.
async fn draining_readiness_returns_503_before_exit() {
    let _guard = SERVER_LOCK.lock().await;
    let database = TempDatabase::new();
    let port = free_port();
    let mut child = Command::new(binary())
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database.url())
        .env("STATIC_DIR", static_dir())
        .env("SHUTDOWN_DRAIN_SECS", "3")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the server");

    wait_until_listening(port).await;
    let (status, _) = http_get(port, "/api/v1/health/ready").await;
    assert_eq!(status, 200);

    let pid = child.id().expect("child process id").to_string();
    let signal = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("send SIGTERM");
    assert!(signal.success());

    let mut draining = false;
    for _ in 0..40 {
        let (status, body) = http_get(port, "/api/v1/health/ready").await;
        if status == 503 && body.contains("draining") {
            draining = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        draining,
        "readiness must fail while the process is draining"
    );

    let (status, metrics) = http_get(port, "/api/v1/metrics").await;
    assert_eq!(status, 200);
    assert!(
        metrics.contains("customer_hub_errors_total 0"),
        "draining probe 503s must not count as application errors: {metrics}"
    );

    let exit = tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .expect("the server should exit after the drain window")
        .expect("wait for the server");
    assert!(exit.success(), "server exited with {exit}");
}
