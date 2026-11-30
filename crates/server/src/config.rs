//! Runtime configuration: database connection and object-storage backend.
//!
//! Configuration sources (lowest to highest priority): built-in defaults → environment variables → `.env` file at the repo root.
//! Hence the "database connection info" is configured via the `DATABASE_URL` environment variable (with an optional `.env` file).

use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Default runtime data directory (relative to the current working directory = the deployment
/// directory of the service). All mutable state lives here — never inside the source tree.
pub const DEFAULT_DATA_DIR: &str = "./data";

/// Default SQLite metadata database (`<DATA_DIR>/aiapp.db`) when `DATABASE_URL` is not set.
pub fn default_database_url(data_dir: &Path) -> String {
    format!("sqlite://{}/aiapp.db", data_dir.display())
}

/// Application runtime configuration.
#[derive(Clone, Debug)]
pub struct AppConfig {
    /// Listen address (IP), default `0.0.0.0` (accessible externally when deployed). For local development set `127.0.0.1`.
    pub host: IpAddr,
    /// Listen port, default `8080`.
    pub port: u16,

    /// Metadata database connection string; the driver is selected by the prefix:
    /// - `postgres://user:pass@host:5432/dbname` → PostgreSQL (recommended for production)
    /// - `sqlite:///data/aiapp.db` → local SQLite file (zero dependencies)
    /// When `DATABASE_URL` is not set, `<DATA_DIR>/aiapp.db` is used (persisted, never in-memory).
    pub database_url: Option<String>,
    /// When true, failure to connect to the database causes an immediate exit (in production, rely on the orchestrator's retry,
    /// to avoid silently degrading to a non-persistent state that loses data). Default false.
    pub require_db: bool,

    /// Runtime data directory (`DATA_DIR`), default `./data` relative to the service working
    /// directory. Holds the SQLite database, artifact storage and generated build projects, so
    /// deploying the server means mounting one directory — nothing is written into the source tree.
    pub data_dir: PathBuf,

    /// Artifact storage backend: `local` / `cos` / `oss`, default `local`.
    pub storage_backend: String,
    /// Root directory for the `local` backend, default `<DATA_DIR>/storage`.
    pub storage_local_root: PathBuf,
    /// Frontend static-asset directory (template thumbnails, etc.), overridable at runtime via `STATIC_DIR`,
    /// defaulting to `./templates` relative to the current working directory.
    pub static_dir: PathBuf,

    /// Built Vue frontend directory (`WEB_DIR`). When it contains `index.html`, the web UI is served
    /// from it at `/`; otherwise the legacy embedded page (`index.html`) is used.
    pub web_dir: PathBuf,

    /// JWT signing secret. In production it must be set to a strong random value via `AUTH_SECRET`.
    pub auth_secret: String,
    /// Initial admin username, default `admin`.
    pub admin_username: String,
    /// Initial admin password, default `admin123` (written to the database on first startup).
    pub admin_password: String,

    /// Whether the "shared with organization" scope is offered (`ORG_SHARE_ENABLED`).
    /// Only enterprise / private deployments enable it; the standard build ships with
    /// personal + public scopes only.
    pub org_share_enabled: bool,

    // -- Tencent Cloud COS credentials (used when STORAGE_BACKEND=cos) --
    pub cos_secret_id: Option<String>,
    pub cos_secret_key: Option<String>,
    pub cos_bucket: Option<String>,
    pub cos_region: Option<String>,

    // -- Alibaba Cloud OSS credentials (used when STORAGE_BACKEND=oss) --
    pub oss_access_key_id: Option<String>,
    pub oss_access_key_secret: Option<String>,
    pub oss_bucket: Option<String>,
    pub oss_endpoint: Option<String>,
}

impl AppConfig {
    /// Load configuration from environment variables + `.env` file.
    pub fn from_env() -> Self {
        // Load .env if present (ignore failure and continue with env vars / defaults)
        let _ = dotenvy::dotenv();

        // Listen address: HOST accepts "0.0.0.0" / "127.0.0.1", etc.; defaults to externally accessible
        let host = std::env::var("HOST")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<IpAddr>().ok())
            .unwrap_or_else(|| IpAddr::from([0, 0, 0, 0]));

        let port = std::env::var("PORT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8080);

        let storage_backend = std::env::var("STORAGE_BACKEND")
            .ok()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local".to_string());

        // Runtime data directory: everything mutable (DB / artifacts / build projects) lives here,
        // outside the source tree, so a deployment only has to mount this one path.
        let data_dir = std::env::var("DATA_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR));

        let storage_local_root = std::env::var("STORAGE_LOCAL_ROOT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("storage"));

        let static_dir = std::env::var("STATIC_DIR")
            .map(|s| PathBuf::from(s.trim().to_string()))
            .unwrap_or_else(|_| PathBuf::from("templates"));

        // Vue build output: `npm --prefix crates/vue/frontend run build` produces `dist/`.
        // Missing build → the legacy embedded page keeps serving the market/runner.
        let web_dir = std::env::var("WEB_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("crates/vue/frontend/dist"));

        // When DATABASE_URL is not set, default to a SQLite file inside the runtime data directory
        let database_url = std::env::var("DATABASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| Some(default_database_url(&data_dir)));

        let require_db = std::env::var("REQUIRE_DB")
            .ok()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .map(|s| s == "1" || s == "true")
            .unwrap_or(false);

        let env_opt = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());

        // JWT secret: must be explicitly configured in production, otherwise use an insecure default and warn
        let auth_secret = env_opt("AUTH_SECRET")
            .unwrap_or_else(|| "dev-insecure-secret-change-me".to_string());
        if auth_secret == "dev-insecure-secret-change-me" {
            eprintln!(
                "[auth] Warning: AUTH_SECRET is not set; using an insecure default. In production, configure a strong random secret via the environment variable."
            );
        }

        let admin_username = env_opt("ADMIN_USERNAME").unwrap_or_else(|| "admin".to_string());
        let admin_password = env_opt("ADMIN_PASSWORD").unwrap_or_else(|| "admin123".to_string());
        if admin_password == "admin123" {
            eprintln!(
                "[auth] Warning: the admin password is the default admin123; in production change it via ADMIN_PASSWORD."
            );
        }

        // Organization sharing is an enterprise / private-deployment capability.
        let org_share_enabled = env_opt("ORG_SHARE_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .map(|v| v == "1" || v == "true" || v == "yes")
            .unwrap_or(false);

        AppConfig {
            host,
            port,
            database_url,
            require_db,
            data_dir,
            storage_backend,
            storage_local_root,
            static_dir,
            web_dir,
            auth_secret,
            admin_username,
            admin_password,
            org_share_enabled,
            cos_secret_id: env_opt("COS_SECRET_ID"),
            cos_secret_key: env_opt("COS_SECRET_KEY"),
            cos_bucket: env_opt("COS_BUCKET"),
            cos_region: env_opt("COS_REGION"),
            oss_access_key_id: env_opt("OSS_ACCESS_KEY_ID"),
            oss_access_key_secret: env_opt("OSS_ACCESS_KEY_SECRET"),
            oss_bucket: env_opt("OSS_BUCKET"),
            oss_endpoint: env_opt("OSS_ENDPOINT"),
        }
    }
}
