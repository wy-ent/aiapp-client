//! Metadata persistence layer (PostgreSQL or SQLite, auto-selected by the `DATABASE_URL` prefix).
//!
//! Stores platform/app-repository metadata: app registration info, users, and the admin prompt.
//! Uses an "in-memory hot cache + database persistence layer" strategy:
//! - When `DATABASE_URL` is not configured, defaults to a local SQLite file (`sqlite://./data/aiapp.db`),
//!   data is persisted. Only on connection/migration failure does `pool = None` degrade to no persistence.
//! - Once configured, data is loaded from the database at startup and write operations are written back
//!   synchronously, so nothing is lost across restarts.
//!
//! Driver selection (based on the `DATABASE_URL` prefix):
//! - `postgres://` / `postgresql://` → PostgreSQL (recommended for production, supports multiple connections)
//! - `sqlite://` / `sqlite:`          → local SQLite file (zero external dependencies, works out of the box)
//!
//! Uses the unified `sqlx::Any` driver with runtime `?` placeholders; no real database is needed at compile time.

use anyhow::Result;
use sqlx::any::{AnyPoolOptions, AnyRow};
use sqlx::{AnyPool, Row};
use std::path::PathBuf;

use crate::{config::AppConfig, AppUser, AppVersion, ContentAlert, GenJob, MarketApp, Org};

/// Database wrapper. A `None` pool means persistence is disabled (only in the degraded connection/migration failure case).
#[derive(Clone)]
pub struct Database {
    pool: Option<AnyPool>,
    /// True when the pool talks to PostgreSQL (affects schema introspection and upserts).
    is_pg: bool,
}

impl Database {
    /// Return SQL with `?` placeholders rewritten to `$1...$n` for PostgreSQL.
    /// Results are cached and leaked once per unique statement; the set is bounded.
    fn sql(&self, sql: &str) -> &'static str {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};

        static CACHE: OnceLock<Mutex<HashMap<(String, bool), &'static str>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let key = (sql.to_string(), self.is_pg);
        if let Some(hit) = cache.lock().unwrap().get(&key) {
            return hit;
        }
        let text = if self.is_pg {
            rewrite_placeholders(sql)
        } else {
            sql.to_string()
        };
        let leaked: &'static str = Box::leak(text.into_boxed_str());
        cache.lock().unwrap().insert(key, leaked);
        leaked
    }

    /// Normalize a SQLite connection string: sqlx resolves relative paths (especially `sqlite://./x`)
    /// unreliably, mistaking `./` for the root directory. Here relative paths are uniformly resolved to
    /// absolute paths and handed to sqlx in `sqlite:///abs` form.
    fn normalize_sqlite_url(url: &str) -> String {
        if !url.starts_with("sqlite") {
            return url.to_string();
        }
        // Extract the path portion, supporting sqlite:///abs, sqlite://./x, sqlite:./x, sqlite:x, etc.
        // Note that `sqlite:///abs` is really `sqlite://` + absolute path `/abs`; here we uniformly restore
        // the leading `/` so that strip_prefix("sqlite:///") does not eat the leading slash of an absolute
        // path as if it were part of the protocol prefix.
        let path = if let Some(p) = url.strip_prefix("sqlite:///") {
            format!("/{p}")
        } else if let Some(p) = url.strip_prefix("sqlite://") {
            p.to_string()
        } else if let Some(p) = url.strip_prefix("sqlite:") {
            p.to_string()
        } else {
            url.to_string()
        };
        // Strip the leading ./ to avoid redundant paths like /cwd/./data
        let path = path.trim_start_matches("./").to_string();
        let abs = if std::path::Path::new(&path).is_absolute() {
            path
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(&path).to_string_lossy().into_owned()
        } else {
            return url.to_string();
        };
        let base = format!("sqlite://{abs}");
        // ?mode=rwc lets sqlx create a new database when the file does not exist; otherwise it errors with code 14
        if base.contains('?') {
            format!("{base}&mode=rwc")
        } else {
            format!("{base}?mode=rwc")
        }
    }

    /// Initialize the connection pool; when `DATABASE_URL` is not configured, defaults to a local SQLite
    /// file (`DEFAULT_DATABASE_URL`) instead of falling back to an in-memory mode. Degrades to no
    /// persistence (non-fatal) on connection or migration failure; can be promoted to fatal via `REQUIRE_DB`.
    pub async fn init(cfg: &AppConfig) -> Self {
        // Register the Any driver table (PostgreSQL / SQLite features are enabled at compile time).
        sqlx::any::install_default_drivers();
        // When DATABASE_URL is not configured, default to `<DATA_DIR>/aiapp.db` (config layer already has a fallback)
        let url = cfg
            .database_url
            .clone()
            .unwrap_or_else(|| crate::config::default_database_url(&cfg.data_dir));
        // Normalize the SQLite path (relative paths resolved to absolute so sqlx can create the file correctly)
        let url = Self::normalize_sqlite_url(&url);
        let is_pg = url.starts_with("postgres");
        let driver = if is_pg { "PostgreSQL" } else { "SQLite" };
        // SQLite needs its parent directory to exist; create it in advance
        if let Some(p) = sqlite_db_path(&url) {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        eprintln!(
                            "[db] Failed to create SQLite parent directory {:?}: {e}",
                            parent
                        );
                    }
                }
            }
        }
        // Concurrent writes to a SQLite file database easily lock tables; a single connection is more stable. PostgreSQL uses a pool
        let max_conn = if is_pg { 5 } else { 1 };
        match AnyPoolOptions::new()
            .max_connections(max_conn)
            .connect(&url)
            .await
        {
            Ok(pool) => {
                let db = Database { pool: Some(pool), is_pg };
                if let Err(e) = db.migrate().await {
                    eprintln!("[db] Migration failed, persistence not enabled: {e}");
                    Database { pool: None, is_pg }
                } else {
                    println!("[db] Connected to {driver} ({url}), persistence enabled");
                    db
                }
            }
            Err(e) => {
                eprintln!("[db] Failed to connect to {driver}, persistence not enabled: {e}");
                Database { pool: None, is_pg }
            }
        }
    }

    /// Whether database persistence is enabled.
    pub fn enabled(&self) -> bool {
        self.pool.is_some()
    }

    /// Create tables (idempotent).
    pub async fn migrate(&self) -> Result<()> {
        let pool = match &self.pool {
            Some(p) => p,
            None => return Ok(()),
        };

        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS apps (
                id          TEXT PRIMARY KEY,
                name        TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                tags        TEXT NOT NULL DEFAULT '[]',
                platforms   TEXT NOT NULL DEFAULT '[]',
                capabilities TEXT NOT NULL DEFAULT '[]',
                cloud_keys  TEXT NOT NULL DEFAULT '[]',
                template    TEXT NOT NULL DEFAULT 'minimal',
                source      TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT '',
                version     TEXT NOT NULL DEFAULT '1.0.0',
                owner       TEXT NOT NULL DEFAULT 'me',
                visibility  TEXT NOT NULL DEFAULT 'private',
                status      TEXT NOT NULL DEFAULT 'draft',
                launches    BIGINT NOT NULL DEFAULT 0,
                report      TEXT NOT NULL DEFAULT '',
                review_note TEXT NOT NULL DEFAULT '',
                tier        TEXT NOT NULL DEFAULT 'open',
                category    TEXT NOT NULL DEFAULT 'tool',
                share       TEXT NOT NULL DEFAULT 'private',
                kind        TEXT NOT NULL DEFAULT 'app',
                hide_branding INTEGER NOT NULL DEFAULT 0,
                html        TEXT,
                wasm        TEXT,
                deployment  TEXT NOT NULL DEFAULT 'hosted',
                external_url TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;

        // Backfill legacy tables: add category / share scope columns.
        // Note that SQLite does not support `ADD COLUMN IF NOT EXISTS` (it errors syntactically);
        // we must first probe with PRAGMA table_info to see whether the column exists, and only then ALTER.
        self.ensure_column(pool, "apps", "category", "TEXT NOT NULL DEFAULT 'tool'")
            .await;
        self.ensure_column(pool, "apps", "share", "TEXT NOT NULL DEFAULT 'private'")
            .await;
        // Backfill legacy tables: add the run-mode (online/local) column, defaulting to local.
        self.ensure_column(pool, "apps", "net", "TEXT NOT NULL DEFAULT 'local'")
            .await;
        // Backfill legacy tables: app type (webpage vs regular) and branding toggle.
        self.ensure_column(pool, "apps", "kind", "TEXT NOT NULL DEFAULT 'app'")
            .await;
        self.ensure_column(pool, "apps", "hide_branding", "INTEGER NOT NULL DEFAULT 0")
            .await;
        // Backfill legacy tables: platform targets and capability requirements.
        self.ensure_column(pool, "apps", "capabilities", "TEXT NOT NULL DEFAULT '[]'")
            .await;
        // Backfill legacy tables: cloud-sync key whitelist (empty = every key is synced).
        self.ensure_column(pool, "apps", "cloud_keys", "TEXT NOT NULL DEFAULT '[]'")
            .await;
        // Backfill legacy tables: hosted (platform runtime) vs external (own server/domain/database).
        self.ensure_column(pool, "apps", "deployment", "TEXT NOT NULL DEFAULT 'hosted'")
            .await;
        self.ensure_column(pool, "apps", "external_url", "TEXT NOT NULL DEFAULT ''")
            .await;
        // Backfill legacy tables: self-contained HTML produced by the web experience generator.
        self.ensure_column(pool, "apps", "html", "TEXT").await;
        // Pending update staged for review: the live app keeps serving its current version until
        // an admin approves the new one.
        self.ensure_column(pool, "apps", "pending_version", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(pool, "apps", "pending_source", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(
            pool,
            "apps",
            "pending_description",
            "TEXT NOT NULL DEFAULT ''",
        )
        .await;
        self.ensure_column(pool, "apps", "pending_template", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(
            pool,
            "apps",
            "pending_created_at",
            "TEXT NOT NULL DEFAULT ''",
        )
        .await;
        self.ensure_column(pool, "apps", "pending_html", "TEXT")
            .await;
        self.ensure_column(pool, "apps", "pending_wasm", "TEXT")
            .await;
        self.ensure_column(pool, "apps", "pending_prompt", "TEXT NOT NULL DEFAULT ''")
            .await;
        // After backfilling category/share on legacy tables, mark historically public apps as publicly
        // shared, so they do not all become private and invisible
        let _ = sqlx::query(self.sql(
            "UPDATE apps SET share = 'public' WHERE share = 'private' AND visibility = 'public'",
        ))
        .execute(pool)
        .await;

        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS users (
                id             TEXT PRIMARY KEY,
                name           TEXT NOT NULL,
                role           TEXT NOT NULL DEFAULT 'user',
                status         TEXT NOT NULL DEFAULT 'active',
                apps_generated BIGINT NOT NULL DEFAULT 0,
                launches       BIGINT NOT NULL DEFAULT 0,
                incentive      BIGINT NOT NULL DEFAULT 0,
                org            TEXT NOT NULL DEFAULT 'main',
                created_at     TEXT NOT NULL DEFAULT '',
                password_hash  TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;

        // Backfill legacy tables: add password / org columns
        self.ensure_column(pool, "users", "password_hash", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(pool, "users", "org", "TEXT NOT NULL DEFAULT 'main'")
            .await;
        // Backfill legacy tables: add the "My Apps" (launch records) column, storing app ids as a JSON array
        self.ensure_column(pool, "users", "installed", "TEXT NOT NULL DEFAULT '[]'")
            .await;
        // Per-user AI API config (OpenAI-compatible)
        self.ensure_column(pool, "users", "ai_api_key", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(pool, "users", "ai_base_url", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(pool, "users", "ai_model", "TEXT NOT NULL DEFAULT ''")
            .await;
        // Billing plan and ad-unlocked app slots (free tier quotas).
        self.ensure_column(pool, "users", "plan", "TEXT NOT NULL DEFAULT 'free'")
            .await;
        self.ensure_column(pool, "users", "ad_bonus", "BIGINT NOT NULL DEFAULT 0")
            .await;

        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS prompts (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )"#,
        ))
        .execute(pool)
        .await?;

        // Per-user, per-app data (cloud storage for app state, injected by the host runtime).
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS app_data (
                user_id    TEXT NOT NULL,
                app_id     TEXT NOT NULL,
                data       TEXT NOT NULL DEFAULT '{}',
                updated_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (user_id, app_id)
            )"#,
        ))
        .execute(pool)
        .await?;

        // User favorites ("collected" apps). Replaces the old implicit "installed" launch list.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS favorites (
                user_id    TEXT NOT NULL,
                app_id     TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (user_id, app_id)
            )"#,
        ))
        .execute(pool)
        .await?;

        // Context-scoped favorites: personal space ("") and each organization are separate.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS favorites_ctx (
                user_id    TEXT NOT NULL,
                app_id     TEXT NOT NULL,
                ctx        TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (user_id, app_id, ctx)
            )"#,
        ))
        .execute(pool)
        .await?;
        let _ = sqlx::query(self.sql(
            "INSERT INTO favorites_ctx (user_id, app_id, ctx, created_at) \
             SELECT user_id, app_id, '', created_at FROM favorites ON CONFLICT DO NOTHING",
        ))
        .execute(pool)
        .await;
        // Legacy rows are migrated; clear them so a re-run cannot resurrect unfavorited apps.
        let _ = sqlx::query(self.sql("DELETE FROM favorites")).execute(pool).await;

        // Context-scoped per-user/per-app data: switching workspace switches the data set.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS app_data_ctx (
                user_id    TEXT NOT NULL,
                app_id     TEXT NOT NULL,
                ctx        TEXT NOT NULL DEFAULT '',
                data       TEXT NOT NULL DEFAULT '{}',
                updated_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (user_id, app_id, ctx)
            )"#,
        ))
        .execute(pool)
        .await?;
        let _ = sqlx::query(self.sql(
            "INSERT INTO app_data_ctx (user_id, app_id, ctx, data, updated_at) \
             SELECT user_id, app_id, '', data, updated_at FROM app_data ON CONFLICT DO NOTHING",
        ))
        .execute(pool)
        .await;
        let _ = sqlx::query(self.sql("DELETE FROM app_data")).execute(pool).await;

        // Generation jobs: one row per generation request so progress survives reloads/restarts.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS gen_jobs (
                id          TEXT PRIMARY KEY,
                user_id     TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status      TEXT NOT NULL DEFAULT 'pending',
                message     TEXT NOT NULL DEFAULT '',
                category    TEXT NOT NULL DEFAULT '',
                app_id      TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT '',
                updated_at  TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;
        // Backfill: live progress (stage / percent / ETA) for the generation cards.
        self.ensure_column(pool, "gen_jobs", "stage", "TEXT NOT NULL DEFAULT ''")
            .await;
        self.ensure_column(pool, "gen_jobs", "percent", "INTEGER NOT NULL DEFAULT 0")
            .await;
        self.ensure_column(
            pool,
            "gen_jobs",
            "eta_seconds",
            "INTEGER NOT NULL DEFAULT 0",
        )
        .await;

        // Immutable version snapshots: every publish/update/rollback appends one row.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS app_versions (
                app_id     TEXT NOT NULL,
                version    TEXT NOT NULL,
                html       TEXT,
                source     TEXT NOT NULL DEFAULT '',
                changelog  TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (app_id, version)
            )"#,
        ))
        .execute(pool)
        .await?;
        // Version records keep the user message that produced them (conversation context).
        self.ensure_column(pool, "app_versions", "prompt", "TEXT NOT NULL DEFAULT ''")
            .await;
        // Full snapshots: keep the compiled artifact and manifest with every version.
        self.ensure_column(pool, "app_versions", "wasm", "TEXT").await;
        self.ensure_column(pool, "app_versions", "manifest", "TEXT NOT NULL DEFAULT ''")
            .await;

        // License lifecycle notifications (deduplicated by license + event).
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS license_notifications (
                id      TEXT PRIMARY KEY,
                sent_at TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;

        // Admin-managed settings (enterprise SSO config, future storage keys, ...).
        // Secrets are encrypted before they reach this table.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )"#,
        ))
        .execute(pool)
        .await?;

        // Enterprise SSO identity binding: one IdP subject → one platform user.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS sso_identities (
                provider   TEXT NOT NULL,
                subject    TEXT NOT NULL,
                user_id    TEXT NOT NULL,
                email      TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (provider, subject)
            )"#,
        ))
        .execute(pool)
        .await?;

        // Organizations: one account can belong to many, and switches context (personal ⇄ org).
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS orgs (
                id         TEXT PRIMARY KEY,
                name       TEXT NOT NULL,
                join_code  TEXT NOT NULL DEFAULT '',
                owner_id   TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS org_members (
                org_id     TEXT NOT NULL,
                user_id    TEXT NOT NULL,
                role       TEXT NOT NULL DEFAULT 'member',
                created_at TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (org_id, user_id)
            )"#,
        ))
        .execute(pool)
        .await?;
        // Verified emails (from the IdP) let one person keep ONE account across password + SSO.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS user_emails (
                email   TEXT PRIMARY KEY,
                user_id TEXT NOT NULL
            )"#,
        ))
        .execute(pool)
        .await?;

        // Which organization an app is shared with ('' = personal). Backfilled once for legacy rows.
        self.ensure_column(pool, "apps", "org", "TEXT NOT NULL DEFAULT ''")
            .await;
        let _ = sqlx::query(self.sql(
            "UPDATE apps SET org = COALESCE((SELECT org FROM users WHERE users.id = apps.owner), '') \
             WHERE share = 'org' AND org = ''",
        ))
        .execute(pool)
        .await;

        // Content alerts: text that tripped the policy word list (user messages / app copy),
        // surfaced to admins as an early warning even when generation itself is allowed.
        sqlx::query(self.sql(
            r#"CREATE TABLE IF NOT EXISTS content_alerts (
                id         TEXT PRIMARY KEY,
                source     TEXT NOT NULL DEFAULT '',
                ref_id     TEXT NOT NULL DEFAULT '',
                user_id    TEXT NOT NULL DEFAULT '',
                text       TEXT NOT NULL DEFAULT '',
                terms      TEXT NOT NULL DEFAULT '',
                status     TEXT NOT NULL DEFAULT 'open',
                created_at TEXT NOT NULL DEFAULT ''
            )"#,
        ))
        .execute(pool)
        .await?;

        Ok(())
    }

    /// Append (or replace) one version snapshot.
    pub async fn save_version(&self, v: &AppVersion) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO app_versions (app_id, version, html, source, wasm, manifest, changelog, created_at, prompt)
               VALUES (?,?,?,?,?,?,?,?,?)
               ON CONFLICT (app_id, version) DO UPDATE SET
                 html=excluded.html, source=excluded.source, wasm=excluded.wasm,
                 manifest=excluded.manifest, changelog=excluded.changelog,
                 created_at=excluded.created_at, prompt=excluded.prompt"#,
        ))
        .bind(&v.app_id)
        .bind(&v.version)
        .bind(&v.html)
        .bind(&v.source)
        .bind(&v.wasm)
        .bind(&v.manifest)
        .bind(&v.changelog)
        .bind(&v.created_at)
        .bind(&v.prompt)
        .execute(pool)
        .await;
    }

    /// Version history of one app, newest first.
    pub async fn load_versions(&self, app_id: &str) -> Vec<AppVersion> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        let rows = sqlx::query(self.sql(
            "SELECT app_id, version, html, source, wasm, manifest, changelog, created_at, prompt \
             FROM app_versions WHERE app_id = ? ORDER BY created_at DESC, version DESC",
        ))
        .bind(app_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        rows.iter()
            .map(|r| AppVersion {
                app_id: r.try_get("app_id").unwrap_or_default(),
                version: r.try_get("version").unwrap_or_default(),
                html: r.try_get("html").ok().flatten(),
                source: r.try_get("source").unwrap_or_default(),
                wasm: r.try_get("wasm").ok().flatten(),
                manifest: r.try_get("manifest").unwrap_or_default(),
                changelog: r.try_get("changelog").unwrap_or_default(),
                created_at: r.try_get("created_at").unwrap_or_default(),
                prompt: r.try_get("prompt").unwrap_or_default(),
            })
            .collect()
    }

    /// One version snapshot.
    pub async fn get_version(&self, app_id: &str, version: &str) -> Option<AppVersion> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql(
            "SELECT app_id, version, html, source, wasm, manifest, changelog, created_at, prompt \
             FROM app_versions WHERE app_id = ? AND version = ?",
        ))
        .bind(app_id)
        .bind(version)
        .fetch_optional(pool)
        .await
        .ok()??;
        Some(AppVersion {
            app_id: row.try_get("app_id").unwrap_or_default(),
            version: row.try_get("version").unwrap_or_default(),
            html: row.try_get("html").ok().flatten(),
            source: row.try_get("source").unwrap_or_default(),
            wasm: row.try_get("wasm").ok().flatten(),
            manifest: row.try_get("manifest").unwrap_or_default(),
            changelog: row.try_get("changelog").unwrap_or_default(),
            created_at: row.try_get("created_at").unwrap_or_default(),
            prompt: row.try_get("prompt").unwrap_or_default(),
        })
    }

    /// Insert or update one order (all mutable fields).
    /// All generation jobs, oldest first (bounded by the caller).
    pub async fn load_jobs(&self) -> Vec<GenJob> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        let rows = sqlx::query(self.sql("SELECT * FROM gen_jobs ORDER BY created_at"))
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        rows.iter()
            .map(|r| GenJob {
                id: r.try_get("id").unwrap_or_default(),
                user_id: r.try_get("user_id").unwrap_or_default(),
                description: r.try_get("description").unwrap_or_default(),
                status: r.try_get("status").unwrap_or_else(|_| "pending".into()),
                message: r.try_get("message").unwrap_or_default(),
                category: r.try_get("category").unwrap_or_default(),
                app_id: r.try_get("app_id").unwrap_or_default(),
                created_at: r.try_get("created_at").unwrap_or_default(),
                updated_at: r.try_get("updated_at").unwrap_or_default(),
                stage: r.try_get("stage").unwrap_or_default(),
                percent: r.try_get::<i64, _>("percent").unwrap_or(0).clamp(0, 100) as u8,
                eta_seconds: r.try_get::<i64, _>("eta_seconds").unwrap_or(0).max(0) as u32,
            })
            .collect()
    }

    /// Insert or update one generation job.
    pub async fn save_job(&self, job: &GenJob) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO gen_jobs
               (id,user_id,description,status,message,category,app_id,created_at,updated_at,stage,percent,eta_seconds)
               VALUES (?,?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (id) DO UPDATE SET
                 description=excluded.description, status=excluded.status,
                 message=excluded.message, category=excluded.category,
                 app_id=excluded.app_id, updated_at=excluded.updated_at,
                 stage=excluded.stage, percent=excluded.percent, eta_seconds=excluded.eta_seconds"#,
        ))
        .bind(&job.id)
        .bind(&job.user_id)
        .bind(&job.description)
        .bind(&job.status)
        .bind(&job.message)
        .bind(&job.category)
        .bind(&job.app_id)
        .bind(&job.created_at)
        .bind(&job.updated_at)
        .bind(&job.stage)
        .bind(job.percent as i64)
        .bind(job.eta_seconds as i64)
        .execute(pool)
        .await;
    }

    /// App ids favorited by one user in one context, oldest first.
    pub async fn load_favorites(&self, user_id: &str, ctx: &str) -> Vec<String> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        let rows = sqlx::query_as::<_, (String,)>(self.sql(
            "SELECT app_id FROM favorites_ctx WHERE user_id = ? AND ctx = ? ORDER BY created_at",
        ))
        .bind(user_id)
        .bind(ctx)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        rows.into_iter().map(|r| r.0).collect()
    }

    /// Add or remove one favorite in one context (idempotent). Returns the resulting state.
    pub async fn set_favorite(
        &self,
        user_id: &str,
        app_id: &str,
        ctx: &str,
        favorited: bool,
    ) -> bool {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return favorited,
        };
        if favorited {
            let _ = sqlx::query(self.sql(
                r#"INSERT INTO favorites_ctx (user_id, app_id, ctx, created_at)
                   VALUES (?, ?, ?, ?)
                   ON CONFLICT (user_id, app_id, ctx) DO NOTHING"#,
            ))
            .bind(user_id)
            .bind(app_id)
            .bind(ctx)
            .bind(crate::chrono_now())
            .execute(pool)
            .await;
        } else {
            let _ = sqlx::query(self.sql(
                "DELETE FROM favorites_ctx WHERE user_id = ? AND app_id = ? AND ctx = ?",
            ))
            .bind(user_id)
            .bind(app_id)
            .bind(ctx)
            .execute(pool)
            .await;
        }
        favorited
    }

    /// Load the cloud data blob of one app for one user in one context.
    pub async fn load_app_data(&self, user_id: &str, app_id: &str, ctx: &str) -> Option<String> {
        let pool = self.pool.as_ref()?;
        let row: Option<(String,)> = sqlx::query_as(self.sql(
            "SELECT data FROM app_data_ctx WHERE user_id = ? AND app_id = ? AND ctx = ?",
        ))
        .bind(user_id)
        .bind(app_id)
        .bind(ctx)
        .fetch_optional(pool)
        .await
        .ok()?;
        row.map(|r| r.0)
    }

    /// Every app-data row, used by the migration exporter.
    pub async fn load_all_app_data(&self) -> Vec<(String, String, String, String)> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        sqlx::query_as(self.sql("SELECT user_id, app_id, ctx, data FROM app_data_ctx"))
            .fetch_all(pool)
            .await
            .unwrap_or_default()
    }

    /// Upsert the cloud data blob of one app for one user in one context.
    pub async fn save_app_data(&self, user_id: &str, app_id: &str, ctx: &str, data: &str) {
        let pool = match &self.pool {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO app_data_ctx (user_id, app_id, ctx, data, updated_at)
               VALUES (?, ?, ?, ?, ?)
               ON CONFLICT (user_id, app_id, ctx) DO UPDATE SET
                 data = excluded.data,
                 updated_at = excluded.updated_at"#,
        ))
        .bind(user_id)
        .bind(app_id)
        .bind(ctx)
        .bind(data)
        .bind(crate::chrono_now())
        .execute(pool)
        .await;
    }

    /// Total bytes of the user's cloud app data (database quota accounting).
    pub async fn app_data_bytes(&self, user_id: &str) -> u64 {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return 0,
        };
        let row: Option<(i64,)> =
            sqlx::query_as(self.sql("SELECT COALESCE(SUM(LENGTH(data)), 0) FROM app_data WHERE user_id = ?"))
                .bind(user_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
        row.map(|r| r.0.max(0) as u64).unwrap_or(0)
    }

    /// Idempotently add a column to a table: SQLite's `ALTER TABLE ADD COLUMN` does not support
    /// `IF NOT EXISTS`, so this probes via `PRAGMA table_info` and only ALTERs when the column is missing.
    async fn ensure_column(&self, pool: &AnyPool, table: &str, column: &str, ddl: &str) {
        let exists = if self.is_pg {
            match sqlx::query(self.sql(
                "SELECT column_name FROM information_schema.columns \
                 WHERE table_name = ? AND column_name = ?",
            ))
            .bind(table)
            .bind(column)
            .fetch_optional(pool)
            .await
            {
                Ok(row) => row.is_some(),
                Err(_) => false,
            }
        } else {
            match sqlx::query(self.sql(&format!("PRAGMA table_info({table})")))
                .fetch_all(pool)
                .await
            {
                Ok(rows) => rows.iter().any(|r| {
                    r.try_get::<String, _>("name")
                        .map(|n| n == column)
                        .unwrap_or(false)
                }),
                Err(_) => false,
            }
        };
        if exists {
            return;
        }
        let _ = sqlx::query(self.sql(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl}")))
            .execute(pool)
            .await;
    }

    /// Insert or update an app record.
    pub async fn save_app(&self, app: &MarketApp) {
        let pool = match &self.pool {
            Some(p) => p,
            None => return,
        };
        let tags = serde_json::to_string(&app.tags).unwrap_or_else(|_| "[]".into());
        let platforms = serde_json::to_string(&app.platforms).unwrap_or_else(|_| "[]".into());
        let capabilities = serde_json::to_string(&app.capabilities).unwrap_or_else(|_| "[]".into());
        let cloud_keys = serde_json::to_string(&app.cloud_keys).unwrap_or_else(|_| "[]".into());
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO apps
               (id,name,description,tags,platforms,capabilities,cloud_keys,template,source,created_at,version,
                owner,visibility,status,launches,report,review_note,tier,category,share,wasm,html,net,kind,hide_branding,
                deployment,external_url,org,
                pending_version,pending_source,pending_description,pending_template,pending_created_at,
                pending_html,pending_wasm,pending_prompt)
               VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (id) DO UPDATE SET
                 name=excluded.name, description=excluded.description, tags=excluded.tags,
                 platforms=excluded.platforms, capabilities=excluded.capabilities,
                 cloud_keys=excluded.cloud_keys,
                 template=excluded.template, source=excluded.source,
                 created_at=excluded.created_at, version=excluded.version, owner=excluded.owner,
                 visibility=excluded.visibility, status=excluded.status, launches=excluded.launches,
                 report=excluded.report, review_note=excluded.review_note, tier=excluded.tier,
                 category=excluded.category, share=excluded.share, wasm=excluded.wasm,
                 html=excluded.html,
                 net=excluded.net, kind=excluded.kind, hide_branding=excluded.hide_branding,
                 deployment=excluded.deployment, external_url=excluded.external_url, org=excluded.org,
                 pending_version=excluded.pending_version, pending_source=excluded.pending_source,
                 pending_description=excluded.pending_description, pending_template=excluded.pending_template,
                 pending_created_at=excluded.pending_created_at, pending_html=excluded.pending_html,
                 pending_wasm=excluded.pending_wasm, pending_prompt=excluded.pending_prompt"#,
        ))
        .bind(&app.id)
        .bind(&app.name)
        .bind(&app.description)
        .bind(&tags)
        .bind(&platforms)
        .bind(&capabilities)
        .bind(&cloud_keys)
        .bind(&app.template)
        .bind(&app.source)
        .bind(&app.created_at)
        .bind(&app.version)
        .bind(&app.owner)
        .bind(&app.visibility)
        .bind(&app.status)
        .bind(app.launches as i64)
        .bind(&app.report)
        .bind(&app.review_note)
        .bind(&app.tier)
        .bind(&app.category)
        .bind(&app.share)
        .bind(&app.wasm)
        .bind(&app.html)
        .bind(&app.net)
        .bind(&app.kind)
        .bind(app.hide_branding as i32)
        .bind(&app.deployment)
        .bind(&app.external_url)
        .bind(&app.org)
        .bind(&app.pending_version)
        .bind(&app.pending_source)
        .bind(&app.pending_description)
        .bind(&app.pending_template)
        .bind(&app.pending_created_at)
        .bind(&app.pending_html)
        .bind(&app.pending_wasm)
        .bind(&app.pending_prompt)
        .execute(pool)
        .await;
    }

    /// Delete an app record.
    pub async fn delete_app(&self, id: &str) {
        let pool = match &self.pool {
            Some(p) => p,
            None => return,
        };
        // Irreversible delete: the app row, every version snapshot, favorites, and the app
        // reference on generation jobs. Content alerts stay as an audit trail.
        let _ = sqlx::query(self.sql("DELETE FROM apps WHERE id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("DELETE FROM app_versions WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("DELETE FROM favorites WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("DELETE FROM favorites_ctx WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("DELETE FROM app_data WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("DELETE FROM app_data_ctx WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
        let _ = sqlx::query(self.sql("UPDATE gen_jobs SET app_id = '' WHERE app_id = ?"))
            .bind(id)
            .execute(pool)
            .await;
    }

    /// Load all apps. Returns None when the database is empty or on error.
    pub async fn load_apps(&self) -> Option<Vec<MarketApp>> {
        let pool = self.pool.as_ref()?;
        let rows = sqlx::query(self.sql("SELECT * FROM apps"))
            .fetch_all(pool)
            .await
            .ok()?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(row_to_app(&r));
        }
        Some(out)
    }

    /// Insert or update a user (including the password hash).
    pub async fn save_user(&self, u: &AppUser) {
        let pool = match &self.pool {
            Some(p) => p,
            None => return,
        };
        let installed = serde_json::to_string(&u.installed).unwrap_or_else(|_| "[]".into());
        match sqlx::query(self.sql(
            r#"INSERT INTO users
               (id,name,role,status,apps_generated,launches,incentive,org,created_at,password_hash,installed,ai_api_key,ai_base_url,ai_model,plan,ad_bonus)
               VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (id) DO UPDATE SET
                 name=excluded.name, role=excluded.role, status=excluded.status,
                 apps_generated=excluded.apps_generated, launches=excluded.launches,
                 incentive=excluded.incentive, org=excluded.org, created_at=excluded.created_at,
                 password_hash=excluded.password_hash, installed=excluded.installed,
                 ai_api_key=excluded.ai_api_key, ai_base_url=excluded.ai_base_url, ai_model=excluded.ai_model,
                 plan=excluded.plan, ad_bonus=excluded.ad_bonus"#,
        ))
        .bind(&u.id)
        .bind(&u.name)
        .bind(&u.role)
        .bind(&u.status)
        .bind(u.apps_generated as i64)
        .bind(u.launches as i64)
        .bind(u.incentive as i64)
        .bind(&u.org)
        .bind(&u.created_at)
        .bind(&u.password_hash)
        .bind(&installed)
        .bind(&u.ai_api_key)
        .bind(&u.ai_base_url)
        .bind(&u.ai_model)
        .bind(&u.plan)
        .bind(u.ad_bonus as i64)
        .execute(pool)
        .await
        {
            Ok(_) => {}
            Err(e) => eprintln!("[db] save_user failed: {e}"),
        };
    }

    /// Find a user by username (including password hash), used for login verification.
    pub async fn find_user_by_name(&self, name: &str) -> Option<AppUser> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT * FROM users WHERE name = ?"))
            .bind(name)
            .fetch_optional(pool)
            .await
            .ok()??;
        Some(row_to_user(&row))
    }

    /// Find a user by id (including password hash).
    pub async fn get_user(&self, id: &str) -> Option<AppUser> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT * FROM users WHERE id = ?"))
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()??;
        Some(row_to_user(&row))
    }

    /// Load all users.
    pub async fn load_users(&self) -> Option<Vec<AppUser>> {
        let pool = self.pool.as_ref()?;
        let rows = sqlx::query(self.sql("SELECT * FROM users"))
            .fetch_all(pool)
            .await
            .ok()?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(row_to_user(&r));
        }
        Some(out)
    }

    /// Save the admin prompt.
    pub async fn save_prompt(&self, prompt: &str) {
        let pool = match &self.pool {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO prompts (key, value) VALUES ('gen_prompt', ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        ))
        .bind(prompt)
        .execute(pool)
        .await;
    }

    /// Load the admin prompt.
    pub async fn load_prompt(&self) -> Option<String> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT value FROM prompts WHERE key = 'gen_prompt'"))
            .fetch_optional(pool)
            .await
            .ok()??;
        row.try_get("value").ok()
    }

    /// Whether a license notification was already sent.
    pub async fn has_notification(&self, id: &str) -> bool {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return false,
        };
        sqlx::query(self.sql("SELECT 1 FROM license_notifications WHERE id = ?"))
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// Mark a license notification as sent.
    pub async fn mark_notification(&self, id: &str) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO license_notifications (id, sent_at) VALUES (?, ?) ON CONFLICT (id) DO NOTHING",
        ))
        .bind(id)
        .bind(crate::chrono_now())
        .execute(pool)
        .await;
    }

    /// Read one admin setting (stored as-is; secrets are already encrypted by the caller).
    pub async fn get_setting(&self, key: &str) -> Option<String> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT value FROM settings WHERE key = ?"))
            .bind(key)
            .fetch_optional(pool)
            .await
            .ok()??;
        row.try_get("value").ok()
    }

    /// Upsert one admin setting.
    pub async fn set_setting(&self, key: &str, value: &str) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO settings (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        ))
        .bind(key)
        .bind(value)
        .execute(pool)
        .await;
    }

    /// Platform user bound to one IdP subject (`provider` = issuer host or a short name).
    pub async fn find_sso_user(&self, provider: &str, subject: &str) -> Option<String> {
        let pool = self.pool.as_ref()?;
        let row =
            sqlx::query(self.sql("SELECT user_id FROM sso_identities WHERE provider = ? AND subject = ?"))
                .bind(provider)
                .bind(subject)
                .fetch_optional(pool)
                .await
                .ok()??;
        row.try_get("user_id").ok()
    }

    /// Bind an IdP subject to a platform user (idempotent).
    pub async fn save_sso_identity(
        &self,
        provider: &str,
        subject: &str,
        user_id: &str,
        email: &str,
    ) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO sso_identities (provider, subject, user_id, email, created_at) \
             VALUES (?,?,?,?,?) \
             ON CONFLICT (provider, subject) DO UPDATE SET user_id = excluded.user_id, email = excluded.email",
        ))
        .bind(provider)
        .bind(subject)
        .bind(user_id)
        .bind(email)
        .bind(crate::chrono_now())
        .execute(pool)
        .await;
    }

    // ---- organizations ----

    /// Platform user that already owns this verified email (SSO → existing account binding).
    pub async fn find_user_by_email(&self, email: &str) -> Option<String> {
        let email = email.trim().to_ascii_lowercase();
        if email.is_empty() {
            return None;
        }
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT user_id FROM user_emails WHERE email = ?"))
            .bind(&email)
            .fetch_optional(pool)
            .await
            .ok()??;
        row.try_get("user_id").ok()
    }

    /// Remember a verified email for one account (idempotent, only the first writer wins).
    pub async fn save_user_email(&self, user_id: &str, email: &str) {
        let email = email.trim().to_ascii_lowercase();
        if email.is_empty() {
            return;
        }
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO user_emails (email, user_id) VALUES (?, ?) \
             ON CONFLICT (email) DO NOTHING",
        ))
        .bind(&email)
        .bind(user_id)
        .execute(pool)
        .await;
    }

    pub async fn save_org(&self, org: &Org) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO orgs (id,name,join_code,owner_id,created_at) VALUES (?,?,?,?,?)
               ON CONFLICT (id) DO UPDATE SET name=excluded.name, join_code=excluded.join_code"#,
        ))
        .bind(&org.id)
        .bind(&org.name)
        .bind(&org.join_code)
        .bind(&org.owner_id)
        .bind(&org.created_at)
        .execute(pool)
        .await;
    }

    pub async fn get_org(&self, id: &str) -> Option<Org> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT * FROM orgs WHERE id = ?"))
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()??;
        Some(row_to_org(&row))
    }

    pub async fn find_org_by_code(&self, code: &str) -> Option<Org> {
        let code = code.trim();
        if code.is_empty() {
            return None;
        }
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT * FROM orgs WHERE join_code = ?"))
            .bind(code)
            .fetch_optional(pool)
            .await
            .ok()??;
        Some(row_to_org(&row))
    }

    /// Add (or update the role of) one member.
    pub async fn save_org_member(&self, org_id: &str, user_id: &str, role: &str) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            "INSERT INTO org_members (org_id,user_id,role,created_at) VALUES (?,?,?,?) \
             ON CONFLICT (org_id, user_id) DO UPDATE SET role = excluded.role",
        ))
        .bind(org_id)
        .bind(user_id)
        .bind(role)
        .bind(crate::chrono_now())
        .execute(pool)
        .await;
    }

    /// Role of one user inside one org (`None` = not a member).
    pub async fn org_role(&self, org_id: &str, user_id: &str) -> Option<String> {
        let pool = self.pool.as_ref()?;
        let row = sqlx::query(self.sql("SELECT role FROM org_members WHERE org_id = ? AND user_id = ?"))
            .bind(org_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await
            .ok()??;
        row.try_get("role").ok()
    }

    /// Organizations one user belongs to (with their per-org role).
    pub async fn user_orgs(&self, user_id: &str) -> Vec<Org> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        let rows = sqlx::query(self.sql(
            "SELECT o.*, m.role AS member_role FROM orgs o \
             JOIN org_members m ON m.org_id = o.id WHERE m.user_id = ? ORDER BY o.created_at",
        ))
        .bind(user_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        rows.iter()
            .map(|r| {
                let mut org = row_to_org(r);
                org.role = r.try_get("member_role").unwrap_or_else(|_| "member".into());
                org
            })
            .collect()
    }

    // ---- content alerts (policy word list hits) ----

    pub async fn save_content_alert(&self, alert: &ContentAlert) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql(
            r#"INSERT INTO content_alerts (id,source,ref_id,user_id,text,terms,status,created_at)
               VALUES (?,?,?,?,?,?,?,?)
               ON CONFLICT (id) DO NOTHING"#,
        ))
        .bind(&alert.id)
        .bind(&alert.source)
        .bind(&alert.ref_id)
        .bind(&alert.user_id)
        .bind(&alert.text)
        .bind(&alert.terms)
        .bind(&alert.status)
        .bind(&alert.created_at)
        .execute(pool)
        .await;
    }

    /// Newest alerts first.
    pub async fn load_content_alerts(&self, limit: i64) -> Vec<ContentAlert> {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return Vec::new(),
        };
        let rows = sqlx::query(self.sql("SELECT * FROM content_alerts ORDER BY created_at DESC LIMIT ?"))
            .bind(limit)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        rows.iter()
            .map(|r| ContentAlert {
                id: r.try_get("id").unwrap_or_default(),
                source: r.try_get("source").unwrap_or_default(),
                ref_id: r.try_get("ref_id").unwrap_or_default(),
                user_id: r.try_get("user_id").unwrap_or_default(),
                text: r.try_get("text").unwrap_or_default(),
                terms: r.try_get("terms").unwrap_or_default(),
                status: r.try_get("status").unwrap_or_else(|_| "open".into()),
                created_at: r.try_get("created_at").unwrap_or_default(),
            })
            .collect()
    }

    pub async fn resolve_content_alert(&self, id: &str) {
        let pool = match self.pool.as_ref() {
            Some(p) => p,
            None => return,
        };
        let _ = sqlx::query(self.sql("UPDATE content_alerts SET status = 'resolved' WHERE id = ?"))
            .bind(id)
            .execute(pool)
            .await;
    }
}

/// Construct an organization from a database row.
fn row_to_org(r: &AnyRow) -> Org {
    Org {
        id: r.try_get("id").unwrap_or_default(),
        name: r.try_get("name").unwrap_or_default(),
        join_code: r.try_get("join_code").unwrap_or_default(),
        owner_id: r.try_get("owner_id").unwrap_or_default(),
        created_at: r.try_get("created_at").unwrap_or_default(),
        role: "member".into(),
    }
}

/// Resolve the local file path from a `sqlite://` / `sqlite:` connection string (to pre-create the parent directory).
fn sqlite_db_path(url: &str) -> Option<PathBuf> {
    // Note that `sqlite:///abs` is really `sqlite://` + absolute path `/abs`; after stripping, the leading
    // `/` must be restored, consistent with normalize_sqlite_url, otherwise an absolute path would be
    // mistaken for a relative one.
    if let Some(p) = url.strip_prefix("sqlite:///") {
        Some(PathBuf::from(format!("/{p}")))
    } else if let Some(p) = url.strip_prefix("sqlite://") {
        Some(PathBuf::from(p))
    } else if let Some(p) = url.strip_prefix("sqlite:") {
        Some(PathBuf::from(p))
    } else {
        None
    }
}

/// Construct a `MarketApp` from a database row.
fn row_to_app(r: &AnyRow) -> MarketApp {
    let tags: String = r.try_get("tags").unwrap_or_else(|_| "[]".into());
    let platforms: String = r.try_get("platforms").unwrap_or_else(|_| "[]".into());
    let capabilities: String = r.try_get("capabilities").unwrap_or_else(|_| "[]".into());
    let cloud_keys: String = r.try_get("cloud_keys").unwrap_or_else(|_| "[]".into());
    MarketApp {
        id: r.try_get("id").unwrap_or_default(),
        name: r.try_get("name").unwrap_or_default(),
        description: r.try_get("description").unwrap_or_default(),
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        platforms: crate::normalize_platforms(
            &serde_json::from_str::<Vec<String>>(&platforms).unwrap_or_default(),
        ),
        capabilities: serde_json::from_str(&capabilities).unwrap_or_default(),
        cloud_keys: serde_json::from_str(&cloud_keys).unwrap_or_default(),
        template: r.try_get("template").unwrap_or_else(|_| "minimal".into()),
        source: r.try_get("source").unwrap_or_default(),
        created_at: r.try_get("created_at").unwrap_or_default(),
        version: r.try_get("version").unwrap_or_else(|_| "1.0.0".into()),
        owner: r.try_get("owner").unwrap_or_else(|_| "me".into()),
        visibility: r.try_get("visibility").unwrap_or_else(|_| "private".into()),
        status: r.try_get("status").unwrap_or_else(|_| "draft".into()),
        launches: r.try_get::<i64, _>("launches").unwrap_or(0) as u64,
        report: r.try_get("report").unwrap_or_default(),
        review_note: r.try_get("review_note").unwrap_or_default(),
        tier: r.try_get("tier").unwrap_or_else(|_| "open".into()),
        category: r.try_get("category").unwrap_or_else(|_| "tool".into()),
        share: r.try_get("share").unwrap_or_else(|_| "private".into()),
        wasm: r.try_get("wasm").unwrap_or(None),
        html: r.try_get("html").unwrap_or(None),
        net: r.try_get("net").unwrap_or_else(|_| "local".into()),
        kind: r.try_get("kind").unwrap_or_else(|_| "app".into()),
        hide_branding: r.try_get::<i32, _>("hide_branding").unwrap_or(0) != 0,
        deployment: r.try_get("deployment").unwrap_or_else(|_| "hosted".into()),
        external_url: r.try_get("external_url").unwrap_or_default(),
        org: r.try_get("org").unwrap_or_default(),
        pending_version: r.try_get("pending_version").unwrap_or_default(),
        pending_source: r.try_get("pending_source").unwrap_or_default(),
        pending_description: r.try_get("pending_description").unwrap_or_default(),
        pending_template: r.try_get("pending_template").unwrap_or_default(),
        pending_created_at: r.try_get("pending_created_at").unwrap_or_default(),
        pending_html: r.try_get("pending_html").ok().flatten(),
        pending_wasm: r.try_get("pending_wasm").ok().flatten(),
        pending_prompt: r.try_get("pending_prompt").unwrap_or_default(),
    }
}

/// Construct an `AppUser` from a database row.
fn row_to_user(r: &AnyRow) -> AppUser {
    AppUser {
        id: r.try_get("id").unwrap_or_default(),
        name: r.try_get("name").unwrap_or_default(),
        role: r.try_get("role").unwrap_or_else(|_| "user".into()),
        status: r.try_get("status").unwrap_or_else(|_| "active".into()),
        apps_generated: r.try_get::<i64, _>("apps_generated").unwrap_or(0) as u64,
        launches: r.try_get::<i64, _>("launches").unwrap_or(0) as u64,
        incentive: r.try_get::<i64, _>("incentive").unwrap_or(0) as u64,
        org: r.try_get("org").unwrap_or_else(|_| "main".into()),
        created_at: r.try_get("created_at").unwrap_or_default(),
        installed: r
            .try_get::<String, _>("installed")
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        password_hash: r.try_get("password_hash").unwrap_or_default(),
        ai_api_key: r.try_get("ai_api_key").unwrap_or_default(),
        ai_base_url: r.try_get("ai_base_url").unwrap_or_default(),
        ai_model: r.try_get("ai_model").unwrap_or_default(),
        plan: r.try_get("plan").unwrap_or_else(|_| "free".into()),
        ad_bonus: r.try_get::<i64, _>("ad_bonus").unwrap_or(0) as u64,
    }
}

/// Rewrite `?` placeholders to `$1...$n`, skipping quoted literals.
fn rewrite_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 16);
    let mut n = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    for c in sql.chars() {
        if c == '\'' && !in_double {
            in_single = !in_single;
            out.push(c);
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            out.push(c);
            continue;
        }
        if c == '?' && !in_single && !in_double {
            n += 1;
            out.push_str(&format!("${n}"));
        } else {
            out.push(c);
        }
    }
    out
}
