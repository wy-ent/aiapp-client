//! Employee self-service Web prototype backend (deployable as a multi-user backend service).
//!
//! Capabilities: input a natural-language description + choose a template → reuse the aiapp-gen /
//! aiapp-build pipeline to generate a MoonBit app project, returning source code and manifest;
//! optionally invoke `moon` to compile it into a `.aiapp` package.
//!
//! Auth: multi-user register / login (bcrypt password hash + JWT); write operations such as
//! generate / my apps / publish / admin require login; admin operations require the admin role.
//! Local SQLite persistence is enabled by default to support multi-user mode; only when the database
//! connection/migration fails does it degrade to single-admin mode (registration unavailable).
//!
//! Persistence: metadata (apps/users/prompts) is stored by default in a local SQLite file
//! (`sqlite://<DATA_DIR>/aiapp.db`, switchable to PostgreSQL via `DATABASE_URL`; see `db.rs`);
//! artifacts (wasm, etc.) go through the unified storage abstraction (`storage.rs`,
//! switchable between local / COS / OSS). `DATA_DIR` (default `./data`) is the only runtime
//! directory and lives outside the source tree.

mod auth;
mod config;
mod cos;
mod db;
mod license;
mod license_online;
mod mail;
mod moon;
mod seed;
mod sso;
mod storage;
mod telemetry;

use axum::{
    extract::{FromRequestParts, Path, Query, Request, State},
    http::{header, request::Parts, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::ServeDir;

use aiapp_gen::{generate_source_with_prompt, write_project, GenConfig};


/// Start the service.
#[tokio::main]
async fn main() {
    let app = router().await;
    let cfg = config::AppConfig::from_env();
    let addr = SocketAddr::from((cfg.host, cfg.port));
    println!("aiapp-mb started: http://{}", addr);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind port; check the HOST/PORT config");
    axum::serve(listener, app)
        .await
        .expect("Service exited abnormally");
}

/// An app market entry.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct MarketApp {
    id: String,
    name: String,
    description: String,
    tags: Vec<String>,
    /// Target platforms, stable ids only (see [`normalize_platforms`]):
    /// `universal` (plain browser, no native capability) / `desktop` / `android` / `ios` /
    /// `car-denza` (BYD) / `car-xiaomi`.
    platforms: Vec<String>,
    /// Native capabilities the app depends on (camera / bluetooth / location / vehicle / ...).
    /// A non-empty list normally means the browser cannot run it and a native client must.
    #[serde(default)]
    capabilities: Vec<String>,
    /// Data keys that must be synced to the cloud. Empty = every key is synced (legacy default);
    /// keys not listed stay in the device-local cache only.
    #[serde(default)]
    cloud_keys: Vec<String>,
    template: String,
    source: String,
    created_at: String,
    /// Version number, e.g. "1.0.0".
    version: String,
    /// Owner identifier (user id); built-in sample apps are owned by "official".
    owner: String,
    /// Visibility: "public" published to the market; "private" visible/usable only by the owner.
    visibility: String,
    /// Lifecycle status: "draft" draft (owner only) / "reviewing" under review / "published" published / "disabled" disabled.
    status: String,
    /// Usage stats: launch (open) count.
    launches: u64,
    /// Most recent report reason.
    report: String,
    /// Review comment.
    review_note: String,
    /// Key of the compiled WASM artifact in the storage backend; None if not built.
    wasm: Option<String>,
    /// Self-contained single-file HTML produced by the web "experience" generator.
    /// When present, the runtime area renders it in a sandboxed iframe.
    #[serde(default)]
    html: Option<String>,
    /// Open/closed-source tier: `open` open source / `commercial` closed source.
    tier: String,
    /// App category (chosen at creation, used for category-based auto review).
    /// Values: tool / office / entertainment / game / family / life / industry / other.
    category: String,
    /// Share scope: "private" private (owner only) / "org" org-shared / "public" publicly shared.
    share: String,
    /// Run mode: "online" needs network to fetch data / "local" keeps data locally (local data is removed on uninstall).
    net: String,
    /// App type: "app" (regular app) / "web" (webpage-style app, shown standalone without the shell).
    kind: String,
    /// When true, the standalone page hides the platform branding bar (paid feature).
    hide_branding: bool,
    /// `hosted` (runs on the platform runtime) or `external` (own server + domain + database).
    #[serde(default = "default_hosted")]
    deployment: String,
    /// Entry URL of an `external` app; opened in an isolated iframe.
    #[serde(default)]
    external_url: String,
    /// Organization the app is shared with ("" = personal space).
    #[serde(default)]
    org: String,
    /// A newer version waiting for review. Non-empty means the live app still serves
    /// `version` and the app list only shows the new one after an admin approves it.
    #[serde(default)]
    pending_version: String,
    #[serde(default)]
    pending_source: String,
    #[serde(default)]
    pending_description: String,
    #[serde(default)]
    pending_template: String,
    #[serde(default)]
    pending_created_at: String,
    #[serde(default)]
    pending_html: Option<String>,
    #[serde(default)]
    pending_wasm: Option<String>,
    /// User message that produced the pending version (shown in version records).
    #[serde(default)]
    pending_prompt: String,
}

/// An organization (enterprise workspace). One account can join several and switch between them.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Org {
    id: String,
    name: String,
    /// Short code colleagues use to join.
    join_code: String,
    owner_id: String,
    created_at: String,
    /// Role of the current user inside this org (owner / admin / member).
    #[serde(default)]
    role: String,
}

fn default_hosted() -> String {
    "hosted".to_string()
}

/// One immutable version snapshot of an app (history / rollback).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct AppVersion {
    pub(crate) app_id: String,
    pub(crate) version: String,
    pub(crate) html: Option<String>,
    pub(crate) source: String,
    /// Compiled WASM artifact key (storage backend) captured with this version.
    #[serde(default)]
    pub(crate) wasm: Option<String>,
    /// `aiapp.json` snapshot captured with this version.
    #[serde(default)]
    pub(crate) manifest: String,
    pub(crate) changelog: String,
    pub(crate) created_at: String,
    /// User message to the AI that produced this version (conversation context).
    #[serde(default)]
    pub(crate) prompt: String,
}

/// Canonical platform ids shared by the market, every client and the generator.
///
/// - `universal` — runs in a plain browser, no native capability required
/// - `desktop`   — desktop client (macOS / Windows / Linux)
/// - `android` / `ios`
/// - `car-denza` — BYD / Denza vehicle HMI, `car-xiaomi` — Xiaomi vehicle HMI
///
/// Legacy ids (`Web` / `Mobile` / `Desktop` / `Car` / `HarmonyOS` …) are mapped here so old rows and
/// old generator output keep working. Unknown ids are kept lowercased so data is not silently dropped.
pub(crate) fn normalize_platforms(raw: &[String]) -> Vec<String> {
    fn push(out: &mut Vec<String>, value: &str) {
        if !out.iter().any(|v| v == value) {
            out.push(value.to_string());
        }
    }
    let mut out = Vec::new();
    for item in raw {
        match item.trim().to_ascii_lowercase().as_str() {
            "" => {}
            "web" | "universal" | "all" | "browser" => push(&mut out, "universal"),
            "desktop" | "pc" | "macos" | "windows" | "linux" => push(&mut out, "desktop"),
            "mobile" => {
                push(&mut out, "android");
                push(&mut out, "ios");
            }
            "android" => push(&mut out, "android"),
            "ios" | "iphone" | "ipad" => push(&mut out, "ios"),
            "car" | "car-denza" | "byd" | "denza" => push(&mut out, "car-denza"),
            "car-xiaomi" | "xiaomi" | "mi-car" => push(&mut out, "car-xiaomi"),
            // Targets without a dedicated runtime yet; kept so the value survives a round-trip.
            other => push(&mut out, other),
        }
    }
    out
}

/// Normalize a platform list, falling back to `universal` when nothing usable was provided.
pub(crate) fn platforms_or_universal(raw: &[String]) -> Vec<String> {
    let list = normalize_platforms(raw);
    if list.is_empty() {
        vec!["universal".to_string()]
    } else {
        list
    }
}

/// One generation request, exposed to the client as a progress card.
///
/// Status values: `pending` queued / `generating` running / `completed` finished /
/// `needs_detail` description too short / `rejected` blocked by the content policy /
/// `failed` generation error / `canceled` stopped by the user / `deleted` removed from the list.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct GenJob {
    id: String,
    user_id: String,
    description: String,
    status: String,
    /// Human readable reason (rejection / failure / what to add to the description).
    message: String,
    /// Category chosen for the generated app (empty until the job finishes).
    category: String,
    /// App id produced by this job.
    app_id: String,
    created_at: String,
    updated_at: String,
    /// Current pipeline stage: `queued` / `generating_code` / `validating` / `deploying`.
    #[serde(default)]
    stage: String,
    /// Rough completion percentage (0–100), monotonic while the job runs.
    #[serde(default)]
    percent: u8,
    /// Estimated seconds remaining (0 = unknown / finished).
    #[serde(default)]
    eta_seconds: u32,
}

/// Rolling estimate of how long one generation takes (seconds), used for the ETA.
static GEN_ESTIMATE_SECS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(45);

/// A policy word-list hit (user message / app copy), shown to admins as an early warning.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ContentAlert {
    pub(crate) id: String,
    /// generation / publish / chat / external
    pub(crate) source: String,
    /// Job id (generation), app id (publish/external) or user id (chat).
    pub(crate) ref_id: String,
    pub(crate) user_id: String,
    pub(crate) text: String,
    /// Comma separated matched terms.
    pub(crate) terms: String,
    /// open / resolved
    pub(crate) status: String,
    pub(crate) created_at: String,
}

/// A platform user.
#[derive(Clone, Serialize, Deserialize)]
struct AppUser {
    id: String,
    name: String,
    /// Role: "admin" administrator / "user" regular user.
    role: String,
    /// User status: "active" active / "disabled" disabled.
    status: String,
    /// Cumulative number of generated apps.
    apps_generated: u64,
    /// Cumulative app launch count.
    launches: u64,
    /// Cumulative incentives granted.
    incentive: u64,
    /// Owning organization (visibility boundary for org sharing; defaults to "main", the enterprise's primary org).
    org: String,
    created_at: String,
    /// IDs of apps launched (installed): launched apps appear in "My Apps".
    installed: Vec<String>,
    /// Password hash (bcrypt). Not serialized externally.
    #[serde(skip_serializing)]
    password_hash: String,
    /// Per-user AI API key (OpenAI-compatible). Empty = use server env config.
    #[serde(skip_serializing)]
    ai_api_key: String,
    /// Per-user AI API base URL (OpenAI-compatible). Empty = use server default.
    ai_base_url: String,
    /// Per-user AI model name. Empty = use server default.
    ai_model: String,
    /// Billing plan: `free` personal free tier / `pro` paid / `enterprise`.
    #[serde(default = "default_plan")]
    plan: String,
    /// Extra app slots unlocked by watching ads (free plan only, capped on the server).
    #[serde(default)]
    ad_bonus: u64,
}

fn default_plan() -> String {
    "free".to_string()
}

/// App state: shared working directory + market list + user list + active prompt + persistence layer.
#[derive(Clone)]
struct AppState {
    workdir: PathBuf,
    /// 运行时数据目录（license.txt 等落在这里）。
    data_dir: PathBuf,
    market: Arc<Mutex<Vec<MarketApp>>>,
    users: Arc<AppStateUsers>,
    /// The currently active "generate app" skill prompt.
    prompt: Arc<Mutex<String>>,
    /// Metadata persistence layer (local SQLite by default, switchable to PostgreSQL; degrades to no persistence on connection failure).
    db: db::Database,
    /// Artifact storage abstraction (local / COS / OSS).
    storage: Arc<dyn storage::Storage>,
    /// JWT signing secret.
    auth_secret: String,
    /// Whether database persistence is enabled (determines whether registration/multi-user is available).
    auth_enabled: bool,
    /// Standalone single-user mode: requests without a token run as the local admin.
    single_user: bool,
    /// Initial admin username (used for login in dev mode).
    admin_username: String,
    /// Whether the org-shared scope is offered (enterprise / private deployment only).
    org_share_enabled: bool,
    /// Initial admin password (used for login in dev mode).
    admin_password: String,
    /// Resolved `moon` executable path (ensured available at startup, may be auto-installed).
    moon_bin: PathBuf,
    /// Anonymous event reporting (telemetry) client (received by the subscription service).
    telemetry: telemetry::Telemetry,
    /// Generation jobs (in-memory hot cache, persisted to `gen_jobs`).
    jobs: Arc<Mutex<Vec<GenJob>>>,
}

impl AppState {
    /// Sync the in-memory hot cache with the database before each request.
    ///
    /// Historical problem: the market/user lists always read the in-memory cache (loaded only once at
    /// startup); after multiple instances or restarts, each process's cache is independent and out of
    /// sync with the database, so the admin "user management" could not see users registered on other
    /// instances and disable operations were invisible across instances. Now, before each request the
    /// cache is refreshed from the database first, so any instance sees consistent, freshly committed
    /// data (the database remains the single source of truth).
    async fn refresh(&self) {
        // Do not touch the cache when the database is unavailable (degraded single-admin mode),
        // to avoid clearing seed data
        if !self.auth_enabled {
            return;
        }
        if let Some(apps) = self.db.load_apps().await {
            *self.market.lock().await = apps;
        }
        if let Some(users) = self.db.load_users().await {
            *self.users.lock().await = users;
        }
        if let Some(p) = self.db.load_prompt().await {
            if !p.is_empty() {
                *self.prompt.lock().await = p;
            }
        }
    }
}

/// User list wrapped in its own type for a shared lock.
type AppStateUsers = Mutex<Vec<AppUser>>;

/// Generate request body.
#[derive(Deserialize, Clone)]
struct GenerateRequest {
    description: String,
    #[serde(default)]
    template: String,
    /// Whether to try invoking `moon` to compile into `.aiapp` (default true).
    #[serde(default = "default_true")]
    build: bool,
    /// Generation mode: "new" create new (default); "update" update an existing app.
    #[serde(default = "default_mode")]
    mode: String,
    /// In update mode, the id of the app to update (must be owned by the current user).
    #[serde(default)]
    target_id: String,
    /// App category (chosen at creation, used for category-based auto review).
    #[serde(default)]
    category: String,
    /// Share scope: "private" private (default) / "org" org-shared / "public" publicly shared.
    #[serde(default)]
    share: String,
    /// When true, generate a self-contained single-file HTML app (web experience mode)
    /// instead of a MoonBit project. Rendered in a sandboxed iframe at runtime.
    #[serde(default)]
    experience: bool,
    /// Standalone app: generated for the user's own server / database / domain.
    #[serde(default)]
    standalone: bool,
    #[serde(default)]
    deploy_domain: String,
    #[serde(default)]
    deploy_database: String,
}

fn default_mode() -> String {
    "new".to_string()
}

fn default_true() -> bool {
    true
}

/// Generate/build response.
#[derive(Serialize)]
struct GenerateResponse {
    ok: bool,
    source: String,
    manifest: serde_json::Value,
    project_dir: String,
    build_result: Option<String>,
    error: Option<String>,
    app: Option<MarketApp>,
}

/// Market list response.
#[derive(Serialize)]
struct MarketResponse {
    apps: Vec<MarketApp>,
    tags: Vec<String>,
    platforms: Vec<String>,
    /// Capabilities of this deployment; clients hide options that are not offered.
    features: Features,
}

/// Deployment capability flags.
#[derive(Serialize)]
struct Features {
    /// "Shared with organization" scope. Enterprise / private deployments only.
    org_share: bool,
}

/// My apps list response.
#[derive(Serialize)]
struct MyAppsResponse {
    apps: Vec<MarketApp>,
    /// Parallel to apps: whether the app id is owned by the current user (true owned / false only launched, uninstallable).
    mine: Vec<bool>,
}

/// Uninstall request body.
#[derive(Deserialize)]
struct UninstallRequest {
    id: String,
}

/// Favorite list response.
#[derive(Serialize)]
struct FavoritesResponse {
    ok: bool,
    ids: Vec<String>,
}

/// Favorite toggle request body (`favorited` omitted = toggle the current state).
#[derive(Deserialize)]
struct FavoriteRequest {
    id: String,
    #[serde(default)]
    favorited: Option<bool>,
}

/// Publish/update request body.
#[derive(Deserialize)]
struct PublishRequest {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    platforms: Vec<String>,
    /// App category (adjustable at publish time, used for category-based auto review).
    #[serde(default)]
    category: String,
    /// Share scope: "private" private (unshare) / "org" org-shared / "public" publicly shared.
    #[serde(default)]
    share: String,
    /// App type: "app" (regular) / "web" (webpage-style, shown standalone without the shell).
    #[serde(default)]
    kind: String,
    /// Hide the platform branding bar on the standalone page (paid feature).
    #[serde(default)]
    hide_branding: bool,
}

/// Action result response.
#[derive(Serialize)]
struct ActionResponse {
    ok: bool,
    error: Option<String>,
    app: Option<MarketApp>,
}

/// Import-a-project request body (IDE-authored apps); use the same rules as the
/// LLM generate/publish flow.
#[derive(Deserialize)]
struct ImportRequest {
    /// App name (required).
    name: String,
    /// IDE-written app content (the app `source`, rendered by the same runtime
    /// as generated apps).
    source: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    /// Target platforms (empty = universal, i.e. browser runnable).
    #[serde(default)]
    platforms: Vec<String>,
    #[serde(default)]
    category: String,
    /// Share scope: "private" (default) / "org" / "public".
    #[serde(default)]
    share: String,
    /// Template hint used to derive a default category (default `minimal`).
    #[serde(default)]
    template: String,
    /// App type: "app" (regular) / "web" (standalone webpage).
    #[serde(default)]
    kind: String,
}

/// App detail response.
#[derive(Serialize)]
struct AppDetailResponse {
    ok: bool,
    app: Option<MarketApp>,
    mock_content: Option<String>,
    /// Owner / admin only: the user message that produced this app (generation description).
    #[serde(skip_serializing_if = "Option::is_none")]
    source_prompt: Option<String>,
    /// Owner / admin only: every user message that touched this app, oldest first.
    #[serde(default)]
    messages: Vec<String>,
    /// True when the stored description is literally a chat message (older generated apps).
    #[serde(default)]
    description_is_prompt: bool,
    error: Option<String>,
}

/// App categories (chosen when creating an app).
pub const APP_CATEGORIES: &[(&str, &str)] = &[
    ("tool", "Utilities"),
    ("office", "Office"),
    ("entertainment", "Entertainment"),
    ("game", "Games"),
    ("family", "Family & Kids"),
    ("life", "Life & Health"),
    ("industry", "Industry"),
    ("other", "Other"),
];

/// Derive the default category from the template (used when no category is explicitly chosen).
pub fn default_category_for(template: &str) -> String {
    match template {
        "memory-game" => "game",
        "tv-movies" => "entertainment",
        "pomodoro" => "life",
        _ => "tool",
    }
    .to_string()
}

/// Generate a stable pseudo-random launch count for seed apps.
fn rand_launches(min: u64, max: u64) -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    min + (now + min * 7) % (max - min)
}

/// Simple generated user id (e.g. u_xxxxxx).
fn gen_user_id() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("u_{:x}", n % 0xFFFFFFFFFFFF)
}

/// Build the router.
pub async fn router() -> Router {
    // Runtime config (database connection / storage backend / auth / listen address)
    let cfg = config::AppConfig::from_env();
    // Runtime data directory: all mutable state (DB / artifacts / build projects) lives here,
    // outside the source tree, so deployments only mount this one path.
    println!("[data] Runtime data directory: {}", cfg.data_dir.display());
    if let Err(e) = std::fs::create_dir_all(&cfg.data_dir) {
        eprintln!(
            "[data] Failed to create data directory {}: {e}",
            cfg.data_dir.display()
        );
    }
    // Metadata persistence layer (local SQLite by default, switchable to PostgreSQL via DATABASE_URL)
    let db = db::Database::init(&cfg).await;
    // Production deployment: if a database is required but unreachable, exit immediately and let the
    // orchestrator retry, to avoid silently degrading to no persistence and losing data.
    if cfg.require_db && !db.enabled() {
        eprintln!(
            "[db] Fatal: REQUIRE_DB=true but no database connection; exiting. Check DATABASE_URL (PostgreSQL or SQLite) and availability."
        );
        std::process::exit(1);
    }
    // Artifact storage abstraction (local / COS / OSS)
    let storage = storage::build(&cfg);
    println!(
        "[storage] Artifact storage backend: {} ({})",
        storage.scheme(),
        if storage.scheme() == "local" {
            format!("local directory {}", cfg.storage_local_root.display())
        } else {
            "cloud object storage".to_string()
        }
    );

    // App project build directory: placed under the storage root so source dirs don't scatter around
    let workdir = cfg.storage_local_root.join("projects");
    std::fs::create_dir_all(&workdir).expect("Failed to create working directory");

    // In-memory hot cache
    let mut apps = seed::load_seed_apps();
    let mut users: Vec<AppUser> = Vec::new();
    let mut jobs: Vec<GenJob> = Vec::new();
    let mut prompt = aiapp_gen::default_system_prompt().to_string();

    let auth_enabled = db.enabled();

    if auth_enabled {
        // Database mode: load from DB, seed if empty and persist
        if let Some(loaded) = db.load_apps().await {
            if !loaded.is_empty() {
                // Merge: keep existing DB apps, add missing seed apps, and refresh the
                // presentation fields of seed apps (name / description / tags / category)
                // so copy or localization changes ship with the binary. Runtime state
                // (launches, wasm/html artifacts, status, share) is preserved.
                let mut merged = loaded;
                let seeds = apps.clone();
                for seed in &seeds {
                    match merged.iter_mut().find(|a| a.id == seed.id) {
                        Some(existing) => {
                            let changed = existing.name != seed.name
                                || existing.description != seed.description
                                || existing.tags != seed.tags
                                || existing.category != seed.category
                                || existing.platforms != seed.platforms
                                || existing.capabilities != seed.capabilities
                                || existing.cloud_keys != seed.cloud_keys
                                || existing.html != seed.html;
                            if changed {
                                existing.name.clone_from(&seed.name);
                                existing.description.clone_from(&seed.description);
                                existing.tags.clone_from(&seed.tags);
                                existing.category.clone_from(&seed.category);
                                existing.platforms.clone_from(&seed.platforms);
                                existing.capabilities.clone_from(&seed.capabilities);
                                existing.cloud_keys.clone_from(&seed.cloud_keys);
                                existing.html.clone_from(&seed.html);
                                db.save_app(existing).await;
                            }
                        }
                        None => db.save_app(seed).await,
                    }
                }
                // Drop demo apps that were removed from seed_data.json (they only served the
                // legacy template renderer); user-owned apps are never touched.
                let seed_ids: std::collections::HashSet<&str> =
                    seeds.iter().map(|s| s.id.as_str()).collect();
                let stale: Vec<String> = merged
                    .iter()
                    .filter(|a| a.owner == "official" && !seed_ids.contains(a.id.as_str()))
                    .map(|a| a.id.clone())
                    .collect();
                if !stale.is_empty() {
                    merged.retain(|a| !stale.contains(&a.id));
                    for id in &stale {
                        db.delete_app(id).await;
                    }
                    eprintln!("[seed] Removed {} retired demo app(s)", stale.len());
                }
                apps = merged;
            }
        }
        if let Some(loaded) = db.load_users().await {
            users = loaded;
        }
        jobs = db.load_jobs().await;
        // A job left queued/running by a previous process will never finish: mark it failed so
        // the progress list never shows a stale "generating" state.
        for job in jobs.iter_mut() {
            if JOB_ACTIVE.contains(&job.status.as_str()) {
                job.status = "failed".to_string();
                job.message = "服务重启，任务已中断，请重试".to_string();
                job.updated_at = now_secs();
                db.save_job(job).await;
            }
        }
        if let Some(loaded) = db.load_prompt().await {
            if !loaded.is_empty() {
                prompt = loaded;
            }
        }
        // Ensure the admin account exists (first-time write)
        ensure_admin(&db, &cfg, &mut users).await;
        apply_config_file(&db, &cfg.data_dir, &mut users).await;
        // Persist seed apps on first run so restarts stay consistent
        for a in &apps {
            db.save_app(a).await;
        }
        db.save_prompt(&prompt).await;
    } else {
        // Degraded mode when the database is unavailable (connection/migration failure): single admin, no registration
        eprintln!(
            "[auth] Database unavailable; degrading to single-admin dev mode, registration disabled.\n\
             \tPlease check the DATABASE_URL config (PostgreSQL or SQLite)."
        );
        users.push(AppUser {
            id: "u_admin".into(),
            name: cfg.admin_username.clone(),
            role: "admin".into(),
            status: "active".into(),
            apps_generated: 0,
            launches: 0,
            incentive: 0,
            org: "main".into(),
            created_at: "2026-08-18".into(),
            installed: Vec::new(),
            password_hash: auth::hash_password(&cfg.admin_password),
            ai_api_key: String::new(),
            ai_base_url: String::new(),
            ai_model: String::new(),
            plan: "free".into(),
            ad_bonus: 0,
        });
    }

    let market = Arc::new(Mutex::new(apps));
    let users = Arc::new(Mutex::new(users));
    let prompt = Arc::new(Mutex::new(prompt));
    // Ensure the MoonBit toolchain is available at startup (auto-install if missing), for pre-builds and generation
    let moon_bin = moon::ensure_moon_toolchain();
    // Anonymous event reporting (telemetry) client: reports asynchronously to the subscription service when AIAPP_PRO_URL is set
    let telemetry = telemetry::from_env();
    let single_user = std::env::var("AIAPP_SINGLE_USER")
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE"))
        .unwrap_or(false);
    let state = Arc::new(AppState {
        workdir,
        data_dir: cfg.data_dir.clone(),
        market,
        users,
        prompt,
        db,
        storage,
        auth_secret: cfg.auth_secret.clone(),
        auth_enabled,
        single_user,
        admin_username: cfg.admin_username.clone(),
        admin_password: cfg.admin_password.clone(),
        org_share_enabled: cfg.org_share_enabled,
        moon_bin: moon_bin.clone(),
        telemetry,
        jobs: Arc::new(Mutex::new(jobs)),
    });

    // License expiry reminders (no-op when SMTP is not configured).
    mail::spawn_license_notifier(state.clone());

    // Online activation at startup + periodic heartbeat (续期下发通道).
    // 未配置 `AIAPP_PRO_URL` / `AIAPP_LICENSE_NO` 时不联网，沿用本地 license.txt。
    license_online::spawn_online(state.data_dir.clone());

    // Startup pre-build: compile main.wasm for seed samples without artifacts and write them to the
    // storage backend (local directory / COS per config). The first run blocks until done (concurrent
    // builds), so sample apps are immediately usable after deploy and the build environment (moon
    // toolchain) is validated as a bonus. Missing toolchain or compile failures only warn, never block
    // the HTTP service. On later restarts, existing artifacts are skipped automatically (idempotent).
    {
        let seed_to_build: Vec<MarketApp> = {
            let m = state.market.lock().await;
            // Only built-in samples: user apps and external apps must not be compiled at startup.
            m.iter()
                .filter(|a| a.wasm.is_none() && a.owner == "official" && a.deployment == "hosted")
                .cloned()
                .collect()
        };
        let n = seed_to_build.len();
        if n > 0 {
            eprintln!("[seed] Pre-building {n} samples at startup (validating moon toolchain); first run may take a while ...");
            let mut set = tokio::task::JoinSet::new();
            for app in seed_to_build {
                let st = state.clone();
                set.spawn(async move { build_and_store_wasm(&st, &app).await });
            }
            let mut ok = 0usize;
            let mut fail = 0usize;
            while let Some(r) = set.join_next().await {
                match r {
                    Ok(true) => ok += 1,
                    Ok(false) => fail += 1,
                    Err(e) => {
                        eprintln!("[seed] Pre-build task failed: {e}");
                        fail += 1;
                    }
                }
            }
            eprintln!("[seed] Pre-build done: ok {ok} / failed {fail}");
            if fail > 0 {
                eprintln!("[seed] Some samples failed to compile; please check the moon toolchain and template sources. The service still starts normally.");
            }
        }
    }

    // Built Vue web UI (`npm --prefix crates/server/web/frontend run build`). When present it serves `/`;
    // otherwise the legacy embedded page stays as the market + runner.
    let _ = WEB_DIR.set(cfg.web_dir.clone());
    let web_assets = cfg.web_dir.join("assets");
    if load_web_index(&cfg.web_dir).is_some() {
        eprintln!(
            "[web] Serving the Vue web UI from {}",
            cfg.web_dir.display()
        );
    } else {
        eprintln!(
            "[web] No Vue build at {}; serving the legacy embedded page (run `npm --prefix crates/server/web/frontend run build` to enable the new UI)",
            cfg.web_dir.display()
        );
    }

    // Unified client interface: the container shell (Tauri WebView) and a statically hosted web
    // build both call this API from another origin, so allow cross-origin reads with credentials.
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION, header::COOKIE])
        .allow_credentials(true);

    let mut router = Router::new()
        .route("/", get(serve_home))
        // Legacy embedded page (market + iframe runner); kept as a fallback and for debugging.
        .route("/legacy", get(serve_index))
        // —— Separate admin site (admin console lives on its own page, not in the user UI) ——
        .route("/admin", get(serve_admin))
        .route("/api/license", get(get_license_status))
        // —— License operations (admin only): 立即校验 / 离线导入 / 续期记录 ——
        .route("/api/admin/license", get(admin_license))
        .route("/api/license/refresh", post(license_refresh))
        .route("/api/license/import", post(license_import))
        .route("/api/license/bind", post(license_bind))
        .route("/api/license/unbind", post(license_unbind))
        // —— Auth ——
        .route("/api/auth/register", post(register))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth_me))
        // —— Enterprise SSO (OIDC Authorization Code + PKCE) ——
        .route("/api/auth/providers", get(sso::providers))
        .route("/api/auth/sso/start", get(sso::start))
        .route("/api/auth/sso/callback", get(sso::callback))
        // —— Personal / organization context (one account, many workspaces) ——
        .route("/api/context", get(get_context).post(switch_context))
        .route("/api/orgs", post(create_org))
        .route("/api/org/join", post(join_org))
        // —— Market / detail (public) ——
        .route("/api/market", get(list_market))
        .route("/api/app/:id", get(app_detail))
        .route("/api/app/:id/wasm", get(app_wasm))
        // —— Per-user app data (cloud storage injected by the host runtime) ——
        .route("/api/app/:id/data", get(get_app_data).put(save_app_data))
        // —— Storage presign (requires login; returns pre-authorized URLs for COS and other cloud storage) ——
        .route("/api/storage/presign", get(storage_presign))
        // —— Requires login ——
        .route("/api/generate", post(generate))
        // —— Account quota (personal free tier) ——
        .route("/api/account/usage", get(account_usage))
        .route("/api/quota/ad-bonus", post(claim_ad_bonus))
        // —— Version history / rollback ——
        .route("/api/app/:id/versions", get(list_app_versions))
        .route("/api/app/:id/versions/:version/export", get(export_version))
        .route("/api/app/:id/rollback", post(rollback_app))
        // —— External app (own server + domain + database) ——
        .route("/api/app/external", post(create_external_app))
        // —— General chat (ask AI, open an app) ——
        .route("/api/chat", post(chat))
        // —— Generation jobs (progress cards) ——
        .route("/api/jobs", get(list_jobs))
        .route("/api/job/cancel", post(cancel_job))
        .route("/api/job/delete", post(delete_job))
        .route("/api/job/retry", post(retry_job))
        .route("/api/my-apps", get(list_my_apps))
        // —— Favorites ("collected" apps) ——
        .route("/api/favorites", get(list_favorites))
        .route("/api/favorite", post(favorite_app))
        .route("/api/publish", post(publish_app))
        .route("/api/import-app", post(import_app))
        .route("/api/report", post(report_app))
        .route("/api/delete", post(delete_app))
        .route("/api/uninstall", post(uninstall_app))
        // —— User settings (requires login) ——
        .route("/api/settings", get(get_settings))
        .route("/api/settings", post(save_settings))
        .route("/api/settings/test", post(test_settings))
        .route("/api/settings/models", post(list_models))
        .route("/api/settings/config", get(get_config_file).put(save_config_file))
        .route("/api/export/migration", get(export_migration))
        .route("/api/import/migration", post(import_migration))
        // —— Admin (requires admin role) ——
        .route("/api/admin/users", get(admin_users))
        .route("/api/admin/user/toggle", post(admin_user_toggle))
        .route("/api/admin/user/role", post(admin_user_role))
        .route("/api/admin/apps", get(admin_apps))
        .route("/api/admin/app/review", post(admin_app_review))
        .route("/api/admin/app/status", post(admin_app_status))
        .route("/api/admin/app/edit", post(admin_app_edit))
        .route("/api/admin/app/delete", post(admin_app_delete))
        .route("/api/admin/stats", get(admin_stats))
        .route("/api/admin/prompt", get(admin_prompt))
        .route("/api/admin/prompt", post(admin_prompt_save))
        .route("/api/admin/prompt/reset", post(admin_prompt_reset))
        // —— Enterprise login (SSO) configuration ——
        .route("/api/admin/sso", get(sso::admin_get).post(sso::admin_save))
        .route("/api/admin/sso/test", post(sso::admin_test))
        // —— Content alerts (policy word-list hits from user messages / app copy) ——
        .route("/api/admin/alerts", get(admin_content_alerts))
        .route("/api/admin/alert/resolve", post(admin_alert_resolve))
        // —— Static ——
        .route("/static/sql-wasm.js", get(sql_wasm_js))
        .route("/static/sql-wasm.wasm", get(sql_wasm_wasm))
        // Unmatched non-API paths fall back to the SPA home page to avoid blank screens
        .fallback(spa_fallback);

    // Static assets of the built Vue UI (`/assets/*`).
    if web_assets.is_dir() {
        router = router.nest_service("/assets", ServeDir::new(web_assets));
    }

    router
        // Expired licenses become read-only: block business writes, keep login/read/export available.
        .layer(middleware::from_fn_with_state(state.clone(), writable_guard))
        // Refresh the in-memory cache from the database on every request, keeping data consistent across instances/restarts
        .layer(middleware::from_fn_with_state(state.clone(), refresh_cache))
        .layer(cors)
        .with_state(state)
}

/// Block business writes when the team license has expired. Login, reads, and exports stay available.
async fn writable_guard(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let is_write = path == "/api/generate"
        || path == "/api/publish"
        || path == "/api/import/migration"
        || path == "/api/app/external"
        || (path.starts_with("/api/app/") && path.ends_with("/data") && method == Method::PUT)
        || (path == "/api/settings" && method == Method::POST);
    if is_write && license::read_only(&state.data_dir) {
        return (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({ "ok": false, "error": "license_expired" })),
        )
            .into_response();
    }
    next.run(req).await
}

/// Refresh-cache middleware before each request: see [`AppState::refresh`]. Static assets carry no business data, skip.
async fn refresh_cache(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/static/") {
        state.refresh().await;
    }
    next.run(req).await
}

/// SPA fallback: unmatched page paths return the home HTML; `/admin/...` paths return the separate
/// admin console page; unmatched API paths still return 404 to avoid disguising API errors as pages.
async fn spa_fallback(uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }
    if path == "/admin" || path.starts_with("/admin/") {
        return serve_admin().await.into_response();
    }
    serve_home().await.into_response()
}

/// Ensure the admin account exists (database mode).
async fn ensure_admin(db: &db::Database, cfg: &config::AppConfig, users: &mut Vec<AppUser>) {
    if let Some(existing) = db.find_user_by_name(&cfg.admin_username).await {
        if !users.iter().any(|u| u.id == existing.id) {
            users.push(existing);
        }
        return;
    }
    let u = AppUser {
        id: gen_user_id(),
        name: cfg.admin_username.clone(),
        role: "admin".into(),
        status: "active".into(),
        apps_generated: 0,
        launches: 0,
        incentive: 0,
        org: "main".into(),
        created_at: chrono_now(),
        installed: Vec::new(),
        password_hash: auth::hash_password(&cfg.admin_password),
        ai_api_key: String::new(),
        ai_base_url: String::new(),
        ai_model: String::new(),
        plan: "free".into(),
        ad_bonus: 0,
    };
    db.save_user(&u).await;
    users.push(u);
}

/// Apply `[model]` from `DATA_DIR/config.toml` to admin accounts that have no per-user
/// settings yet. The UI writes the same file, so a hand-edited file also takes effect on restart.
async fn apply_config_file(db: &db::Database, data_dir: &std::path::Path, users: &mut Vec<AppUser>) {
    let Ok(content) = std::fs::read_to_string(data_dir.join("config.toml")) else {
        return;
    };
    let (base, key, model) = parse_model_config(&content);
    if base.is_empty() && key.is_empty() && model.is_empty() {
        return;
    }
    for u in users.iter_mut().filter(|u| u.role == "admin") {
        if u.ai_base_url.is_empty() {
            u.ai_base_url = base.clone();
        }
        if u.ai_api_key.is_empty() {
            u.ai_api_key = key.clone();
        }
        if u.ai_model.is_empty() {
            u.ai_model = model.clone();
        }
        let cloned = u.clone();
        db.save_user(&cloned).await;
    }
}

/// Built Vue web UI directory (`WEB_DIR`). The entry HTML is read from disk on every request:
/// `vite build` rotates the asset hashes, so a startup-time copy of `index.html` would point at
/// files that no longer exist (blank page) after a rebuild.
static WEB_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn load_web_index(dir: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(dir.join("index.html")).ok()
}

/// Home page: the built Vue UI when available, otherwise the legacy embedded page.
async fn serve_home() -> Response {
    let html = WEB_DIR.get().and_then(|dir| load_web_index(dir));
    match html {
        Some(html) => no_cache_html(html),
        None => serve_index().await,
    }
}

/// Service home page (embedded user-facing frontend).
async fn serve_index() -> Response {
    no_cache_response(include_str!("index.html"))
}

/// Separate admin console page. Prefer the built Vue admin (`dist/admin.html`); fall back to the
/// legacy embedded page when the Vue build is not present.
async fn serve_admin() -> Response {
    let html = WEB_DIR
        .get()
        .and_then(|dir| std::fs::read_to_string(dir.join("admin.html")).ok());
    match html {
        Some(html) => no_cache_html(html),
        None => no_cache_response(include_str!("admin.html")),
    }
}

/// HTML responses are embedded at compile time; always serve fresh so the browser never
/// keeps a stale copy after a redeploy (no heuristic/cache control).
fn no_cache_response(body: &'static str) -> Response {
    no_cache_html(body.to_string())
}

/// Same as [`no_cache_response`] for dynamically read HTML (the built Vue UI).
fn no_cache_html(body: String) -> Response {
    let mut res = Html(body).into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache, no-store, must-revalidate"),
    );
    res
}

/// Get the app market list: public apps + org-shared apps of the same org + the current user's own apps.
/// Share links (`?app=id`) also load the corresponding app detail normally.
async fn list_market(
    State(state): State<Arc<AppState>>,
    auth: auth::OptionalAuth,
) -> Json<MarketResponse> {
    let all = state.market.lock().await.clone();
    let my_id = auth.0.as_ref().map(|a| a.id.clone());
    let my_ctx = auth.0.as_ref().map(|a| a.ctx.clone()).unwrap_or_default();
    let my_orgs = match auth.0.as_ref() {
        Some(a) => my_org_ids(&state, &a.id).await,
        None => Vec::new(),
    };
    let apps: Vec<MarketApp> = all
        .into_iter()
        .filter(|a| match my_id.as_deref() {
            Some(id) => visible_to(a, id, &my_ctx),
            None => a.share == "public" && a.status == "published",
        })
        .collect();
    let mut tags: Vec<String> = apps.iter().flat_map(|a| a.tags.clone()).collect();
    tags.sort();
    tags.dedup();
    let mut platforms: Vec<String> = apps.iter().flat_map(|a| a.platforms.clone()).collect();
    platforms.sort();
    platforms.dedup();
    Json(MarketResponse {
        apps,
        tags,
        platforms,
        features: Features {
            org_share: state.org_share_enabled || !my_orgs.is_empty(),
        },
    })
}

/// Organizations a user belongs to (used for org-scoped visibility).
async fn my_org_ids(state: &AppState, user_id: &str) -> Vec<String> {
    state
        .db
        .user_orgs(user_id)
        .await
        .into_iter()
        .map(|o| o.id)
        .collect()
}

/// Whether a user may see (and therefore favorite) an app: own apps, published public apps and
/// apps shared with any organization the user belongs to.
fn visible_to(app: &MarketApp, user_id: &str, ctx: &str) -> bool {
    // Own apps are only visible inside the context they were created in.
    if app.owner == user_id && app.org == ctx {
        return true;
    }
    if app.share == "public" && app.status == "published" {
        return true;
    }
    // Organization apps are only visible while that organization is the active context.
    app.share == "org" && app.status == "published" && !app.org.is_empty() && app.org == ctx
}

/// My apps: apps I created plus apps I favorited.
/// `mine` is parallel to `apps`: true = created by me (manageable), false = only favorited.
async fn list_my_apps(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<MyAppsResponse> {
    let all = state.market.lock().await.clone();
    let favorites = state.db.load_favorites(&auth.id, &auth.ctx).await;
    let mut apps: Vec<MarketApp> = Vec::new();
    let mut mine: Vec<bool> = Vec::new();
    for a in all
        .iter()
        .filter(|a| a.owner == auth.id && a.org == auth.ctx)
    {
        apps.push(a.clone());
        mine.push(true);
    }
    for id in &favorites {
        if let Some(a) = all
            .iter()
            .find(|a| &a.id == id && a.owner != auth.id && visible_to(a, &auth.id, &auth.ctx))
        {
            apps.push(a.clone());
            mine.push(false);
        }
    }
    Json(MyAppsResponse { apps, mine })
}

/// Favorite ids of the signed-in user.
async fn list_favorites(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<FavoritesResponse> {
    let ids = state.db.load_favorites(&auth.id, &auth.ctx).await;
    Json(FavoritesResponse { ok: true, ids })
}

/// Add or remove one favorite (body `favorited` omitted = toggle).
async fn favorite_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<FavoriteRequest>,
) -> Json<serde_json::Value> {
    let allowed = {
        let market = state.market.lock().await;
        market
            .iter()
            .find(|a| a.id == req.id)
            .map(|a| visible_to(a, &auth.id, &auth.ctx))
    };
    match allowed {
        None => return Json(json!({ "ok": false, "error": "App not found" })),
        Some(false) => return Json(json!({ "ok": false, "error": "No access to this app" })),
        Some(true) => {}
    }
    let current = state
        .db
        .load_favorites(&auth.id, &auth.ctx)
        .await
        .contains(&req.id);
    let next = req.favorited.unwrap_or(!current);
    state
        .db
        .set_favorite(&auth.id, &req.id, &auth.ctx, next)
        .await;
    Json(json!({ "ok": true, "favorited": next }))
}

/// Remove an app from "My Apps" (favorite off). Kept under the old route for older clients;
/// apps you created are removed with the delete endpoint instead.
async fn uninstall_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<UninstallRequest>,
) -> Json<ActionResponse> {
    state
        .db
        .set_favorite(&auth.id, &req.id, &auth.ctx, false)
        .await;
    Json(ActionResponse {
        ok: true,
        error: None,
        app: None,
    })
}

/// Publish an app: supplement basic info and make it public on the market.
async fn publish_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<PublishRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    let idx = match market
        .iter()
        .position(|a| a.id == req.id && a.owner == auth.id && a.org == auth.ctx)
    {
        Some(i) => i,
        None => {
            return Json(ActionResponse {
                ok: false,
                error: Some("App not found or you have no permission".into()),
                app: None,
            })
        }
    };
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Json(ActionResponse {
            ok: false,
            error: Some("Please enter an app name".into()),
            app: None,
        });
    }
    let app = &mut market[idx];
    // A submitted app waits in the review queue; a published app keeps serving its live
    // version (a newer version is staged separately). Never move either back into review here.
    if app.status == "reviewing" || app.status == "published" {
        return Json(ActionResponse {
            ok: false,
            error: Some(if app.status == "reviewing" {
                "already_submitted".into()
            } else {
                "already_published".into()
            }),
            app: Some(app.clone()),
        });
    }
    app.name = name;
    app.description = req.description.trim().to_string();
    app.tags = req.tags.iter().filter(|s| !s.is_empty()).cloned().collect();
    app.platforms = platforms_or_universal(&req.platforms);
    // Category: explicit choice takes priority, otherwise derived from the template
    let category = {
        let c = req.category.trim().to_string();
        if APP_CATEGORIES.iter().any(|(k, _)| *k == c) {
            c
        } else {
            default_category_for(&app.template)
        }
    };
    app.category = category.clone();
    // Share scope: personal + public (standard) / personal + organization (enterprise).
    let share = resolve_share(&req.share, &auth.ctx);
    app.share = share.into();
    // The app belongs to the context it was published from ("" = personal space).
    app.org = auth.ctx.clone();
    // App type: "web" marks a webpage-style app (standalone page); everything else stays a regular app.
    app.kind = if req.kind.trim() == "web" {
        "web".into()
    } else {
        "app".into()
    };
    app.hide_branding = req.hide_branding;

    // Publishing is a request, never an immediate release: the owner has already tried the app
    // privately, and every share scope (public or organization) goes through the review queue.
    if share == "private" {
        // Withdrawn / unshared: owner-only, back to draft.
        app.visibility = "private".into();
        app.status = "draft".into();
        app.review_note.clear();
    } else {
        app.visibility = "private".into();
        app.status = "reviewing".into();
        app.review_note = if share == "org" {
            "Submitted for review (organization)".into()
        } else {
            "Submitted for review (public)".into()
        };
    }
    let cloned = app.clone();
    state.db.save_app(&cloned).await;
    // Publishing is reviewed; still warn admins early about risky wording in the listing text.
    record_content_alert(
        &state,
        "publish",
        &cloned.id,
        &auth.id,
        &format!("{} {}", cloned.name, cloned.description),
    )
    .await;
    // Telemetry: app publish/share (anonymous, type count + share scope only)
    if share != "private" {
        state
            .telemetry
            .report("app_publish", json!({ "share": share }));
    }
    Json(ActionResponse {
        ok: true,
        error: None,
        app: Some(cloned),
    })
}

/// Delete an app (only your own apps).
/// Delete one of my apps (irreversible).
#[derive(Deserialize)]
struct DeleteAppRequest {
    id: String,
}

async fn delete_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<DeleteAppRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    match market
        .iter()
        .position(|a| a.id == req.id && a.owner == auth.id && a.org == auth.ctx)
    {
        Some(i) => {
            let removed = market.remove(i);
            // Irreversible: drop the compiled artifact and every durable record for this app.
            if let Some(key) = removed.wasm.as_deref() {
                let _ = state.storage.delete(key).await;
            }
            state.db.delete_app(&req.id).await;
            Json(ActionResponse {
                ok: true,
                error: None,
                app: Some(removed),
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("App not found or you have no permission".into()),
            app: None,
        }),
    }
}

/// Language preference query parameter for localized content.
#[derive(Deserialize)]
struct LangQuery {
    lang: Option<String>,
}

/// Get app details (called when opening an app). Public apps are accessible to anyone; org-shared apps
/// require same-org membership; private apps are accessible only to the owner and admins.
/// The `lang` query parameter (e.g. `zh-CN`) localizes the mock content for the app window.
async fn app_detail(
    State(state): State<Arc<AppState>>,
    auth: auth::OptionalAuth,
    Path(id): Path<String>,
    Query(params): Query<LangQuery>,
) -> Json<AppDetailResponse> {
    let my_id = auth.0.as_ref().map(|a| a.id.clone());
    let my_role = auth.0.as_ref().map(|a| a.role.clone());
    let my_ctx = auth.0.as_ref().map(|a| a.ctx.clone()).unwrap_or_default();

    let mut app = {
        let mut market = state.market.lock().await;
        match market.iter_mut().find(|a| a.id == id) {
            Some(a) => {
                // Access control: own apps live in the context they were created in.
                let is_owner = Some(a.owner.as_str()) == my_id.as_deref() && a.org == my_ctx;
                let is_admin = my_role.as_deref() == Some("admin");
                let is_public =
                    a.share == "public" && (a.status == "published" || a.status == "disabled");
                let is_org = a.share == "org"
                    && a.status == "published"
                    && !a.org.is_empty()
                    && a.org == my_ctx;
                if !is_owner && !is_admin && !is_public && !is_org {
                    return Json(AppDetailResponse {
                        ok: false,
                        app: None,
                        mock_content: None,
                        source_prompt: None,
                        messages: Vec::new(),
                        description_is_prompt: false,
                        error: Some("No access to this app (not public and not yours)".into()),
                    });
                }
                a.launches += 1;
                {
                    let mut users = state.users.lock().await;
                    if let Some(u) = users.iter_mut().find(|u| u.id == a.owner) {
                        u.launches += 1;
                    }
                }
                a.clone()
            }
            None => {
                return Json(AppDetailResponse {
                    ok: false,
                    app: None,
                    mock_content: None,
                    source_prompt: None,
                    messages: Vec::new(),
                    description_is_prompt: false,
                    error: Some("App not found".into()),
                });
            }
        }
    };
    state.db.save_app(&app).await;
    {
        let users = state.users.lock().await;
        if let Some(u) = users.iter().find(|u| u.id == app.owner) {
            state.db.save_user(u).await;
        }
    }
    // Telemetry: app launch (anonymous, type count only)
    state
        .telemetry
        .report("app_launch", json!({ "template": app.template }));
    // Conversation history is private: only admins receive it (review context).
    let is_admin = my_role.as_deref() == Some("admin");
    let (latest_prompt, admin_messages) = {
        let jobs = state.jobs.lock().await;
        let mut related: Vec<&GenJob> = jobs.iter().filter(|j| j.app_id == app.id).collect();
        related.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let messages = if is_admin {
            related
                .iter()
                .map(|j| j.description.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            Vec::new()
        };
        (related.last().map(|j| j.description.clone()), messages)
    };
    let mut messages: Vec<String> = admin_messages;
    let source_prompt = if is_admin {
        latest_prompt.clone()
    } else {
        None
    };
    let description_is_prompt = latest_prompt
        .as_deref()
        .map(|p| p.trim() == app.description.trim())
        .unwrap_or(false);
    // Legacy apps stored the raw chat message as the description. Hide it from everyone except
    // admins instead of exposing private conversation text in the detail view.
    if description_is_prompt && !is_admin {
        app.description.clear();
    }
    let mock_content = Some(mock_app_content(
        &app.template,
        &app.name,
        params.lang.as_deref().unwrap_or(""),
    ));
    Json(AppDetailResponse {
        ok: true,
        app: Some(app),
        mock_content,
        source_prompt,
        messages,
        description_is_prompt,
        error: None,
    })
}

/// Generate mock app content for display based on the template.
/// Generate localized mock app content for display based on the template.
/// `lang` starting with "zh" returns the Chinese variant; everything else returns English.
fn mock_app_content(template: &str, name: &str, lang: &str) -> String {
    let zh = lang.to_ascii_lowercase().starts_with("zh");
    if zh {
        match template {
            "todo" => format!(
                "应用「{}」已启动 [待办事项]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 📋 我的待办              +  │\n\
                 ├─────────────────────────────┤\n\
                 │ ☑ 完成周报              ✓  │\n\
                 │ ☐ 准备会议材料          ○  │\n\
                 │ ☐ 回复客户邮件          ○  │\n\
                 │ ☐ 更新项目进度          ○  │\n\
                 │ ☐ 团队代码审查          ○  │\n\
                 └─────────────────────────────┘\n\n\
                 点击 ○ 勾选完成，按 + 添加新事项",
                name
            ),
            "image-filter" => format!(
                "应用「{}」已启动 [图片滤镜]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🖼 图片滤镜              ⚙  │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │    [ 点击选择图片 ]         │\n\
                 │                             │\n\
                 ├─────────────────────────────┤\n\
                 │ 原图 │ 灰度 │ 暖色 │ 冷色 │\n\
                 └─────────────────────────────┘\n\n\
                 选择滤镜效果，实时预览处理结果",
                name
            ),
            "pomodoro" => format!(
                "应用「{}」已启动 [专注番茄钟]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🍅 专注番茄钟          ▶   │\n\
                 ├─────────────────────────────┤\n\
                 │          25:00              │\n\
                 │    ⏳ 专注时间 · 第 1 个     │\n\
                 ├─────────────────────────────┤\n\
                 │ 今日已完成 0 个 · 累计 0 分  │\n\
                 └─────────────────────────────┘\n\n\
                 工作 25 分钟再休息 5 分钟，专注记录自动保存",
                name
            ),
            "memory-game" => format!(
                "应用「{}」已启动 [亲子记忆翻牌]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🃏 记忆翻牌        🏆 LPS   │\n\
                 ├─────────────────────────────┤\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 ├─────────────────────────────┤\n\
                 │ 步数 0 · 配对 0/16           │\n\
                 └─────────────────────────────┘\n\n\
                 翻牌找出成对的图案，看看你的最短纪录！",
                name
            ),
            "tv-movies" => format!(
                "应用「{}」已启动 [家庭影音片单]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🎬 影音片单         ＋收藏   │\n\
                 ├─────────────────────────────┤\n\
                 │ 🎞 电影 · 剧集 · 动画 · 纪录│\n\
                 │ ▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔│\n\
                 │ ▶ 影片 A  ★ 8.9  已看       │\n\
                 │ ▶ 影片 B  ★ 9.2  想看       │\n\
                 │ ▶ 影片 C  ★ 8.5  ★收藏      │\n\
                 └─────────────────────────────┘\n\n\
                 分类收藏全家想看的影片，电视/车机大屏友好",
                name
            ),
            "timestamp" => format!(
                "应用「{}」已启动 [时间戳互转工具]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🕐 时间戳互转       ⚡ 实时   │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │  📅 时间 → 时间戳            │\n\
                 │  [2024-01-01 00:00:00]      │\n\
                 │  ────────── 点击选择 ──────  │\n\
                 │  ⏎ 转换结果: 1700000000     │\n\
                 │                             │\n\
                 │  📅 时间戳 → 时间            │\n\
                 │  [1700000000    ]            │\n\
                 │  ──────────────────────────  │\n\
                 │  ⏎ 转换结果: 2024-01-01     │\n\
                 │      00:00:00               │\n\
                 │                             │\n\
                 │  🕰 当前时间戳: 1700000000   │\n\
                 └─────────────────────────────┘\n\n\
                 支持时间戳↔时间互转，点击日期选择器快速选择时间",
                name
            ),
            "audio-sim" => format!(
                "应用「{}」已启动 [引擎声浪模拟器]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🏎 引擎声浪模拟         🔊  │\n\
                 ├─────────────────────────────┤\n\
                 │  超跑 肌肉车 JDM 经典 电动   │\n\
                 │                             │\n\
                 │   ▁▃▅▇ 虚拟油门 RPM ▇▅▃▁   │\n\
                 ├─────────────────────────────┤\n\
                 │ 选择车型，踩油门听实时声浪   │\n\
                 └─────────────────────────────┘\n\n\
                 由 Web Audio 实时合成，无需音频文件",
                name
            ),
            _ => format!(
                "应用「{}」已启动 [Hello World]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 欢迎使用 {}       │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │    ✨ 应用运行中 ✨          │\n\
                 │                             │\n\
                 │    当前版本: 1.0.0          │\n\
                 │    状态: 正常运行           │\n\
                 │                             │\n\
                 └─────────────────────────────┘\n\n\
                 该应用已就绪，可在设定的平台上运行",
                name, name
            ),
        }
    } else {
        match template {
            "todo" => format!(
                "App \"{}\" launched [Todo List]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 📋 My Todos              +  │\n\
                 ├─────────────────────────────┤\n\
                 │ ☑ Finish weekly report   ✓  │\n\
                 │ ☐ Prepare meeting notes  ○  │\n\
                 │ ☐ Reply to client email  ○  │\n\
                 │ ☐ Update project status  ○  │\n\
                 │ ☐ Team code review       ○  │\n\
                 └─────────────────────────────┘\n\n\
                 Tap ○ to check off, press + to add new items",
                name
            ),
            "image-filter" => format!(
                "App \"{}\" launched [Image Filter]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🖼 Image Filter           ⚙  │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │    [ Click to pick image ]  │\n\
                 │                             │\n\
                 ├─────────────────────────────┤\n\
                 │ Original │ Gray │ Warm │ Cold │\n\
                 └─────────────────────────────┘\n\n\
                 Choose a filter to preview the result in real time",
                name
            ),
            "pomodoro" => format!(
                "App \"{}\" launched [Focus Pomodoro]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🍅 Focus Pomodoro        ▶   │\n\
                 ├─────────────────────────────┤\n\
                 │          25:00              │\n\
                 │    ⏳ Focus · Session 1      │\n\
                 ├─────────────────────────────┤\n\
                 │ Today 0 done · 0 min total  │\n\
                 └─────────────────────────────┘\n\n\
                 Work 25 minutes, rest 5 — focus records are saved automatically",
                name
            ),
            "memory-game" => format!(
                "App \"{}\" launched [Kids Memory Match]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🃏 Memory Match       🏆 LPS │\n\
                 ├─────────────────────────────┤\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 │ ◽ ◽ ◽ ◽ ◽ ◽ ◽ ◽          │\n\
                 ├─────────────────────────────┤\n\
                 │ Moves 0 · Pairs 0/16         │\n\
                 └─────────────────────────────┘\n\n\
                 Flip cards to find matching pairs — beat your best record!",
                name
            ),
            "tv-movies" => format!(
                "App \"{}\" launched [Family Movie List]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🎬 Movie List         ＋Save │\n\
                 ├─────────────────────────────┤\n\
                 │ 🎞 Movies · Series · Anime · Docs│\n\
                 │ ▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔│\n\
                 │ ▶ Movie A  ★ 8.9  Watched    │\n\
                 │ ▶ Movie B  ★ 9.2  Watchlist  │\n\
                 │ ▶ Movie C  ★ 8.5  ★Saved     │\n\
                 └─────────────────────────────┘\n\n\
                 Browse and save the whole family's watchlist — TV/car friendly",
                name
            ),
            "timestamp" => format!(
                "App \"{}\" launched [Timestamp Converter]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🕐 Timestamp Converter ⚡ Live │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │  📅 Time → Timestamp         │\n\
                 │  [2024-01-01 00:00:00]      │\n\
                 │  ────── Click to pick ─────  │\n\
                 │  ⏎ Result: 1700000000       │\n\
                 │                             │\n\
                 │  📅 Timestamp → Time         │\n\
                 │  [1700000000    ]            │\n\
                 │  ──────────────────────────  │\n\
                 │  ⏎ Result: 2024-01-01       │\n\
                 │      00:00:00               │\n\
                 │                             │\n\
                 │  🕰 Now: 1700000000          │\n\
                 └─────────────────────────────┘\n\n\
                 Convert between Unix timestamps and human-readable time;\npick a date with the built-in date picker",
                name
            ),
            "audio-sim" => format!(
                "App \"{}\" launched [Engine Sound Simulator]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ 🏎 Engine Sound Sim     🔊  │\n\
                 ├─────────────────────────────┤\n\
                 │  Hyper Muscle JDM Classic EV  │\n\
                 │                             │\n\
                 │   ▁▃▅▇ throttle RPM ▇▅▃▁   │\n\
                 ├─────────────────────────────┤\n\
                 │ Pick a model, rev the throttle│\n\
                 └─────────────────────────────┘\n\n\
                 Synthesized live with Web Audio — no audio files needed",
                name
            ),
            _ => format!(
                "App \"{}\" launched [Hello World]\n\n\
                 ┌─────────────────────────────┐\n\
                 │ Welcome to {}         │\n\
                 ├─────────────────────────────┤\n\
                 │                             │\n\
                 │    ✨ App is running ✨      │\n\
                 │                             │\n\
                 │    Version: 1.0.0           │\n\
                 │    Status: running          │\n\
                 │                             │\n\
                 └─────────────────────────────┘\n\n\
                 This app is ready to run on the configured platforms",
                name, name
            ),
        }
    }
}

/// Call the subscription generation service for a single-file HTML app.
async fn call_pro_html(
    config: &GenConfig,
    req: &GenerateRequest,
) -> Result<serde_json::Value, String> {
    let url = format!("{}/v1/generate-html", config.pro_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(150))
        .build()
        .map_err(|e| format!("生成服务客户端初始化失败: {e}"))?;
    let mut request = client.post(&url).json(&json!({
        "description": req.description.trim(),
        "template": req.template,
        "repair": 1,
        "standalone": req.standalone,
        "deploy_domain": req.deploy_domain,
        "deploy_database": req.deploy_database,
    }));
    if !config.pro_api_key.is_empty() {
        request = request.header("X-Api-Key", &config.pro_api_key);
    }
    let response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            "生成服务响应超时，请稍后重试".to_string()
        } else if e.is_connect() {
            "无法连接生成服务，请确认服务已启动".to_string()
        } else {
            format!("调用生成服务失败: {e}")
        }
    })?;
    let status = response.status();
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("生成服务响应解析失败: {e}"))?;
    if !status.is_success() || body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let msg = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("生成服务返回失败");
        return Err(msg.to_string());
    }
    Ok(body)
}

/// Call an OpenAI-compatible endpoint with the user's own key (standalone mode).
async fn call_openai_html(
    base_url: &str,
    api_key: &str,
    model: &str,
    req: &GenerateRequest,
) -> Result<serde_json::Value, String> {
    let base = if base_url.trim().is_empty() {
        "https://api.openai.com/v1"
    } else {
        base_url.trim()
    };
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let model = if model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        model.trim()
    };
    let system = r#"你是资深前端工程师。根据用户描述生成一个单文件、零依赖、可交互的 HTML 应用。
只输出一个 JSON 对象，不要解释、不要 markdown 围栏：
{"name":"应用名（≤12字）","summary":"一句话介绍","category":"tool","html":"<!DOCTYPE html>..."}
硬性要求：
1. 单文件，CSS 在 <style>，JS 在 <script>，不引用任何外部资源（SVG 命名空间除外）。
2. 数据用 localStorage 持久化，键名加应用前缀；不使用 sessionStorage / IndexedDB / Cookie。
3. 不使用 alert / confirm / prompt；反馈用页面内提示。
4. 不使用 fetch / XMLHttpRequest / WebSocket。
5. 移动端优先，viewport 自适应，按钮最小 44px。
6. 打开即用，有合理空状态，增删改查真实可用。"#;
    let body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": req.description.trim()}
        ],
        "temperature": 0.4
    });
    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(150))
        .build()
        .map_err(|e| format!("模型客户端初始化失败: {e}"))?
        .post(&url)
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "模型响应超时，请稍后重试".to_string()
            } else if e.is_connect() {
                "无法连接模型服务，请检查 Base URL".to_string()
            } else {
                format!("调用模型失败: {e}")
            }
        })?;
    let status = response.status();
    let payload: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("模型响应解析失败: {e}"))?;
    if !status.is_success() {
        let msg = payload
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("模型返回失败");
        return Err(msg.to_string());
    }
    let content = payload
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "模型没有返回内容".to_string())?;
    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let start = cleaned
        .find('{')
        .ok_or_else(|| "模型输出中没有 JSON".to_string())?;
    let end = cleaned
        .rfind('}')
        .ok_or_else(|| "模型输出中没有完整 JSON".to_string())?;
    let value: serde_json::Value = serde_json::from_str(&cleaned[start..=end])
        .map_err(|e| format!("模型 JSON 解析失败: {e}"))?;
    let html = value.get("html").and_then(|v| v.as_str()).unwrap_or_default();
    if !html.to_lowercase().contains("<!doctype html") {
        return Err("模型没有返回完整的 HTML 页面".into());
    }
    Ok(json!({
        "ok": true,
        "name": value.get("name").and_then(|v| v.as_str()).unwrap_or(""),
        "summary": value.get("summary").and_then(|v| v.as_str()).unwrap_or(""),
        "category": value.get("category").and_then(|v| v.as_str()).unwrap_or(""),
        "html": html,
    }))
}

/// Generate a web "experience" app: prefer the user's own model settings, then the
/// subscription service, and store the HTML on the app entry for the sandboxed iframe.
async fn generate_experience(
    state: &AppState,
    auth: &auth::AuthUser,
    req: &GenerateRequest,
) -> GenerateResponse {
    let description = req.description.trim();
    let config = GenConfig::from_env();

    let error_response = |msg: String| GenerateResponse {
        ok: false,
        source: String::new(),
        manifest: serde_json::Value::Null,
        project_dir: String::new(),
        build_result: None,
        error: Some(msg),
        app: None,
    };

    let user_ai = {
        let users = state.users.lock().await;
        users
            .iter()
            .find(|u| u.id == auth.id)
            .map(|u| (u.ai_api_key.clone(), u.ai_base_url.clone(), u.ai_model.clone()))
    };

    let body = match user_ai {
        Some((key, base, model)) if !key.trim().is_empty() => {
            match call_openai_html(&base, &key, &model, req).await {
                Ok(v) => v,
                Err(local_err) => {
                    if config.pro_url.trim().is_empty() {
                        return error_response(local_err);
                    }
                    match call_pro_html(&config, req).await {
                        Ok(v) => v,
                        Err(pro_err) => return error_response(format!("{local_err}；{pro_err}")),
                    }
                }
            }
        }
        _ => match call_pro_html(&config, req).await {
            Ok(v) => v,
            Err(e) => return error_response(e),
        },
    };

    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| truncate(description, 16));
    let summary = body
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    // Prefer the model's one-line summary as the app intro; the raw chat message is kept as
    // version/conversation history instead of being shown as the app description.
    let intro = if summary.trim().is_empty() {
        description.to_string()
    } else {
        summary.trim().to_string()
    };
    let html = match body.get("html").and_then(|v| v.as_str()) {
        Some(h) if !h.trim().is_empty() => h.to_string(),
        _ => return error_response("生成服务没有返回页面内容".into()),
    };

    let now = chrono_now();
    let app_id = {
        let market = state.market.lock().await;
        format!("web_{}", market_len(&market) + 1)
    };
    // Category: the model may return one; otherwise it is inferred from the app idea, so the
    // user never has to pick a template or category by hand.
    let category = {
        let from_model = body
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let explicit = req.category.trim().to_string();
        let candidate = if !explicit.is_empty() {
            explicit
        } else {
            from_model
        };
        if APP_CATEGORIES.iter().any(|(k, _)| *k == candidate) {
            candidate
        } else {
            infer_category(description, &name)
        }
    };
    let standalone = req.standalone;
    let deploy_domain = req.deploy_domain.trim().to_string();
    // A standalone app with a domain is served from the user's own server; without one it stays
    // a hosted preview so it can still be tried before deployment.
    let external = standalone && !deploy_domain.is_empty();
    let app_entry = MarketApp {
        id: app_id.clone(),
        name,
        description: intro,
        tags: {
            let mut tags = vec!["AI 生成".into(), "体验版".into()];
            if standalone {
                tags.push("独立应用".into());
            }
            tags
        },
        // The web-experience generator targets plain browsers only.
        platforms: vec!["universal".into()],
        capabilities: Vec::new(),
        cloud_keys: Vec::new(),
        template: "web-experience".into(),
        source: String::new(),
        created_at: now,
        version: "1.0.0".into(),
        owner: auth.id.clone(),
        visibility: "private".into(),
        status: "draft".into(),
        launches: 0,
        report: String::new(),
        review_note: String::new(),
        wasm: None,
        html: Some(html),
        tier: "open".into(),
        category,
        share: "private".into(),
        net: if external {
            "online".into()
        } else {
            "local".into()
        },
        kind: if external { "web".into() } else { "app".into() },
        hide_branding: false,
        deployment: if external {
            "external".into()
        } else {
            "hosted".into()
        },
        external_url: if external {
            deploy_domain.clone()
        } else {
            String::new()
        },
        org: auth.ctx.clone(),
        pending_version: String::new(),
        pending_source: String::new(),
        pending_description: String::new(),
        pending_template: String::new(),
        pending_created_at: String::new(),
        pending_html: None,
        pending_wasm: None,
        pending_prompt: String::new(),
    };

    {
        let mut market = state.market.lock().await;
        market.push(app_entry.clone());
    }
    {
        let mut users = state.users.lock().await;
        if let Some(u) = users.iter_mut().find(|u| u.id == auth.id) {
            u.apps_generated += 1;
        }
    }
    state.db.save_app(&app_entry).await;
    record_version_ex(
        state,
        &app_entry.id,
        &app_entry.version,
        &app_entry.source,
        app_entry.html.as_deref(),
        app_entry.wasm.as_deref(),
        &manifest_for(&app_entry, &app_entry.version),
        "初始版本",
        description,
    )
    .await;
    {
        let users = state.users.lock().await;
        if let Some(u) = users.iter().find(|u| u.id == auth.id) {
            state.db.save_user(u).await;
        }
    }
    state.telemetry.report(
        "app_generate",
        json!({ "template": "web-experience", "update": false }),
    );

    GenerateResponse {
        ok: true,
        source: String::new(),
        manifest: json!({ "name": app_entry.name, "summary": summary }),
        project_dir: String::new(),
        build_result: Some("web-experience".into()),
        error: None,
        app: Some(app_entry),
    }
}

/// Generate an app project (new or update). Requires login.
/// Generation job states that count as "in progress" (used to block duplicate requests).
const JOB_ACTIVE: [&str; 2] = ["pending", "generating"];

/// Content-policy keywords: (substring, user-facing label). Kept deliberately narrow so normal
/// app ideas are not blocked; a hit stops generation and tells the user which rule applied.
const BLOCKED_TERMS: &[(&str, &str)] = &[
    ("色情", "成人内容"),
    ("裸聊", "成人内容"),
    ("约炮", "成人内容"),
    ("赌博", "赌博"),
    ("博彩", "赌博"),
    ("下注", "赌博"),
    ("毒品", "违禁品"),
    ("冰毒", "违禁品"),
    ("枪支", "违禁品"),
    ("诈骗", "欺诈"),
    ("洗钱", "金融违法"),
    ("跑分", "金融违法"),
    ("木马", "恶意软件"),
    ("勒索", "恶意软件"),
    ("盗号", "恶意软件"),
    ("外挂", "作弊工具"),
    ("破解", "侵权或破解"),
    ("盗版", "侵权或破解"),
    ("假证", "伪造证件"),
    ("假身份证", "伪造证件"),
    ("翻墙", "网络合规"),
];

fn compliance_label(description: &str) -> Option<&'static str> {
    let lower = description.to_lowercase();
    BLOCKED_TERMS
        .iter()
        .find(|(needle, _)| lower.contains(needle))
        .map(|(_, label)| *label)
}

/// Every policy term found in a piece of text (empty = clean).
fn scan_terms(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    BLOCKED_TERMS
        .iter()
        .filter(|(needle, _)| lower.contains(needle))
        .map(|(needle, _)| (*needle).to_string())
        .collect()
}

/// Record an early-warning row when a user message / app description trips the policy list.
///
/// Generation may already be rejected by [`compliance_label`]; this keeps the evidence (who wrote
/// what, which terms) visible to admins instead of only telling the user "not supported".
async fn record_content_alert(
    state: &AppState,
    source: &str,
    ref_id: &str,
    user_id: &str,
    text: &str,
) {
    let terms = scan_terms(text);
    if terms.is_empty() {
        return;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let alert = ContentAlert {
        id: format!("alert_{nanos}"),
        source: source.to_string(),
        ref_id: ref_id.to_string(),
        user_id: user_id.to_string(),
        text: text.chars().take(2000).collect(),
        terms: terms.join(","),
        status: "open".to_string(),
        created_at: chrono_now(),
    };
    state.db.save_content_alert(&alert).await;
}

/// Pick a category from the description / generated name when the model does not return one.
fn infer_category(description: &str, name: &str) -> String {
    let text = format!("{description}{name}").to_lowercase();
    let rules: &[(&str, &[&str])] = &[
        (
            "game",
            &["游戏", "闯关", "消除", "迷宫", "答题", "puzzle", "game"],
        ),
        (
            "entertainment",
            &[
                "电影", "影视", "音乐", "播放", "番剧", "小说", "movie", "music",
            ],
        ),
        (
            "office",
            &[
                "办公", "文档", "表格", "会议", "项目", "待办", "笔记", "todo", "kanban",
            ],
        ),
        (
            "life",
            &[
                "记账", "账本", "喝水", "体重", "睡眠", "运动", "健身", "健康", "番茄", "习惯",
                "阅读", "打卡",
            ],
        ),
        (
            "family",
            &["儿童", "宝宝", "亲子", "家庭", "学习", "单词", "kid"],
        ),
        (
            "industry",
            &["库存", "工单", "设备", "巡检", "生产", "报表", "sql"],
        ),
    ];
    for (category, keys) in rules {
        if keys.iter().any(|k| text.contains(k)) {
            return (*category).to_string();
        }
    }
    "tool".to_string()
}

/// Update one job's status/message and persist it. Returns the updated job.
async fn set_job_status(
    state: &AppState,
    job_id: &str,
    status: &str,
    message: &str,
) -> Option<GenJob> {
    let updated = {
        let mut jobs = state.jobs.lock().await;
        jobs.iter_mut().find(|j| j.id == job_id).map(|j| {
            j.status = status.to_string();
            j.message = message.to_string();
            j.updated_at = now_secs();
            j.clone()
        })
    };
    if let Some(job) = &updated {
        state.db.save_job(job).await;
    }
    updated
}

/// Update a running job's stage / percentage / ETA (never moves the bar backwards).
async fn set_job_progress(
    state: &AppState,
    job_id: &str,
    status: &str,
    stage: &str,
    percent: u8,
    eta_seconds: u32,
) {
    let updated = {
        let mut jobs = state.jobs.lock().await;
        jobs.iter_mut().find(|j| j.id == job_id).map(|j| {
            j.status = status.to_string();
            j.stage = stage.to_string();
            j.percent = j.percent.max(percent.min(99));
            j.eta_seconds = eta_seconds;
            j.updated_at = now_secs();
            j.clone()
        })
    };
    if let Some(job) = &updated {
        state.db.save_job(job).await;
    }
}

/// Run a generation job in the background and record the outcome on the job.
async fn run_generation_job(
    state: Arc<AppState>,
    job_id: String,
    auth: auth::AuthUser,
    req: GenerateRequest,
) {
    use std::sync::atomic::Ordering;

    let estimate = GEN_ESTIMATE_SECS.load(Ordering::Relaxed).max(10) as f64;
    let started = std::time::Instant::now();
    set_job_progress(
        &state,
        &job_id,
        "generating",
        "generating_code",
        8,
        estimate as u32,
    )
    .await;

    // The generator is one long request; advance the bar while it runs so the card shows
    // real motion plus an ETA instead of a static "generating…".
    let mut fut = Box::pin(generate_sync(&state, &auth, &req));
    let result = loop {
        tokio::select! {
            result = &mut fut => break result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(1000)) => {
                let elapsed = started.elapsed().as_secs_f64();
                let ratio = (elapsed / estimate).min(0.95);
                let percent = (8.0 + ratio * 74.0) as u8;
                let remain = (estimate - elapsed).max(3.0) as u32;
                set_job_progress(&state, &job_id, "generating", "generating_code", percent, remain).await;
            }
        }
    };

    // Observed duration feeds the next job's estimate (rolling average).
    let observed = started.elapsed().as_secs().max(1) as u32;
    let prev = GEN_ESTIMATE_SECS.load(Ordering::Relaxed);
    GEN_ESTIMATE_SECS.store((prev * 3 + observed) / 4, Ordering::Relaxed);

    // The user may have stopped (or deleted) the job while it was running: drop the artifact.
    let canceled = {
        let jobs = state.jobs.lock().await;
        match jobs.iter().find(|j| j.id == job_id) {
            Some(j) => j.status == "canceled" || j.status == "deleted",
            None => true,
        }
    };
    if canceled {
        if let Some(app) = result.app {
            state.market.lock().await.retain(|a| a.id != app.id);
            state.db.delete_app(&app.id).await;
        }
        return;
    }

    match (result.ok, result.app) {
        (true, Some(app)) => {
            set_job_progress(&state, &job_id, "generating", "deploying", 96, 2).await;
            let updated = {
                let mut jobs = state.jobs.lock().await;
                jobs.iter_mut().find(|j| j.id == job_id).map(|j| {
                    j.status = "completed".to_string();
                    j.message.clear();
                    j.category = app.category.clone();
                    j.app_id = app.id.clone();
                    j.stage = "done".to_string();
                    j.percent = 100;
                    j.eta_seconds = 0;
                    j.updated_at = now_secs();
                    j.clone()
                })
            };
            if let Some(job) = &updated {
                state.db.save_job(job).await;
            }
        }
        _ => {
            let message = result
                .error
                .unwrap_or_else(|| "生成失败，请稍后重试".to_string());
            set_job_status(&state, &job_id, "failed", &message).await;
        }
    }
}

/// Create a generation job and run it in the background (one active job per user).
async fn generate(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<GenerateRequest>,
) -> Json<serde_json::Value> {
    if let Err(e) = license::gate(&state.data_dir) {
        return Json(json!({ "ok": false, "error": e }));
    }
    {
        let jobs = state.jobs.lock().await;
        if let Some(active) = jobs
            .iter()
            .find(|j| j.user_id == auth.id && JOB_ACTIVE.contains(&j.status.as_str()))
        {
            return Json(json!({ "ok": false, "error": "job_in_progress", "job": active }));
        }
    }

    // Personal free tier: app slots / storage / database limits.
    if let Err(msg) = quota_block(&state, &auth.id, 0).await {
        let usage = user_usage(&state, &auth.id).await;
        return Json(json!({
            "ok": false, "error": "quota_exceeded", "message": msg, "usage": usage
        }));
    }

    let description = req.description.trim().to_string();
    let now = now_secs();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut job = GenJob {
        id: format!("job_{nanos}"),
        user_id: auth.id.clone(),
        description: description.clone(),
        status: "pending".to_string(),
        message: String::new(),
        category: String::new(),
        app_id: String::new(),
        created_at: now.clone(),
        updated_at: now,
        stage: "queued".to_string(),
        percent: 0,
        eta_seconds: 0,
    };

    if description.chars().count() < 6 {
        job.status = "needs_detail".to_string();
        job.message = "描述太简短，请补充主要功能、使用场景和界面样式".to_string();
    } else if let Some(label) = compliance_label(&description) {
        job.status = "rejected".to_string();
        job.message = format!("描述包含平台不支持的内容（{label}），请修改后重新提交");
    }

    {
        let mut jobs = state.jobs.lock().await;
        jobs.push(job.clone());
        // Keep only the newest 50 jobs per user.
        let mut mine: Vec<usize> = jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.user_id == auth.id)
            .map(|(i, _)| i)
            .collect();
        if mine.len() > 50 {
            let drop_n = mine.len() - 50;
            mine.sort_by_key(|i| jobs[*i].created_at.clone());
            let stale: Vec<usize> = mine.into_iter().take(drop_n).collect();
            let mut keep = Vec::with_capacity(jobs.len() - stale.len());
            for (i, j) in jobs.iter().enumerate() {
                if !stale.contains(&i) {
                    keep.push(j.clone());
                }
            }
            *jobs = keep;
        }
    }
    state.db.save_job(&job).await;
    // Early warning for admins: the raw message is kept even when generation is rejected.
    record_content_alert(&state, "generation", &job.id, &auth.id, &job.description).await;

    if job.status == "pending" {
        let state2 = state.clone();
        let job_id = job.id.clone();
        let auth2 = auth::AuthUser {
            id: auth.id.clone(),
            role: auth.role.clone(),
            ctx: auth.ctx.clone(),
        };
        let req2 = req.clone();
        tokio::spawn(async move {
            run_generation_job(state2, job_id, auth2, req2).await;
        });
    }

    Json(json!({ "ok": true, "job": job }))
}

/// Generation jobs of the signed-in user, newest first.
async fn list_jobs(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let jobs = {
        let all = state.jobs.lock().await;
        let mut mine: Vec<GenJob> = all
            .iter()
            .filter(|j| j.user_id == auth.id)
            .cloned()
            .collect();
        mine.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        mine
    };
    Json(json!({ "ok": true, "jobs": jobs }))
}

#[derive(Deserialize)]
struct JobIdRequest {
    id: String,
}

#[derive(Deserialize)]
struct JobRetryRequest {
    id: String,
    #[serde(default)]
    description: String,
}

/// Stop a queued / running job. The runner discards its result if it already finished.
async fn cancel_job(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<JobIdRequest>,
) -> Json<serde_json::Value> {
    let updated = {
        let mut jobs = state.jobs.lock().await;
        jobs.iter_mut()
            .find(|j| {
                j.id == req.id && j.user_id == auth.id && JOB_ACTIVE.contains(&j.status.as_str())
            })
            .map(|j| {
                j.status = "canceled".to_string();
                j.message = "已停止生成".to_string();
                j.updated_at = now_secs();
                j.clone()
            })
    };
    match updated {
        Some(job) => {
            state.db.save_job(&job).await;
            Json(json!({ "ok": true, "job": job }))
        }
        None => Json(json!({ "ok": false, "error": "job_not_running" })),
    }
}

/// Delete a job record (kept as `deleted` so the list can show what happened).
async fn delete_job(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<JobIdRequest>,
) -> Json<serde_json::Value> {
    let updated = {
        let mut jobs = state.jobs.lock().await;
        jobs.iter_mut()
            .find(|j| j.id == req.id && j.user_id == auth.id)
            .map(|j| {
                j.status = "deleted".to_string();
                j.message = "已删除".to_string();
                j.updated_at = now_secs();
                j.clone()
            })
    };
    match updated {
        Some(job) => {
            state.db.save_job(&job).await;
            Json(json!({ "ok": true, "job": job }))
        }
        None => Json(json!({ "ok": false, "error": "job_not_found" })),
    }
}

/// Edit the description of a stopped / rejected / incomplete job and run it again.
async fn retry_job(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<JobRetryRequest>,
) -> Json<serde_json::Value> {
    let description = req.description.trim().to_string();
    if description.chars().count() < 6 {
        return Json(json!({ "ok": false, "error": "needs_detail" }));
    }
    if let Some(label) = compliance_label(&description) {
        record_content_alert(&state, "generation", &req.id, &auth.id, &description).await;
        return Json(json!({
            "ok": false,
            "error": "rejected",
            "message": format!("描述包含平台不支持的内容（{label}），请修改后重新提交"),
        }));
    }

    let retryable = ["needs_detail", "rejected", "failed", "canceled"];
    let updated = {
        let mut jobs = state.jobs.lock().await;
        jobs.iter_mut()
            .find(|j| {
                j.id == req.id && j.user_id == auth.id && retryable.contains(&j.status.as_str())
            })
            .map(|j| {
                j.description = description.clone();
                j.status = "pending".to_string();
                j.message.clear();
                j.category.clear();
                j.app_id.clear();
                j.updated_at = now_secs();
                j.clone()
            })
    };
    let Some(job) = updated else {
        return Json(json!({ "ok": false, "error": "job_not_retryable" }));
    };
    state.db.save_job(&job).await;

    let state2 = state.clone();
    let job_id = job.id.clone();
    let auth2 = auth::AuthUser {
        id: auth.id.clone(),
        role: auth.role.clone(),
        ctx: auth.ctx.clone(),
    };
    tokio::spawn(async move {
        let req = GenerateRequest {
            description,
            template: String::new(),
            build: false,
            mode: "new".to_string(),
            target_id: String::new(),
            category: String::new(),
            share: "private".to_string(),
            experience: true,
            standalone: false,
            deploy_domain: String::new(),
            deploy_database: String::new(),
        };
        run_generation_job(state2, job_id, auth2, req).await;
    });

    Json(json!({ "ok": true, "job": job }))
}

// ---- quota / usage / versions / external apps / chat ----

/// Personal free tier: number of hosted (non-public) apps.
const FREE_APP_LIMIT: u64 = 3;
/// Personal free tier: total storage of hosted apps (html + source).
const FREE_DISK_LIMIT: u64 = 20 * 1024 * 1024;
/// Personal free tier: total cloud app data.
const FREE_DB_LIMIT: u64 = 2 * 1024 * 1024;
/// Ad-unlocked slots are capped so the free tier cannot be farmed indefinitely.
const MAX_AD_BONUS: u64 = 5;

/// Account usage, surfaced in the create page and the account settings.
#[derive(Serialize)]
struct Usage {
    plan: String,
    apps_used: u64,
    /// 0 = unlimited.
    apps_limit: u64,
    disk_used: u64,
    disk_limit: u64,
    db_used: u64,
    db_limit: u64,
    /// Deployment points for public apps (1 point per MB of storage + database).
    points: u64,
    ad_bonus: u64,
}

fn app_disk_bytes(app: &MarketApp) -> u64 {
    let html = app.html.as_ref().map(|h| h.len()).unwrap_or(0);
    (html + app.source.len()) as u64
}

/// Resolve the share scope: `private` always, `public` always, `org` only inside an org context.
fn resolve_share(raw: &str, ctx: &str) -> &'static str {
    match raw.trim() {
        "public" => "public",
        "org" if !ctx.is_empty() => "org",
        _ => "private",
    }
}

async fn user_usage(state: &AppState, user_id: &str) -> Usage {
    let market = state.market.lock().await.clone();
    let mut apps_used = 0u64;
    let mut disk_used = 0u64;
    let mut public_bytes = 0u64;
    for app in market.iter().filter(|a| a.owner == user_id) {
        let bytes = app_disk_bytes(app);
        if app.share == "public" && app.status == "published" {
            // Only fully published public apps are billed by deployment points.
            public_bytes += bytes;
        } else {
            // Draft / reviewing / private / org apps still occupy a personal app slot.
            apps_used += 1;
            disk_used += bytes;
        }
    }
    let db_used = state.db.app_data_bytes(user_id).await;
    let (plan, ad_bonus) = {
        let users = state.users.lock().await;
        users
            .iter()
            .find(|u| u.id == user_id)
            .map(|u| (u.plan.clone(), u.ad_bonus))
            .unwrap_or_else(|| ("free".to_string(), 0))
    };
    let paid = plan != "free";
    let points = (public_bytes + db_used).div_ceil(1024 * 1024);
    Usage {
        plan,
        apps_used,
        apps_limit: if paid { 0 } else { FREE_APP_LIMIT + ad_bonus },
        disk_used,
        disk_limit: if paid { 0 } else { FREE_DISK_LIMIT },
        db_used,
        db_limit: if paid { 0 } else { FREE_DB_LIMIT },
        points,
        ad_bonus,
    }
}

/// Check the personal free tier before creating one more hosted app.
async fn quota_block(state: &AppState, user_id: &str, add_bytes: u64) -> Result<(), String> {
    let usage = user_usage(state, user_id).await;
    if usage.plan != "free" {
        return Ok(());
    }
    if usage.apps_limit > 0 && usage.apps_used >= usage.apps_limit {
        return Err(format!(
            "个人版免费应用已达上限（{} 个），可看广告 +1 个名额或升级",
            usage.apps_limit
        ));
    }
    if usage.disk_limit > 0 && usage.disk_used + add_bytes > usage.disk_limit {
        return Err("个人版磁盘空间不足（上限 20MB），请删除部分应用或升级".to_string());
    }
    if usage.db_limit > 0 && usage.db_used > usage.db_limit {
        return Err("个人版数据库用量超出上限（2MB），请清理应用数据或升级".to_string());
    }
    Ok(())
}

/// Account usage (requires login).
async fn account_usage(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let usage = user_usage(&state, &auth.id).await;
    Json(json!({ "ok": true, "usage": usage }))
}

/// Watch-an-ad reward: one extra app slot (free plan, capped).
async fn claim_ad_bonus(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let updated = {
        let mut users = state.users.lock().await;
        users.iter_mut().find(|u| u.id == auth.id).and_then(|u| {
            if u.plan != "free" || u.ad_bonus >= MAX_AD_BONUS {
                return None;
            }
            u.ad_bonus += 1;
            Some(u.clone())
        })
    };
    match updated {
        Some(user) => {
            state.db.save_user(&user).await;
            let usage = user_usage(&state, &auth.id).await;
            Json(json!({ "ok": true, "usage": usage }))
        }
        None => Json(json!({ "ok": false, "error": "ad_bonus_limit" })),
    }
}

/// Append a version snapshot for an app.
async fn record_version(state: &AppState, app: &MarketApp, changelog: &str) {
    record_version_ex(
        state,
        &app.id,
        &app.version,
        &app.source,
        app.html.as_deref(),
        app.wasm.as_deref(),
        &manifest_for(app, &app.version),
        changelog,
        "",
    )
    .await;
}

/// Append a version snapshot with an explicit user message (conversation context).
async fn record_version_ex(
    state: &AppState,
    app_id: &str,
    version: &str,
    source: &str,
    html: Option<&str>,
    wasm: Option<&str>,
    manifest: &str,
    changelog: &str,
    prompt: &str,
) {
    state
        .db
        .save_version(&AppVersion {
            app_id: app_id.to_string(),
            version: version.to_string(),
            html: html.map(|s| s.to_string()),
            source: source.to_string(),
            wasm: wasm.map(|s| s.to_string()),
            manifest: manifest.to_string(),
            changelog: changelog.to_string(),
            created_at: now_secs(),
            prompt: prompt.to_string(),
        })
        .await;
}

/// Minimal `aiapp.json` snapshot for a version (enough to re-open/export the app).
fn manifest_for(app: &MarketApp, version: &str) -> String {
    serde_json::json!({
        "id": app.id,
        "name": app.name,
        "version": version,
        "platforms": app.platforms,
        "capabilities": app.capabilities,
        "template": app.template,
        "kind": app.kind,
    })
    .to_string()
}

/// Drop a staged update that was rejected (or made irrelevant by an unpublish).
fn clear_pending_update(app: &mut MarketApp) {
    app.pending_version.clear();
    app.pending_source.clear();
    app.pending_description.clear();
    app.pending_template.clear();
    app.pending_created_at.clear();
    app.pending_html = None;
    app.pending_wasm = None;
    app.pending_prompt.clear();
}

/// Make a staged update live (called when an admin approves it).
fn promote_pending_update(app: &mut MarketApp) -> bool {
    if app.pending_version.is_empty() {
        return false;
    }
    app.version = app.pending_version.clone();
    app.source = app.pending_source.clone();
    app.description = app.pending_description.clone();
    app.template = app.pending_template.clone();
    app.created_at = app.pending_created_at.clone();
    app.html = app.pending_html.clone();
    app.wasm = app.pending_wasm.clone();
    clear_pending_update(app);
    true
}

#[derive(Serialize)]
struct VersionInfo {
    version: String,
    changelog: String,
    created_at: String,
    bytes: u64,
    /// User message to the AI that produced this version.
    #[serde(default)]
    prompt: String,
    /// Coarse content change against the previous snapshot (owner / admin only).
    #[serde(default)]
    change: String,
}

/// Coarse diff summary between two snapshots: how many characters changed and where.
fn change_summary(current: &str, previous: &str) -> String {
    if previous.is_empty() {
        return "初始版本".into();
    }
    if current == previous {
        return "内容无变化".into();
    }
    let a: Vec<char> = previous.chars().collect();
    let b: Vec<char> = current.chars().collect();
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len().saturating_sub(prefix)
        && suffix < b.len().saturating_sub(prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let added = b.len().saturating_sub(prefix + suffix);
    let removed = a.len().saturating_sub(prefix + suffix);
    let start = prefix.saturating_sub(30);
    let end = (prefix + added + 30).min(b.len());
    let snippet: String = b[start..end]
        .iter()
        .collect::<String>()
        .replace(['\n', '\r', '\t'], " ")
        .chars()
        .take(160)
        .collect();
    format!("+{} / -{} 字符；变更处：{}…", added, removed, snippet)
}

/// Version history (owner or anyone allowed to open the app).
/// GET /api/app/:id/versions/:version/export — full snapshot (source + wasm + manifest + html).
async fn export_version(
    State(state): State<Arc<AppState>>,
    auth: auth::OptionalAuth,
    Path((id, version)): Path<(String, String)>,
) -> Json<serde_json::Value> {
    let allowed = {
        let market = state.market.lock().await;
        market.iter().find(|a| a.id == id).map(|a| {
            let is_owner = auth
                .0
                .as_ref()
                .map(|u| a.owner == u.id && a.org == u.ctx)
                .unwrap_or(false);
            let is_admin = auth.0.as_ref().map(|u| u.role == "admin").unwrap_or(false);
            is_owner || is_admin || a.share == "public"
        }).unwrap_or(false)
    };
    if !allowed {
        return Json(json!({ "ok": false, "error": "no_access" }));
    }
    let Some(v) = state.db.get_version(&id, &version).await else {
        return Json(json!({ "ok": false, "error": "version_not_found" }));
    };
    Json(json!({
        "ok": true,
        "app_id": v.app_id,
        "version": v.version,
        "source": v.source,
        "html": v.html,
        "wasm": v.wasm,
        "manifest": v.manifest,
        "changelog": v.changelog,
        "created_at": v.created_at,
        "prompt": v.prompt,
    }))
}

async fn list_app_versions(
    State(state): State<Arc<AppState>>,
    auth: auth::OptionalAuth,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    let (allowed, can_see_prompt) = {
        let market = state.market.lock().await;
        match market.iter().find(|a| a.id == id) {
            Some(a) => {
                let is_owner = auth
                    .0
                    .as_ref()
                    .map(|u| a.owner == u.id && a.org == u.ctx)
                    .unwrap_or(false);
                let is_admin = auth.0.as_ref().map(|u| u.role == "admin").unwrap_or(false);
                (
                    is_owner || is_admin || a.share == "public",
                    is_owner || is_admin,
                )
            }
            None => (false, false),
        }
    };
    if !allowed {
        return Json(json!({ "ok": false, "error": "no_access" }));
    }
    // Older snapshots have no stored prompt: fall back to the app's latest user message so the
    // version dialog still shows the conversation, but only for the owner / admins.
    let fallback_prompt = if can_see_prompt {
        let jobs = state.jobs.lock().await;
        jobs.iter()
            .filter(|j| j.app_id == id)
            .max_by_key(|j| j.created_at.clone())
            .map(|j| j.description.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let rows = state.db.load_versions(&id).await;
    let mut versions: Vec<VersionInfo> = Vec::with_capacity(rows.len());
    for (i, v) in rows.iter().enumerate() {
        let prompt = if !can_see_prompt {
            String::new()
        } else if v.prompt.trim().is_empty() {
            fallback_prompt.clone()
        } else {
            v.prompt.clone()
        };
        let change = if !can_see_prompt {
            String::new()
        } else {
            let current = v.html.clone().unwrap_or_else(|| v.source.clone());
            let previous = rows
                .get(i + 1)
                .map(|p| p.html.clone().unwrap_or_else(|| p.source.clone()))
                .unwrap_or_default();
            change_summary(&current, &previous)
        };
        versions.push(VersionInfo {
            bytes: v.html.as_ref().map(|h| h.len()).unwrap_or(0) as u64 + v.source.len() as u64,
            version: v.version.clone(),
            changelog: v.changelog.clone(),
            created_at: v.created_at.clone(),
            prompt,
            change,
        });
    }
    Json(json!({ "ok": true, "versions": versions }))
}

#[derive(Deserialize)]
struct RollbackRequest {
    version: String,
}

/// Roll an app back to one stored version (owner only). The rollback itself is a new version.
async fn rollback_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Path(id): Path<String>,
    Json(req): Json<RollbackRequest>,
) -> Json<serde_json::Value> {
    let Some(snapshot) = state.db.get_version(&id, &req.version).await else {
        return Json(json!({ "ok": false, "error": "version_not_found" }));
    };
    let updated = {
        let mut market = state.market.lock().await;
        match market
            .iter_mut()
            .find(|a| a.id == id && a.owner == auth.id && a.org == auth.ctx)
        {
            Some(app) => {
                if app.status == "published" {
                    // Published apps keep serving their current version; the rollback is staged
                    // as a new version and goes live after review.
                    let next = if app.pending_version.is_empty() {
                        bump_version(&app.version)
                    } else {
                        bump_version(&app.pending_version)
                    };
                    app.pending_version = next;
                    app.pending_source = snapshot.source.clone();
                    app.pending_description = app.description.clone();
                    app.pending_template = app.template.clone();
                    app.pending_created_at = now_secs();
                    app.pending_html = snapshot.html.clone();
                    app.pending_wasm = snapshot.wasm.clone();
                    app.pending_prompt = format!("回滚到 v{}", req.version);
                    app.review_note = "回滚版本等待审核".into();
                } else {
                    app.html = snapshot.html.clone();
                    app.source = snapshot.source.clone();
                    app.wasm = snapshot.wasm.clone();
                    app.version = bump_version(&app.version);
                    app.created_at = now_secs();
                    app.review_note.clear();
                    clear_pending_update(app);
                }
                Some(app.clone())
            }
            None => None,
        }
    };
    match updated {
        Some(app) => {
            state.db.save_app(&app).await;
            if !app.pending_version.is_empty() {
                record_version_ex(
                    &state,
                    &app.id,
                    &app.pending_version,
                    &app.pending_source,
                    app.pending_html.as_deref(),
                    app.pending_wasm.as_deref(),
                    &manifest_for(&app, &app.pending_version),
                    &format!("回滚到 v{}（待审核）", req.version),
                    &app.pending_prompt,
                )
                .await;
            } else {
                record_version_ex(
                    &state,
                    &app.id,
                    &app.version,
                    &app.source,
                    app.html.as_deref(),
                    app.wasm.as_deref(),
                    &manifest_for(&app, &app.version),
                    &format!("回滚到 v{}", req.version),
                    "",
                )
                .await;
            }
            Json(json!({ "ok": true, "app": app }))
        }
        None => Json(json!({ "ok": false, "error": "not_found_or_not_owner" })),
    }
}

#[derive(Deserialize)]
struct ExternalAppRequest {
    name: String,
    #[serde(default)]
    description: String,
    /// Entry URL on the user's own server (http/https).
    url: String,
    #[serde(default)]
    platforms: Vec<String>,
    #[serde(default)]
    category: String,
    #[serde(default)]
    share: String,
}

/// Register an "external" app: own server + domain + database, opened in an isolated iframe.
async fn create_external_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<ExternalAppRequest>,
) -> Json<serde_json::Value> {
    let name = req.name.trim().to_string();
    let url = req.url.trim().to_string();
    if name.is_empty() {
        return Json(json!({ "ok": false, "error": "name_required" }));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Json(json!({ "ok": false, "error": "invalid_url" }));
    }
    if let Err(msg) = quota_block(&state, &auth.id, 0).await {
        let usage = user_usage(&state, &auth.id).await;
        return Json(json!({
            "ok": false, "error": "quota_exceeded", "message": msg, "usage": usage
        }));
    }
    let share = resolve_share(&req.share, &auth.ctx);
    let category = if APP_CATEGORIES
        .iter()
        .any(|(k, _)| *k == req.category.trim())
    {
        req.category.trim().to_string()
    } else {
        infer_category(&req.description, &name)
    };
    let app = {
        let mut market = state.market.lock().await;
        let app = MarketApp {
            id: format!("ext_{}", market_len(&market) + 1),
            name,
            description: req.description.trim().to_string(),
            tags: vec!["独立应用".into()],
            platforms: platforms_or_universal(&req.platforms),
            capabilities: Vec::new(),
            cloud_keys: Vec::new(),
            template: "external".into(),
            source: String::new(),
            created_at: now_secs(),
            version: "1.0.0".into(),
            owner: auth.id.clone(),
            visibility: if share == "public" {
                "public".into()
            } else {
                "private".into()
            },
            status: if share == "public" {
                "published".into()
            } else {
                "draft".into()
            },
            launches: 0,
            report: String::new(),
            review_note: if share == "public" {
                "独立应用（自有服务器）".into()
            } else {
                String::new()
            },
            wasm: None,
            html: None,
            tier: "open".into(),
            category,
            share: share.into(),
            net: "online".into(),
            kind: "web".into(),
            hide_branding: false,
            deployment: "external".into(),
            external_url: url,
            org: auth.ctx.clone(),
            pending_version: String::new(),
            pending_source: String::new(),
            pending_description: String::new(),
            pending_template: String::new(),
            pending_created_at: String::new(),
            pending_html: None,
            pending_wasm: None,
            pending_prompt: String::new(),
        };
        market.push(app.clone());
        app
    };
    state.db.save_app(&app).await;
    record_content_alert(
        &state,
        "external",
        &app.id,
        &auth.id,
        &format!("{} {}", app.name, app.description),
    )
    .await;
    Json(json!({ "ok": true, "app": app }))
}

#[derive(Deserialize, Serialize, Clone)]
struct ChatTurn {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatRequest {
    message: String,
    #[serde(default)]
    history: Vec<ChatTurn>,
    /// Native capabilities reported by the client (camera / location / ...).
    #[serde(default)]
    capabilities: Vec<String>,
}

/// Map client capabilities to the skills the client can enable automatically.
fn detect_skills(capabilities: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for cap in capabilities {
        let skill = match cap.as_str() {
            "camera" => "scan",
            "location" => "location",
            "notification" => "reminder",
            "microphone" => "voice",
            "bluetooth" => "device",
            "vehicle" => "vehicle",
            "storage" => "storage",
            _ => continue,
        };
        if !out.iter().any(|s| s == skill) {
            out.push(skill.to_string());
        }
    }
    out
}

/// General chat: ask the AI, and let it propose opening one of the user's apps.
async fn chat(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<ChatRequest>,
) -> Json<serde_json::Value> {
    let message = req.message.trim().to_string();
    if message.is_empty() {
        return Json(json!({ "ok": false, "error": "message_required" }));
    }
    // Chat messages are user messages too: keep policy hits for the admin early-warning list.
    record_content_alert(&state, "chat", &auth.id, &auth.id, &message).await;
    let skills = detect_skills(&req.capabilities);

    // Available apps: created by me + favorited (id / name / description only).
    let market = state.market.lock().await.clone();
    let favorites = state.db.load_favorites(&auth.id, &auth.ctx).await;
    let mut apps: Vec<&MarketApp> = market
        .iter()
        .filter(|a| a.owner == auth.id && a.org == auth.ctx)
        .collect();
    for id in &favorites {
        if let Some(app) = market
            .iter()
            .find(|a| &a.id == id && a.owner != auth.id && visible_to(a, &auth.id, &auth.ctx))
        {
            apps.push(app);
        }
    }
    let app_lines: Vec<String> = apps
        .iter()
        .take(30)
        .map(|a| format!("- {}（{}）：{}", a.name, a.id, a.description))
        .collect();
    let app_block = if app_lines.is_empty() {
        "（用户还没有可用应用）".to_string()
    } else {
        app_lines.join("\n")
    };

    let system = format!(
        "你是 aiapp 应用助手，只做两件事：\n\
         1) 用中文简短回答与用户应用相关的问题（不超过 80 字）；\n\
         2) 把用户的意图落到下面某个应用上。\n\
         不要自我介绍，不要列举编程/安全等无关能力，不要输出 Markdown。\n\n\
         用户的应用：\n{app_block}\n\n\
         客户端能力（已自动启用对应技能）：{skills:?}\n\n\
         只输出严格 JSON，禁止代码围栏：\n\
         {{\"reply\": \"给用户的回答\", \"action\": {{\"type\": \"open_app\", \"app_id\": \"应用id\"}} 或 null}}\n\
         用户想打开/使用某个应用时，选择最匹配的应用填入 app_id；没有合适应用时 action 为 null，并建议去“创建应用”生成。"
    );

    let config = GenConfig::from_env();
    let url = format!("{}/v1/chat", config.pro_url.trim_end_matches('/'));
    let mut messages: Vec<serde_json::Value> = req
        .history
        .iter()
        .take(12)
        .map(|t| json!({ "role": t.role, "content": t.content }))
        .collect();
    messages.push(json!({ "role": "user", "content": message }));

    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Json(json!({ "ok": false, "error": format!("客户端初始化失败: {e}") })),
    };
    let mut request = client
        .post(&url)
        .json(&json!({ "system": system, "messages": messages }));
    if !config.pro_api_key.is_empty() {
        request = request.header("X-Api-Key", &config.pro_api_key);
    }
    let response = match request.send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Json(json!({ "ok": false, "error": "对话服务响应超时，请稍后重试" }))
        }
        Err(e) => return Json(json!({ "ok": false, "error": format!("对话服务不可用: {e}") })),
    };
    let body: serde_json::Value = match response.json().await {
        Ok(v) => v,
        Err(e) => return Json(json!({ "ok": false, "error": format!("对话响应解析失败: {e}") })),
    };
    if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let msg = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("对话服务返回失败");
        return Json(json!({ "ok": false, "error": msg.to_string() }));
    }
    let raw = body
        .get("reply")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();

    // The model is asked for strict JSON; tolerate stray prose around it.
    let parsed: Option<serde_json::Value> = serde_json::from_str(&raw).ok().or_else(|| {
        let start = raw.find('{')?;
        let end = raw.rfind('}')?;
        if end <= start {
            return None;
        }
        serde_json::from_str(&raw[start..=end]).ok()
    });
    let reply = parsed
        .as_ref()
        .and_then(|v| v.get("reply"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| raw.clone());
    let action = parsed
        .as_ref()
        .and_then(|v| v.get("action"))
        .filter(|v| !v.is_null())
        .cloned();

    Json(json!({
        "ok": true,
        "reply": reply,
        "action": action,
        "skills": skills,
    }))
}

/// Run one generation request (used both by the job runner and update flows).
async fn generate_sync(
    state: &Arc<AppState>,
    auth: &auth::AuthUser,
    req: &GenerateRequest,
) -> GenerateResponse {
    if req.experience {
        return generate_experience(state, auth, req).await;
    }
    let description = req.description.trim().to_string();
    if description.is_empty() {
        return GenerateResponse {
            ok: false,
            source: String::new(),
            manifest: serde_json::Value::Null,
            project_dir: String::new(),
            build_result: None,
            error: Some("Please describe the app you want to build first".into()),
            app: None,
        };
    }

    let template = if req.template.is_empty() {
        "minimal"
    } else {
        &req.template
    };

    // Update mode: validate app ownership first
    let update_target: Option<MarketApp> = if req.mode == "update" {
        if req.target_id.is_empty() {
            return GenerateResponse {
                ok: false,
                source: String::new(),
                manifest: serde_json::Value::Null,
                project_dir: String::new(),
                build_result: None,
                error: Some("Updating an app requires specifying which app to update".into()),
                app: None,
            };
        }
        let market = state.market.lock().await;
        let found = market
            .iter()
            .find(|a| a.id == req.target_id && a.owner == auth.id && a.org == auth.ctx)
            .cloned();
        match found {
            Some(a) => Some(a),
            None => {
                return GenerateResponse {
                    ok: false,
                    source: String::new(),
                    manifest: serde_json::Value::Null,
                    project_dir: String::new(),
                    build_result: None,
                    error: Some("The app to update was not found, or you are not its owner".into()),
                    app: None,
                }
            }
        }
    } else {
        None
    };

    let slug = aiapp_gen::slugify(&description);
    let dir_name = format!(
        "{}_{}",
        slug,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    );
    let project_dir = state.workdir.join(&dir_name);

    // Build gen config: start from env, then override with per-user settings if present.
    let mut config = GenConfig::from_env();
    {
        let users = state.users.lock().await;
        if let Some(u) = users.iter().find(|u| u.id == auth.id) {
            if !u.ai_api_key.is_empty() {
                config.api_key = u.ai_api_key.clone();
                config.backend = aiapp_gen::Backend::OpenAi;
            }
            if !u.ai_base_url.is_empty() {
                config.base_url = u.ai_base_url.clone();
            }
            if !u.ai_model.is_empty() {
                config.model = u.ai_model.clone();
            }
        }
    }
    let override_prompt = state.prompt.lock().await.clone();

    let result =
        match generate_source_with_prompt(&description, &config, template, &override_prompt) {
            Ok(source) => write_project(&project_dir, &description, &source, template)
                .map(|()| source)
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };

    match result {
        Ok(source) => {
            let manifest_path = project_dir.join("aiapp.json");
            let manifest = std::fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(serde_json::json!({}));

            let mut build_result = None;
            let mut app_wasm: Option<std::path::PathBuf> = None;
            if req.build {
                match moon_build(&project_dir, &state.moon_bin) {
                    Ok((info, aiapp_dir)) => {
                        build_result = Some(info);
                        app_wasm = aiapp_dir.map(|d| d.join("main.wasm"));
                    }
                    Err(e) => build_result = Some(format!("Build skipped: {e}")),
                }
            }

            let now = chrono_now();
            let mut app_result = {
                let mut market = state.market.lock().await;
                if let Some(target) = &update_target {
                    let idx = market
                        .iter()
                        .position(|a| a.id == target.id)
                        .expect("Target app should exist");
                    let app = &mut market[idx];
                    if app.status == "published" {
                        // A published app keeps serving the current version; the new one is staged
                        // and only reaches the app list after an admin approves it.
                        let next = if app.pending_version.is_empty() {
                            bump_version(&app.version)
                        } else {
                            bump_version(&app.pending_version)
                        };
                        app.pending_version = next;
                        app.pending_source = source.clone();
                        app.pending_description = description.clone();
                        app.pending_template = template.to_string();
                        app.pending_created_at = now.clone();
                        app.pending_wasm =
                            app_wasm.as_ref().map(|p| p.to_string_lossy().into_owned());
                        app.pending_prompt = description.clone();
                        app.review_note = "新版本等待审核".into();
                    } else {
                        app.source = source.clone();
                        app.description = description.clone();
                        app.template = template.to_string();
                        app.version = bump_version(&app.version);
                        app.created_at = now;
                        app.review_note.clear();
                        clear_pending_update(app);
                        if let Some(w) = &app_wasm {
                            app.wasm = Some(w.to_string_lossy().into_owned());
                        }
                    }
                    app.clone()
                } else {
                    let name = manifest
                        .get("name")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|| truncate(&description, 16));
                    let app_id = format!("gen_{}", market_len(&market) + 1);
                    // App category: explicit choice takes priority, otherwise derived from the template
                    let category = {
                        let c = req.category.trim().to_string();
                        if APP_CATEGORIES.iter().any(|(k, _)| *k == c) {
                            c
                        } else {
                            default_category_for(template)
                        }
                    };
                    // Share scope: personal + public (standard) / personal + organization (enterprise).
                    let share = resolve_share(&req.share, &auth.ctx).to_string();
                    let app_entry = MarketApp {
                        id: app_id.clone(),
                        name,
                        description: description.clone(),
                        tags: vec![],
                        platforms: vec!["universal".into()],
                        capabilities: Vec::new(),
                        cloud_keys: Vec::new(),
                        template: template.to_string(),
                        source: source.clone(),
                        created_at: now,
                        version: "1.0.0".into(),
                        owner: auth.id.clone(),
                        visibility: "private".into(),
                        // Generation only produces a private draft the owner can try; publishing
                        // is a separate user action that always enters the review queue.
                        status: "draft".into(),
                        launches: 0,
                        report: String::new(),
                        review_note: String::new(),
                        wasm: app_wasm.clone().map(|p| p.to_string_lossy().into_owned()),
                        html: None,
                        tier: "open".into(),
                        category,
                        share,
                        net: "local".into(),
                        kind: "app".into(),
                        hide_branding: false,
                        deployment: "hosted".into(),
                        external_url: String::new(),
                        org: auth.ctx.clone(),
                        pending_version: String::new(),
                        pending_source: String::new(),
                        pending_description: String::new(),
                        pending_template: String::new(),
                        pending_created_at: String::new(),
                        pending_html: None,
                        pending_wasm: None,
                        pending_prompt: String::new(),
                    };
                    let cloned = app_entry.clone();
                    market.push(app_entry);
                    {
                        let mut users = state.users.lock().await;
                        if let Some(u) = users.iter_mut().find(|u| u.id == auth.id) {
                            u.apps_generated += 1;
                        }
                    }
                    cloned
                }
            };

            if let Some(ref wasm_path) = app_wasm {
                if let Ok(bytes) = std::fs::read(wasm_path) {
                    let key = format!("apps/{}/main.wasm", app_result.id);
                    if state.storage.put(&key, &bytes).await.is_ok() {
                        let mut market = state.market.lock().await;
                        if let Some(a) = market.iter_mut().find(|a| a.id == app_result.id) {
                            if a.pending_version.is_empty() {
                                a.wasm = Some(key.clone());
                            } else {
                                a.pending_wasm = Some(key.clone());
                            }
                            app_result.wasm = a.wasm.clone();
                            app_result.pending_wasm = a.pending_wasm.clone();
                        }
                    }
                }
            }

            state.db.save_app(&app_result).await;
            if update_target.is_some() && !app_result.pending_version.is_empty() {
                // Staged version: record it now, but the live app keeps the old version number.
                record_version_ex(
                    state,
                    &app_result.id,
                    &app_result.pending_version,
                    &app_result.pending_source,
                    app_result.pending_html.as_deref(),
                    app_result.pending_wasm.as_deref(),
                    &manifest_for(&app_result, &app_result.pending_version),
                    "更新（待审核）",
                    &description,
                )
                .await;
            } else if update_target.is_some() {
                record_version_ex(
                    state,
                    &app_result.id,
                    &app_result.version,
                    &app_result.source,
                    app_result.html.as_deref(),
                    app_result.wasm.as_deref(),
                    &manifest_for(&app_result, &app_result.version),
                    "更新",
                    &description,
                )
                .await;
            } else {
                record_version_ex(
                    state,
                    &app_result.id,
                    &app_result.version,
                    &app_result.source,
                    app_result.html.as_deref(),
                    app_result.wasm.as_deref(),
                    &manifest_for(&app_result, &app_result.version),
                    "初始版本",
                    &description,
                )
                .await;
            }
            {
                let users = state.users.lock().await;
                if let Some(u) = users.iter().find(|u| u.id == app_result.owner) {
                    state.db.save_user(u).await;
                }
            }
            // Telemetry: app generated (anonymous, type count + template only)
            state.telemetry.report(
                "app_generate",
                json!({
                    "template": template,
                    "update": update_target.is_some(),
                }),
            );

            GenerateResponse {
                ok: true,
                source,
                manifest,
                project_dir: dir_name,
                build_result,
                error: None,
                app: Some(app_result),
            }
        }
        Err(e) => GenerateResponse {
            ok: false,
            source: String::new(),
            manifest: serde_json::Value::Null,
            project_dir: String::new(),
            build_result: None,
            error: Some(e),
            app: None,
        },
    }
}

/// Count the market list length (for generating app ids).
fn market_len(market: &[MarketApp]) -> usize {
    market.len()
}

/// Import an IDE-authored app into the market, applying the exact same rules as
/// the LLM generate path: category auto-review, share scope, and lifecycle
/// status are computed identically, and the app is owned by the current user.
async fn import_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<ImportRequest>,
) -> Json<ActionResponse> {
    let name = req.name.trim().to_string();
    let source = req.source.trim_start().to_string();
    if name.is_empty() {
        return Json(ActionResponse {
            ok: false,
            error: Some("Please enter an app name".into()),
            app: None,
        });
    }
    if source.is_empty() {
        return Json(ActionResponse {
            ok: false,
            error: Some("App source content cannot be empty".into()),
            app: None,
        });
    }
    if let Err(msg) = quota_block(&state, &auth.id, source.len() as u64).await {
        return Json(ActionResponse {
            ok: false,
            error: Some(msg),
            app: None,
        });
    }

    let template = if req.template.trim().is_empty() {
        "minimal"
    } else {
        req.template.trim()
    };

    // Category auto-review: explicit choice takes priority, otherwise derived from the template.
    let category = {
        let c = req.category.trim().to_string();
        if APP_CATEGORIES.iter().any(|(k, _)| *k == c) {
            c
        } else {
            default_category_for(template)
        }
    };
    // Share scope: personal + public (standard) / personal + organization (enterprise).
    let share = resolve_share(&req.share, &auth.ctx).to_string();

    let now = chrono_now();
    let app_id = format!("imp_{}", market_len(&state.market.lock().await) + 1);
    let app_entry = MarketApp {
        id: app_id.clone(),
        name,
        description: req.description.trim().to_string(),
        tags: req.tags.iter().filter(|s| !s.is_empty()).cloned().collect(),
        platforms: platforms_or_universal(&req.platforms),
        capabilities: Vec::new(),
        cloud_keys: Vec::new(),
        template: template.to_string(),
        source,
        created_at: now,
        version: "1.0.0".into(),
        owner: auth.id.clone(),
        visibility: "private".into(),
        // Same lifecycle: generate → private draft → owner publishes → review → visible.
        status: "draft".into(),
        launches: 0,
        report: String::new(),
        review_note: String::new(),
        wasm: None,
        html: None,
        tier: "open".into(),
        category,
        share,
        net: "local".into(),
        kind: if req.kind.trim() == "web" {
            "web".into()
        } else {
            "app".into()
        },
        hide_branding: false,
        deployment: "hosted".into(),
        external_url: String::new(),
        org: auth.ctx.clone(),
        pending_version: String::new(),
        pending_source: String::new(),
        pending_description: String::new(),
        pending_template: String::new(),
        pending_created_at: String::new(),
        pending_html: None,
        pending_wasm: None,
        pending_prompt: String::new(),
    };

    let cloned = app_entry.clone();
    {
        let mut market = state.market.lock().await;
        market.push(app_entry);
    }
    {
        let mut users = state.users.lock().await;
        if let Some(u) = users.iter_mut().find(|u| u.id == auth.id) {
            u.apps_generated += 1;
        }
    }
    state.db.save_app(&cloned).await;
    record_content_alert(
        &state,
        "import",
        &cloned.id,
        &auth.id,
        &format!("{} {}", cloned.name, cloned.description),
    )
    .await;
    record_version(&state, &cloned, "初始版本").await;
    {
        let users = state.users.lock().await;
        if let Some(u) = users.iter().find(|u| u.id == cloned.owner) {
            state.db.save_user(u).await;
        }
    }
    state
        .telemetry
        .report("app_import", json!({ "template": template }));

    Json(ActionResponse {
        ok: true,
        error: None,
        app: Some(cloned),
    })
}

/// Simple truncation of long strings.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "..."
    }
}

/// Version bump: 1.2.3 -> 1.2.4.
fn bump_version(v: &str) -> String {
    let parts: Vec<&str> = v.trim().split('.').collect();
    let major = parts.first().unwrap_or(&"1").parse::<u32>().unwrap_or(1);
    let minor = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    format!("{major}.{minor}.{}", patch + 1)
}

/// Get the current time string (server local timezone, format `YYYY-MM-DD HH:MM`).
///
/// chrono's local time is used for user-facing timestamps like registration time and app creation time;
/// local time is more intuitive than UTC (otherwise same-day registrations in the China timezone would show as yesterday).
pub fn chrono_now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

/// Second-precision timestamp for generation jobs (progress cards need finer ordering).
fn now_secs() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Try to invoke `moon` to compile the project into a `.aiapp` package.
fn moon_build(
    project_dir: &std::path::Path,
    moon_bin: &std::path::Path,
) -> Result<(String, Option<std::path::PathBuf>), String> {
    let config = aiapp_build::BuildConfig {
        target: "wasm-gc".into(),
        release: false,
        package: true,
        output: None,
        moon_bin: moon_bin.to_path_buf(),
    };
    let out = aiapp_build::build(project_dir, &config).map_err(|e| e.to_string())?;
    let bytes = std::fs::metadata(&out.wasm).map(|m| m.len()).unwrap_or(0);
    let mut msg = format!("Compiled WASM ({} bytes)", bytes);
    if let Some(aiapp_dir) = &out.aiapp {
        msg.push_str(&format!(", \\.aiapp package: {}", aiapp_dir.display()));
    }
    Ok((msg, out.aiapp.clone()))
}

/// Return the app's compiled artifact `main.wasm`: if an artifact exists, fetch it directly from the
/// storage backend (COS via presigned direct link); otherwise build lazily from the template/source and
/// persist it (reusing the same logic as the startup pre-build).
async fn app_wasm(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let key = format!("apps/{id}/main.wasm");

    // Existing artifact: prefer a presigned direct link (COS and other cloud storage), otherwise fall back to reading local bytes
    let has_artifact = {
        let market = state.market.lock().await;
        market
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.wasm.is_some())
            .unwrap_or(false)
    };
    if has_artifact {
        if let Ok(Some(url)) = state.storage.presigned_url(&key, 600).await {
            return redirect_to(url);
        }
        if let Ok(bytes) = state.storage.get_bytes(&key).await {
            return serve_wasm_bytes(bytes);
        }
        // The key exists in the DB but fetching from storage failed; fall through to rebuild below
    }

    // No artifact (first visit to a seed sample / user-created app not yet built): build lazily and persist
    let app = {
        let market = state.market.lock().await;
        market.iter().find(|a| a.id == id).cloned()
    };
    let Some(app) = app else {
        return (StatusCode::NOT_FOUND, "App not found").into_response();
    };
    if build_and_store_wasm(&state, &app).await {
        if let Ok(Some(url)) = state.storage.presigned_url(&key, 600).await {
            return redirect_to(url);
        }
        if let Ok(bytes) = state.storage.get_bytes(&key).await {
            return serve_wasm_bytes(bytes);
        }
    }
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Failed to build app artifact",
    )
        .into_response()
}

/// Max size of one app data blob (per user, per app).
const APP_DATA_MAX_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
struct AppDataBody {
    #[serde(default)]
    data: serde_json::Value,
}

/// Load the signed-in user's cloud data for one app.
async fn get_app_data(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    let data = state
        .db
        .load_app_data(&auth.id, &id, &auth.ctx)
        .await
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}));
    Json(json!({ "ok": true, "data": data }))
}

/// Save the signed-in user's cloud data for one app (last write wins).
async fn save_app_data(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Path(id): Path<String>,
    Json(body): Json<AppDataBody>,
) -> Json<serde_json::Value> {
    if !body.data.is_object() {
        return Json(json!({ "ok": false, "error": "data must be a JSON object" }));
    }
    let text = body.data.to_string();
    if text.len() > APP_DATA_MAX_BYTES {
        return Json(json!({ "ok": false, "error": "data too large (max 512KB)" }));
    }
    state
        .db
        .save_app_data(&auth.id, &id, &auth.ctx, &text)
        .await;
    Json(json!({ "ok": true }))
}

/// Serve wasm bytes as application/wasm.
fn serve_wasm_bytes(bytes: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "application/wasm")], bytes).into_response()
}

/// Compile the app source and write the `main.wasm` artifact to the storage backend (local directory / COS,
/// per config), while writing the `wasm` key back to the market cache and database. Used in two places:
/// 1. "Pre-build" of seed samples at service startup — samples run immediately after deploy;
/// 2. "Lazy build" in the `app_wasm` route on the first access when no artifact exists yet.
///
/// Returns success; any failure (missing toolchain / compile error / storage write failure) only prints a
/// warning and does not propagate, to avoid blocking startup or requests.
async fn build_and_store_wasm(state: &Arc<AppState>, app: &MarketApp) -> bool {
    let id = app.id.clone();
    // Web-kind apps render from their own source (e.g. a `data:text/html,...` URL or inline HTML)
    // and have no WASM business logic, so they must NOT be compiled with moon. Guard both on the
    // explicit kind flag and on the raw source (a `data:` URL can never be MoonBit code).
    let src_trim = app.source.trim_start();
    let is_html_source = src_trim.starts_with("data:text/html")
        || src_trim.starts_with("<!doctype html")
        || src_trim.starts_with("<html");
    if app.kind == "web" || app.html.is_some() || is_html_source {
        return true;
    }
    let key = format!("apps/{id}/main.wasm");

    // Idempotent: if the local backend already has the artifact (persisted by a previous run), mark it and
    // skip compilation to avoid repeated builds on restart.
    if state.storage.scheme() == "local" {
        if let Ok(bytes) = state.storage.get_bytes(&key).await {
            let mut market = state.market.lock().await;
            if let Some(a) = market.iter_mut().find(|a| a.id == id) {
                a.wasm = Some(key.clone());
                state.db.save_app(a).await;
            }
            eprintln!(
                "[seed] Sample {id} artifact already exists, skipping build ({} bytes at {})",
                key,
                bytes.len()
            );
            return true;
        }
    }

    let src = if !app.source.trim().is_empty() {
        app.source.clone()
    } else {
        eprintln!("[seed] Sample {id}: empty source, skipping pre-build");
        return false;
    };
    let build_dir = state.workdir.join(format!("run_{id}"));
    let _ = std::fs::remove_dir_all(&build_dir);
    if let Err(e) = aiapp_gen::write_project(&build_dir, &app.name, &src, &app.template) {
        eprintln!("[seed] Sample {id}: failed to write project: {e}");
        return false;
    }
    let mut config = aiapp_build::BuildConfig::default();
    config.moon_bin = state.moon_bin.clone();
    let out = match aiapp_build::build(&build_dir, &config) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("[seed] Sample {id}: build failed (check moon toolchain): {e}");
            return false;
        }
    };
    let bytes = match std::fs::read(&out.wasm) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[seed] Sample {id}: failed to read WASM: {e}");
            return false;
        }
    };
    if let Err(e) = state.storage.put(&key, &bytes).await {
        eprintln!("[seed] Sample {id}: failed to upload artifact to storage backend: {e}");
        return false;
    }
    {
        let mut market = state.market.lock().await;
        if let Some(a) = market.iter_mut().find(|a| a.id == id) {
            a.wasm = Some(key.clone());
            state.db.save_app(a).await;
        }
    }
    eprintln!("[seed] Sample {id}: pre-build done -> {key}");
    true
}

/// 302 redirect to the given URL (used for presigned direct links).
fn redirect_to(url: String) -> Response {
    ([(header::LOCATION, url)], "").into_response()
}

/// Presigned URL query parameters.
#[derive(Debug, Deserialize)]
struct PresignQuery {
    key: String,
    expires: Option<u64>,
}

/// Return a presigned download URL for an object (pre-authorized URL). Requires login to avoid anonymous enumeration.
/// The COS backend returns a temporary direct link with q-signature; the local backend does not support presigning and returns 400.
async fn storage_presign(
    State(state): State<Arc<AppState>>,
    _auth: auth::AuthUser,
    Query(q): Query<PresignQuery>,
) -> Response {
    match state.storage.presigned_url(&q.key, q.expires.unwrap_or(600)).await {
        Ok(Some(url)) => Json(json!({ "ok": true, "url": url })).into_response(),
        Ok(None) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "The current storage backend does not support presigning (only cos does)" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// The frontend uses sql.js (SQLite WASM) for local persistence in the browser; these handlers serve its runtime files.
async fn sql_wasm_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        include_bytes!("../static/sql-wasm.js").as_slice(),
    )
        .into_response()
}

async fn sql_wasm_wasm() -> Response {
    (
        [(header::CONTENT_TYPE, "application/wasm")],
        include_bytes!("../static/sql-wasm.wasm").as_slice(),
    )
        .into_response()
}

/// Admin: content alerts (policy word-list hits), newest first with an open counter.
async fn admin_content_alerts(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<serde_json::Value> {
    let alerts = state.db.load_content_alerts(200).await;
    let open_count = alerts.iter().filter(|a| a.status == "open").count();
    Json(json!({ "ok": true, "alerts": alerts, "open_count": open_count }))
}

#[derive(Deserialize)]
struct AlertResolveRequest {
    id: String,
}

/// Admin: mark one alert as handled.
async fn admin_alert_resolve(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<AlertResolveRequest>,
) -> Json<serde_json::Value> {
    state.db.resolve_content_alert(&req.id).await;
    Json(json!({ "ok": true }))
}

// ====== Auth endpoints ======

/// Register/login request body.
#[derive(Deserialize)]
struct AuthRequest {
    username: String,
    password: String,
}

/// Uniform error response.
fn auth_err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// User registration (only available in database mode).
async fn register(State(state): State<Arc<AppState>>, Json(req): Json<AuthRequest>) -> Response {
    if !state.auth_enabled {
        return auth_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Persistence is not enabled; registration is unavailable. Check the DATABASE_URL config (PostgreSQL or SQLite)",
        );
    }
    let username = req.username.trim();
    if username.is_empty() || req.password.len() < 6 {
        return auth_err(
            StatusCode::BAD_REQUEST,
            "Username must not be empty, and password must be at least 6 characters",
        );
    }
    if state.db.find_user_by_name(username).await.is_some() {
        return auth_err(StatusCode::CONFLICT, "Username already exists");
    }
    let id = gen_user_id();
    let u = AppUser {
        id: id.clone(),
        name: username.to_string(),
        role: "user".into(),
        status: "active".into(),
        apps_generated: 0,
        launches: 0,
        incentive: 0,
        org: "main".into(),
        created_at: chrono_now(),
        installed: Vec::new(),
        password_hash: auth::hash_password(&req.password),
        ai_api_key: String::new(),
        ai_base_url: String::new(),
        ai_model: String::new(),
        plan: "free".into(),
        ad_bonus: 0,
    };
    state.db.save_user(&u).await;
    {
        let mut users = state.users.lock().await;
        if !users.iter().any(|x| x.id == id) {
            users.push(u.clone());
        }
    }
    // Telemetry: new user registered (anonymous, type count only)
    state.telemetry.report("user_register", json!({}));
    match auth::make_token(&state.auth_secret, &id, "user", "") {
        Ok(token) => auth::login_response(&token, &u).into_response(),
        Err(e) => auth_err(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// User login (returns JWT and writes an HttpOnly cookie).
async fn login(State(state): State<Arc<AppState>>, Json(req): Json<AuthRequest>) -> Response {
    let username = req.username.trim();
    if username.is_empty() {
        return auth_err(StatusCode::BAD_REQUEST, "Please enter a username");
    }

    // Dev mode: only the admin can log in with initial credentials
    if !state.auth_enabled {
        if username == state.admin_username && req.password == state.admin_password {
            let token =
                auth::make_token(&state.auth_secret, "u_admin", "admin", "").unwrap_or_default();
            let u = AppUser {
                id: "u_admin".into(),
                name: username.to_string(),
                role: "admin".into(),
                status: "active".into(),
                apps_generated: 0,
                launches: 0,
                incentive: 0,
                org: "main".into(),
                created_at: "2026-08-18".into(),
                installed: Vec::new(),
                password_hash: String::new(),
                ai_api_key: String::new(),
                ai_base_url: String::new(),
                ai_model: String::new(),
                plan: "free".into(),
                ad_bonus: 0,
            };
            return auth::login_response(&token, &u).into_response();
        }
        return auth_err(
            StatusCode::UNAUTHORIZED,
            "Persistence is not enabled; only the admin can log in",
        );
    }

    let u = match state.db.find_user_by_name(username).await {
        Some(u) => u,
        None => return auth_err(StatusCode::UNAUTHORIZED, "Incorrect username or password"),
    };
    if u.status != "active" {
        return auth_err(StatusCode::FORBIDDEN, "This account has been disabled");
    }
    if !auth::verify_password(&req.password, &u.password_hash) {
        return auth_err(StatusCode::UNAUTHORIZED, "Incorrect username or password");
    }
    match auth::make_token(&state.auth_secret, &u.id, &u.role, "") {
        Ok(token) => auth::login_response(&token, &u).into_response(),
        Err(e) => auth_err(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// Current logged-in user info.
/// GET /api/export/migration — export the caller's apps, versions, and data as one package.
async fn export_migration(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let apps: Vec<MarketApp> = {
        let market = state.market.lock().await;
        market
            .iter()
            .filter(|a| a.owner == auth.id || (!auth.ctx.is_empty() && a.org == auth.ctx))
            .cloned()
            .collect()
    };
    let all_data = state.db.load_all_app_data().await;
    let mut out = Vec::with_capacity(apps.len());
    for app in apps {
        let versions = state.db.load_versions(&app.id).await;
        let data: Vec<serde_json::Value> = all_data
            .iter()
            .filter(|(_, app_id, _, _)| app_id == &app.id)
            .map(|(user_id, _, ctx, data)| {
                json!({ "user_id": user_id, "ctx": ctx, "data": data })
            })
            .collect();
        out.push(json!({
            "app": serde_json::to_value(&app).unwrap_or(serde_json::Value::Null),
            "versions": versions,
            "data": data,
        }));
    }
    Json(json!({
        "ok": true,
        "schema_version": 1,
        "exported_at": now_secs(),
        "source": { "single_user": state.single_user, "app_count": out.len() },
        "apps": out,
    }))
}

#[derive(Deserialize)]
struct ImportData {
    #[serde(default)]
    user_id: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    data: String,
}

#[derive(Deserialize)]
struct ImportApp {
    app: MarketApp,
    #[serde(default)]
    versions: Vec<AppVersion>,
    #[serde(default)]
    data: Vec<ImportData>,
}

/// POST /api/import/migration — import a package into the caller's account.
/// Accepts either the export object directly or `{ "package": ..., "dry_run": true, "on_conflict": "copy" }`.
/// `dry_run` reports what would happen; `on_conflict` is skip / overwrite / copy.
async fn import_migration(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let package = body
        .get("package")
        .cloned()
        .unwrap_or_else(|| body.clone());
    let dry_run = body.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let on_conflict = body
        .get("on_conflict")
        .and_then(|v| v.as_str())
        .unwrap_or("skip")
        .to_string();

    let schema = package.get("schema_version").and_then(|v| v.as_u64()).unwrap_or(0);
    if schema != 1 {
        return Json(json!({ "ok": false, "error": "unsupported_schema_version" }));
    }
    let Some(items) = package.get("apps").and_then(|v| v.as_array()) else {
        return Json(json!({ "ok": false, "error": "missing_apps" }));
    };

    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::new();

    for item in items {
        let parsed: ImportApp = match serde_json::from_value(item.clone()) {
            Ok(v) => v,
            Err(e) => {
                failed += 1;
                results.push(json!({ "status": "failed", "error": e.to_string() }));
                continue;
            }
        };
        let old_id = parsed.app.id.clone();
        let mut app = parsed.app;
        let mut new_id = app.id.clone();
        let exists = {
            let market = state.market.lock().await;
            market.iter().any(|a| a.id == app.id)
        };
        if exists {
            match on_conflict.as_str() {
                "skip" => {
                    skipped += 1;
                    results.push(json!({ "old_id": old_id, "status": "skipped" }));
                    continue;
                }
                "overwrite" => {
                    state.market.lock().await.retain(|a| a.id != app.id);
                }
                "copy" => {
                    let suffix = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    new_id = format!("{}_{}", app.id, suffix);
                    app.id = new_id.clone();
                }
                _ => {
                    failed += 1;
                    results.push(json!({
                        "old_id": old_id,
                        "status": "failed",
                        "error": "invalid_on_conflict",
                    }));
                    continue;
                }
            }
        }

        app.owner = auth.id.clone();
        app.org = auth.ctx.clone();
        if !dry_run {
            state.db.save_app(&app).await;
            {
                let mut market = state.market.lock().await;
                market.retain(|a| a.id != app.id);
                market.push(app.clone());
            }
            for mut version in parsed.versions {
                version.app_id = new_id.clone();
                state.db.save_version(&version).await;
            }
            for data in parsed.data {
                state
                    .db
                    .save_app_data(&auth.id, &new_id, &auth.ctx, &data.data)
                    .await;
            }
        }
        imported += 1;
        results.push(json!({
            "old_id": old_id,
            "new_id": new_id,
            "status": if dry_run { "would_import" } else { "imported" },
        }));
    }

    Json(json!({
        "ok": true,
        "dry_run": dry_run,
        "imported": imported,
        "skipped": skipped,
        "failed": failed,
        "apps": results,
    }))
}

async fn auth_me(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let name = if state.auth_enabled {
        state.db.get_user(&auth.id).await.map(|u| u.name)
    } else {
        state
            .users
            .lock()
            .await
            .iter()
            .find(|u| u.id == auth.id)
            .map(|u| u.name.clone())
    }
    .unwrap_or_else(|| {
        if state.single_user {
            "本地用户".to_string()
        } else {
            String::new()
        }
    });
    Json(json!({
        "ok": true,
        "user": { "id": auth.id, "name": name, "role": auth.role },
        "ctx": auth.ctx,
    }))
}

// ====== Personal / organization context ======

/// One account, many contexts: personal space plus every organization the user joined.
async fn get_context(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let orgs = state.db.user_orgs(&auth.id).await;
    let active = if auth.ctx.is_empty() || orgs.iter().any(|o| o.id == auth.ctx) {
        auth.ctx.clone()
    } else {
        // Membership was removed while the token was still valid: fall back to personal.
        String::new()
    };
    Json(json!({ "ok": true, "active": active, "orgs": orgs }))
}

#[derive(Deserialize, Default)]
struct SwitchContextRequest {
    /// "" = personal space, otherwise an organization id.
    #[serde(default)]
    org: String,
}

/// Switch the active context and re-issue the session token with the new `ctx`.
async fn switch_context(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<SwitchContextRequest>,
) -> Response {
    let org = req.org.trim().to_string();
    if !org.is_empty() && state.db.org_role(&org, &auth.id).await.is_none() {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "not_a_member" })),
        )
            .into_response();
    }
    let token = match auth::make_token(&state.auth_secret, &auth.id, &auth.role, &org) {
        Ok(t) => t,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e })),
            )
                .into_response()
        }
    };
    let name = state
        .db
        .get_user(&auth.id)
        .await
        .map(|u| u.name)
        .unwrap_or_else(|| auth.id.clone());
    let cookie = format!("aiapp_token={token}; HttpOnly; Path=/; Max-Age=604800; SameSite=Lax");
    let mut response = Json(json!({
        "ok": true,
        "token": token,
        "active": org,
        "user": { "id": auth.id, "name": name, "role": auth.role },
    }))
    .into_response();
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize, Default)]
struct CreateOrgRequest {
    #[serde(default)]
    name: String,
}

/// Create an organization; the creator becomes its owner and first member.
async fn create_org(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<CreateOrgRequest>,
) -> Json<serde_json::Value> {
    let name = req.name.trim();
    if name.chars().count() < 2 || name.chars().count() > 40 {
        return Json(json!({ "ok": false, "error": "invalid_org_name" }));
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = format!("org_{nanos}");
    let join_code = loop {
        let mut bytes = [0u8; 4];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        let code = hex::encode(bytes).to_uppercase();
        if state.db.find_org_by_code(&code).await.is_none() {
            break code;
        }
    };
    let org = Org {
        id: id.clone(),
        name: name.to_string(),
        join_code,
        owner_id: auth.id.clone(),
        created_at: chrono_now(),
        role: "owner".into(),
    };
    state.db.save_org(&org).await;
    state.db.save_org_member(&id, &auth.id, "owner").await;
    Json(json!({ "ok": true, "org": org }))
}

#[derive(Deserialize, Default)]
struct JoinOrgRequest {
    #[serde(default)]
    code: String,
}

/// Join an organization with its invite code.
async fn join_org(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<JoinOrgRequest>,
) -> Json<serde_json::Value> {
    let code = req.code.trim().to_uppercase();
    if code.is_empty() {
        return Json(json!({ "ok": false, "error": "join_code_required" }));
    }
    let Some(mut org) = state.db.find_org_by_code(&code).await else {
        return Json(json!({ "ok": false, "error": "invalid_join_code" }));
    };
    if state.db.org_role(&org.id, &auth.id).await.is_none() {
        state.db.save_org_member(&org.id, &auth.id, "member").await;
    }
    org.role = state
        .db
        .org_role(&org.id, &auth.id)
        .await
        .unwrap_or_else(|| "member".into());
    Json(json!({ "ok": true, "org": org }))
}

// ====== User settings (per-user AI API config + usage) ======

/// GET /api/settings — return the current user's AI config (API key masked) and usage stats.
async fn get_settings(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
) -> Json<serde_json::Value> {
    let u = {
        let users = state.users.lock().await;
        users.iter().find(|u| u.id == auth.id).cloned()
    };

    let env_config = GenConfig::from_env();
    let server_backend = match env_config.backend {
        aiapp_gen::Backend::Mock => "mock",
        aiapp_gen::Backend::OpenAi => "openai",
        aiapp_gen::Backend::Pro => "pro",
    };

    let (ai_api_key, ai_base_url, ai_model, apps_generated, launches) = match u {
        Some(u) => (
            mask_key(&u.ai_api_key),
            u.ai_base_url,
            u.ai_model,
            u.apps_generated,
            u.launches,
        ),
        None => (String::new(), String::new(), String::new(), 0, 0),
    };

    Json(json!({
        "ok": true,
        "settings": {
            "ai_api_key": ai_api_key,
            "ai_base_url": ai_base_url,
            "ai_model": ai_model,
            "has_key": !ai_api_key.is_empty(),
        },
        "server": {
            "backend": server_backend,
            "base_url": env_config.base_url,
            "model": env_config.model,
            "single_user": state.single_user,
        },
        "usage": {
            "apps_generated": apps_generated,
            "launches": launches,
        }
    }))
}

/// POST /api/settings — save the current user's AI API config.
#[derive(Deserialize)]
struct SettingsRequest {
    #[serde(default)]
    ai_api_key: String,
    #[serde(default)]
    ai_base_url: String,
    #[serde(default)]
    ai_model: String,
}

/// Read `[model]` from a small TOML config without pulling in a TOML dependency.
fn parse_model_config(content: &str) -> (String, String, String) {
    let (mut base, mut key, mut model) = (String::new(), String::new(), String::new());
    let mut in_model = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_model = line == "[model]";
            continue;
        }
        if !in_model || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
            match k.trim() {
                "base_url" => base = v,
                "api_key" => key = v,
                "model" => model = v,
                _ => {}
            }
        }
    }
    (base, key, model)
}

fn config_template() -> String {
    "[model]\nbase_url = \"\"\napi_key = \"\"\nmodel = \"\"\n".to_string()
}

/// GET /api/settings/config — return the editable model config file.
async fn get_config_file(
    State(state): State<Arc<AppState>>,
    _auth: auth::AdminUser,
) -> Json<serde_json::Value> {
    let path = state.data_dir.join("config.toml");
    let content = std::fs::read_to_string(&path).unwrap_or_else(|_| config_template());
    Json(json!({
        "ok": true,
        "path": path.display().to_string(),
        "content": content,
    }))
}

/// PUT /api/settings/config — write the file and apply the model settings immediately.
async fn save_config_file(
    State(state): State<Arc<AppState>>,
    auth: auth::AdminUser,
    Json(req): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let content = req.get("content").and_then(|v| v.as_str()).unwrap_or_default();
    let path = state.data_dir.join("config.toml");
    if let Err(e) = std::fs::write(&path, content) {
        return Json(json!({ "ok": false, "error": format!("写入失败: {e}") }));
    }
    let (base, key, model) = parse_model_config(content);
    let mut users = state.users.lock().await;
    if let Some(u) = users.iter_mut().find(|u| u.id == auth.id) {
        u.ai_base_url = base;
        u.ai_api_key = key;
        u.ai_model = model;
        let cloned = u.clone();
        drop(users);
        state.db.save_user(&cloned).await;
    }
    Json(json!({ "ok": true, "path": path.display().to_string() }))
}

/// POST /api/settings/models — list models exposed by an OpenAI-compatible endpoint.
#[derive(Deserialize)]
struct ModelsRequest {
    #[serde(default)]
    ai_api_key: String,
    #[serde(default)]
    ai_base_url: String,
}

async fn list_models(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<ModelsRequest>,
) -> Json<serde_json::Value> {
    let saved = {
        let users = state.users.lock().await;
        users
            .iter()
            .find(|u| u.id == auth.id)
            .map(|u| (u.ai_api_key.clone(), u.ai_base_url.clone()))
    };
    let (saved_key, saved_base) =
        saved.unwrap_or_else(|| (String::new(), String::new()));
    let key = if req.ai_api_key.trim().is_empty() || req.ai_api_key.contains("****") {
        saved_key
    } else {
        req.ai_api_key.trim().to_string()
    };
    if key.trim().is_empty() {
        return Json(json!({ "ok": false, "error": "请先填写 API Key" }));
    }
    let base = if req.ai_base_url.trim().is_empty() {
        if saved_base.trim().is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            saved_base
        }
    } else {
        req.ai_base_url.trim().to_string()
    };
    let url = format!("{}/models", base.trim_end_matches('/'));
    let response = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(client) => client.get(&url).bearer_auth(&key).send().await,
        Err(e) => return Json(json!({ "ok": false, "error": format!("客户端初始化失败: {e}") })),
    };
    let response = match response {
        Ok(r) => r,
        Err(e) => return Json(json!({ "ok": false, "error": format!("连接失败: {e}") })),
    };
    let status = response.status();
    let payload: serde_json::Value = response.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let msg = payload
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("模型列表接口返回失败，可手动填写模型名");
        return Json(json!({ "ok": false, "error": msg }));
    }
    let mut models: Vec<String> = payload
        .get("data")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|v| v.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        models = payload
            .get("models")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        m.get("id")
                            .or_else(|| m.get("name"))
                            .and_then(|v| v.as_str())
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
    }
    models.sort();
    models.dedup();
    Json(json!({ "ok": true, "models": models }))
}

/// POST /api/settings/test — one cheap chat call to validate the endpoint and key.
#[derive(Deserialize)]
struct TestSettingsRequest {
    #[serde(default)]
    ai_api_key: String,
    #[serde(default)]
    ai_base_url: String,
    #[serde(default)]
    ai_model: String,
}

async fn test_settings(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<TestSettingsRequest>,
) -> Json<serde_json::Value> {
    let saved = {
        let users = state.users.lock().await;
        users
            .iter()
            .find(|u| u.id == auth.id)
            .map(|u| (u.ai_api_key.clone(), u.ai_base_url.clone(), u.ai_model.clone()))
    };
    let (saved_key, saved_base, saved_model) =
        saved.unwrap_or_else(|| (String::new(), String::new(), String::new()));

    let key = if req.ai_api_key.trim().is_empty() || req.ai_api_key.contains("****") {
        saved_key
    } else {
        req.ai_api_key.trim().to_string()
    };
    if key.trim().is_empty() {
        return Json(json!({ "ok": false, "error": "请先填写 API Key" }));
    }
    let base = if req.ai_base_url.trim().is_empty() {
        if saved_base.trim().is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            saved_base
        }
    } else {
        req.ai_base_url.trim().to_string()
    };
    let model = if req.ai_model.trim().is_empty() {
        if saved_model.trim().is_empty() {
            "gpt-4o-mini".to_string()
        } else {
            saved_model
        }
    } else {
        req.ai_model.trim().to_string()
    };

    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": "ping" }],
        "max_tokens": 1
    });
    match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(client) => match client.post(&url).bearer_auth(&key).json(&body).send().await {
            Ok(resp) => {
                let status = resp.status();
                let payload: serde_json::Value = resp.json().await.unwrap_or_else(|_| json!({}));
                if status.is_success() {
                    Json(json!({ "ok": true }))
                } else {
                    let msg = payload
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("模型返回失败，请检查 Key、Base URL 和模型名");
                    Json(json!({ "ok": false, "error": msg }))
                }
            }
            Err(e) => Json(json!({ "ok": false, "error": format!("连接失败: {e}") })),
        },
        Err(e) => Json(json!({ "ok": false, "error": format!("客户端初始化失败: {e}") })),
    }
}

/// Mask an API key for display: show first 4 + last 4 chars, mask the middle.
fn mask_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let len = key.len();
    if len <= 8 {
        return "****".into();
    }
    format!("{}****{}", &key[..4], &key[len - 4..])
}

async fn save_settings(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<SettingsRequest>,
) -> Json<serde_json::Value> {
    let mut users = state.users.lock().await;
    let u = match users.iter_mut().find(|u| u.id == auth.id) {
        Some(u) => u,
        None => {
            return Json(json!({ "ok": false, "error": "User not found" }));
        }
    };
    // If the submitted key looks like a mask (contains ****), keep the existing key.
    if req.ai_api_key.contains("****") {
        // Keep existing key
    } else {
        u.ai_api_key = req.ai_api_key.trim().to_string();
    }
    u.ai_base_url = req.ai_base_url.trim().to_string();
    u.ai_model = req.ai_model.trim().to_string();
    let cloned = u.clone();
    drop(users);
    state.db.save_user(&cloned).await;
    // Keep the editable config file in sync with the UI form.
    let escape = |v: &str| v.replace('"', "\\\"");
    let content = format!(
        "[model]\nbase_url = \"{}\"\napi_key = \"{}\"\nmodel = \"{}\"\n",
        escape(&cloned.ai_base_url),
        escape(&cloned.ai_api_key),
        escape(&cloned.ai_model)
    );
    let _ = std::fs::write(state.data_dir.join("config.toml"), content);
    Json(json!({ "ok": true }))
}

// ====== Reports ======

/// User report request body.
#[derive(Deserialize)]
struct ReportRequest {
    id: String,
    reason: String,
}

/// Record an app report (requires login).
async fn report_app(
    State(state): State<Arc<AppState>>,
    auth: auth::AuthUser,
    Json(req): Json<ReportRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    match market.iter_mut().find(|a| a.id == req.id) {
        Some(app) => {
            let reason = req.reason.trim();
            app.report = if reason.is_empty() {
                "User report".into()
            } else {
                reason.to_string()
            };
            let cloned = app.clone();
            state.db.save_app(&cloned).await;
            // Telemetry: app reported (anonymous, type count only)
            state
                .telemetry
                .report("app_report", json!({ "app_id": cloned.id }));
            Json(ActionResponse {
                ok: true,
                error: None,
                app: Some(cloned),
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("App not found".into()),
            app: None,
        }),
    }
}

// ====== Admin system (requires admin) ======

/// User list response.
#[derive(Serialize)]
struct AdminUsersResponse {
    users: Vec<AppUser>,
}

async fn admin_users(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<AdminUsersResponse> {
    let users = state.users.lock().await.clone();
    Json(AdminUsersResponse { users })
}

/// Admin app list (all, including under review / draft / disabled).
#[derive(Serialize)]
struct AdminAppsResponse {
    apps: Vec<MarketApp>,
}

async fn admin_apps(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<AdminAppsResponse> {
    let apps = state.market.lock().await.clone();
    Json(AdminAppsResponse { apps })
}

/// Admin user operation request body.
#[derive(Deserialize)]
struct UserToggleRequest {
    id: String,
    action: String,
}

async fn admin_user_toggle(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<UserToggleRequest>,
) -> Json<ActionResponse> {
    let mut users = state.users.lock().await;
    match users.iter_mut().find(|u| u.id == req.id) {
        Some(u) => {
            if u.role == "admin" {
                return Json(ActionResponse {
                    ok: false,
                    error: Some("Cannot disable an admin account".into()),
                    app: None,
                });
            }
            u.status = if req.action == "disable" {
                "disabled".into()
            } else {
                "active".into()
            };
            state.db.save_user(u).await;
            Json(ActionResponse {
                ok: true,
                error: None,
                app: None,
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("User not found".into()),
            app: None,
        }),
    }
}

/// Admin app review request body.
#[derive(Deserialize)]
struct AdminReviewRequest {
    id: String,
    action: String,
    note: String,
}

async fn admin_app_review(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<AdminReviewRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    match market.iter_mut().find(|a| a.id == req.id) {
        Some(app) => {
            if req.action == "approve" {
                let had_pending = promote_pending_update(app);
                app.status = "published".into();
                // Organization-shared apps stay inside the org; only public scope goes to the market.
                app.visibility = if app.share == "public" {
                    "public".into()
                } else {
                    "private".into()
                };
                app.review_note = if had_pending {
                    "新版本已通过审核".into()
                } else {
                    "Approved".into()
                };
            } else {
                // Rejecting a staged update leaves the published app (and its live version) alone.
                if !app.pending_version.is_empty() {
                    clear_pending_update(app);
                    app.review_note = if req.note.trim().is_empty() {
                        "新版本未通过审核".into()
                    } else {
                        req.note.trim().into()
                    };
                } else {
                    app.status = "draft".into();
                    app.visibility = "private".into();
                    app.review_note = if req.note.trim().is_empty() {
                        "Review not approved".into()
                    } else {
                        req.note.trim().into()
                    };
                }
            }
            let cloned = app.clone();
            state.db.save_app(&cloned).await;
            Json(ActionResponse {
                ok: true,
                error: None,
                app: Some(cloned),
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("App not found".into()),
            app: None,
        }),
    }
}

/// Admin app operation request body.
#[derive(Deserialize)]
struct AdminStatusRequest {
    id: String,
    action: String,
    /// Required for `unpublish`: shown to the app owner.
    #[serde(default)]
    note: String,
}

async fn admin_app_status(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<AdminStatusRequest>,
) -> Json<ActionResponse> {
    // Taking an app down must always explain why: the owner sees this text in "My apps".
    let note = req.note.trim().to_string();
    if req.action == "unpublish" && note.is_empty() {
        return Json(ActionResponse {
            ok: false,
            error: Some("A reason is required when unpublishing an app".into()),
            app: None,
        });
    }
    let mut market = state.market.lock().await;
    match market.iter_mut().find(|a| a.id == req.id) {
        Some(app) => match req.action.as_str() {
            "unpublish" => {
                // Pull a published app off the market / out of the org list, back to a private draft
                // so the owner can fix it and submit again. The reason stays visible to the owner.
                app.status = "draft".into();
                app.visibility = "private".into();
                clear_pending_update(app);
                app.review_note = note.clone();
            }
            "disable" => {
                app.status = "disabled".into();
                app.visibility = "private".into();
                clear_pending_update(app);
                if !note.is_empty() {
                    app.review_note = note.clone();
                }
            }
            "enable" => {
                app.status = "draft".into();
                app.visibility = "private".into();
            }
            "publish" => {
                promote_pending_update(app);
                app.status = "published".into();
                app.visibility = if app.share == "public" {
                    "public".into()
                } else {
                    "private".into()
                };
            }
            _ => {
                return Json(ActionResponse {
                    ok: false,
                    error: Some("Unknown operation".into()),
                    app: None,
                })
            }
        },
        None => {
            return Json(ActionResponse {
                ok: false,
                error: Some("App not found".into()),
                app: None,
            })
        }
    }
    let cloned = market.iter().find(|a| a.id == req.id).cloned().unwrap();
    state.db.save_app(&cloned).await;
    Json(ActionResponse {
        ok: true,
        error: None,
        app: Some(cloned),
    })
}

/// Admin edit-app request body.
#[derive(Deserialize)]
struct AdminAppEditRequest {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    platforms: Vec<String>,
}

async fn admin_app_edit(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<AdminAppEditRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    match market.iter_mut().find(|a| a.id == req.id) {
        Some(app) => {
            if !req.name.trim().is_empty() {
                app.name = req.name.trim().into();
            }
            app.description = req.description.to_string();
            if !req.tags.is_empty() {
                app.tags = req.tags.iter().filter(|s| !s.is_empty()).cloned().collect();
            }
            if !req.platforms.is_empty() {
                app.platforms = req
                    .platforms
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect();
            }
            let cloned = app.clone();
            state.db.save_app(&cloned).await;
            Json(ActionResponse {
                ok: true,
                error: None,
                app: Some(cloned),
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("App not found".into()),
            app: None,
        }),
    }
}

/// Admin delete request body.
#[derive(Deserialize)]
struct AdminAppDeleteRequest {
    id: String,
}

async fn admin_app_delete(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<AdminAppDeleteRequest>,
) -> Json<ActionResponse> {
    let mut market = state.market.lock().await;
    match market.iter().position(|a| a.id == req.id) {
        Some(i) => {
            let removed = market.remove(i);
            // Irreversible: drop the compiled artifact and every durable record for this app.
            if let Some(key) = removed.wasm.as_deref() {
                let _ = state.storage.delete(key).await;
            }
            state.db.delete_app(&req.id).await;
            Json(ActionResponse {
                ok: true,
                error: None,
                app: Some(removed),
            })
        }
        None => Json(ActionResponse {
            ok: false,
            error: Some("App not found".into()),
            app: None,
        }),
    }
}

/// Stats overview response.
#[derive(Serialize)]
struct StatsResponse {
    total_apps: u64,
    published: u64,
    reviewing: u64,
    disabled: u64,
    total_launches: u64,
    total_users: u64,
    active_users: u64,
    total_incentive: u64,
    top_apps: Vec<MarketApp>,
    users: Vec<AppUser>,
}

async fn admin_stats(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<StatsResponse> {
    let market = state.market.lock().await.clone();
    let users = state.users.lock().await.clone();

    let total_apps = market.len() as u64;
    let published = market.iter().filter(|a| a.status == "published").count() as u64;
    let reviewing = market.iter().filter(|a| a.status == "reviewing").count() as u64;
    let disabled = market.iter().filter(|a| a.status == "disabled").count() as u64;
    let total_launches: u64 = market.iter().map(|a| a.launches).sum();
    let total_users = users.len() as u64;
    let active_users = users.iter().filter(|u| u.status == "active").count() as u64;
    let total_incentive: u64 = users.iter().map(|u| u.incentive).sum();

    let mut top_apps = market.clone();
    top_apps.sort_by(|a, b| b.launches.cmp(&a.launches));
    top_apps.truncate(6);

    Json(StatsResponse {
        total_apps,
        published,
        reviewing,
        disabled,
        total_launches,
        total_users,
        active_users,
        total_incentive,
        top_apps,
        users,
    })
}

/// Prompt view/save response.
#[derive(Serialize)]
struct PromptResponse {
    ok: bool,
    version: &'static str,
    prompt: String,
    error: Option<String>,
}

async fn admin_prompt(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<PromptResponse> {
    let prompt = state.prompt.lock().await.clone();
    Json(PromptResponse {
        ok: true,
        version: aiapp_gen::SYSTEM_PROMPT_VERSION,
        prompt,
        error: None,
    })
}

/// Save request body.
#[derive(Deserialize)]
struct PromptSaveRequest {
    prompt: String,
}

async fn admin_prompt_save(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<PromptSaveRequest>,
) -> Json<PromptResponse> {
    let content = req.prompt.trim().to_string();
    if content.is_empty() {
        return Json(PromptResponse {
            ok: false,
            version: aiapp_gen::SYSTEM_PROMPT_VERSION,
            prompt: String::new(),
            error: Some("Prompt content must not be empty".into()),
        });
    }
    *state.prompt.lock().await = content.clone();
    state.db.save_prompt(&content).await;
    Json(PromptResponse {
        ok: true,
        version: aiapp_gen::SYSTEM_PROMPT_VERSION,
        prompt: content,
        error: None,
    })
}

async fn admin_prompt_reset(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<PromptResponse> {
    let default = aiapp_gen::default_system_prompt().to_string();
    *state.prompt.lock().await = default.clone();
    state.db.save_prompt(&default).await;
    Json(PromptResponse {
        ok: true,
        version: aiapp_gen::SYSTEM_PROMPT_VERSION,
        prompt: default,
        error: None,
    })
}

/// `GET /api/license`：当前授权状态（只验签，不签发）。
///
/// 公开接口：只给出状态本身与在线校验的最近结果，不暴露授权服务地址 / 授权号 / 实例 ID
/// （这些在管理员接口 [`admin_license`] 里给组织后台用）。
async fn get_license_status(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let s = license::status(&state.data_dir);
    let now = chrono::Utc::now().timestamp();
    let days_left = if s.expire_at > 0 {
        (s.expire_at - now).div_euclid(86400)
    } else {
        0
    };
    let read_only = license::read_only(&state.data_dir);
    let state_name = if s.valid {
        "active"
    } else if s.reason == "expired" {
        "expired"
    } else {
        s.reason.as_str()
    };
    let online = license_online::online_state(&state.data_dir);
    let online_enabled = license_online::OnlineConfig::from_env(&state.data_dir).enabled();
    Json(json!({
        "ok": true,
        "enforced": license::enforced(),
        "license": {
            "valid": s.valid,
            "reason": s.reason,
            "state": state_name,
            "days_left": days_left,
            "read_only": read_only,
            "company": s.company,
            "sku": s.sku,
            "seats": s.seats,
            "expire_at": s.expire_at,
            "features": s.features,
        },
        "online": {
            "enabled": online_enabled,
            "bound": license_online::OnlineConfig::from_env(&state.data_dir).credential().is_some(),
            "last_check_at": online.last_check_at,
            "last_ok": online.last_ok,
            "last_message": online.last_message,
            "next_check_at": online.next_check_at,
            "heartbeat_secs": online.heartbeat_secs,
        }
    }))
}

/// `GET /api/admin/license`：组织后台「授权」页的完整信息（含在线校验配置与续期记录）。
async fn admin_license(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
) -> Json<serde_json::Value> {
    let s = license::status(&state.data_dir);
    let now = chrono::Utc::now().timestamp();
    let days_left = if s.expire_at > 0 {
        (s.expire_at - now).div_euclid(86400)
    } else {
        0
    };
    let cfg = license_online::OnlineConfig::from_env(&state.data_dir);
    let online = license_online::online_state(&state.data_dir);
    let state_name = if s.valid {
        "active"
    } else if s.reason == "expired" {
        "expired"
    } else {
        s.reason.as_str()
    };
    let events: Vec<serde_json::Value> = license_online::events(&state.data_dir, 20)
        .into_iter()
        .map(|e| {
            json!({
                "ts": e.ts,
                "kind": e.kind,
                "actor": e.actor,
                "detail": e.detail,
                "expire_at": e.expire_at,
            })
        })
        .collect();
    Json(json!({
        "ok": true,
        "enforced": license::enforced(),
        "license": {
            "valid": s.valid,
            "reason": s.reason,
            "state": state_name,
            "days_left": days_left,
            "read_only": license::read_only(&state.data_dir),
            "company": s.company,
            "sku": s.sku,
            "seats": s.seats,
            "expire_at": s.expire_at,
            "features": s.features,
        },
        "online": {
            "enabled": cfg.enabled(),
            "pro_url": cfg.pro_url,
            "license_no": cfg.license_no,
            "instance_id": cfg.instance_id,
            "heartbeat_secs": cfg.heartbeat_secs,
            "last_check_at": online.last_check_at,
            "last_ok": online.last_ok,
            "last_message": online.last_message,
            "next_check_at": online.next_check_at,
            // 组织绑定（凭匹配码）：未绑定时 bound=false，界面显示绑定表单。
            "bound": !cfg.bind_code.is_empty(),
            "code_masked": cfg.mask_code(),
            "org_name": cfg.org_name,
            "bound_at": license_online::read_binding(&state.data_dir)
                .map(|b| b.bound_at)
                .unwrap_or(0),
        },
        "events": events,
    }))
}

/// `POST /api/license/refresh`：立即向授权服务校验（续期后点它马上生效，不必等心跳）。
async fn license_refresh(
    State(state): State<Arc<AppState>>,
    admin: auth::AdminUser,
) -> Json<serde_json::Value> {
    let actor = format!("{}（立即校验）", admin.id);
    match license_online::refresh_now(&state.data_dir, &actor).await {
        Ok(outcome) => Json(json!({
            "ok": outcome.ok,
            "message": outcome.message,
            "expire_at": outcome.expire_at,
            "renewed": outcome.renewed,
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 绑定组织请求体：授权服务地址 + 匹配码（组织后台「绑定组织」页填的）。
#[derive(Deserialize, Default)]
struct LicenseBindRequest {
    #[serde(default)]
    pro_url: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    base_url: String,
}

/// `POST /api/license/bind`：凭匹配码绑定组织（绑定即授权，同时开启在线校验）。
async fn license_bind(
    State(state): State<Arc<AppState>>,
    admin: auth::AdminUser,
    Json(req): Json<LicenseBindRequest>,
) -> Json<serde_json::Value> {
    let actor = format!("{}（绑定组织）", admin.id);
    let request = license_online::BindRequest {
        pro_url: req.pro_url,
        bind_code: req.code,
        name: req.name,
        base_url: req.base_url,
    };
    match license_online::bind_now(&state.data_dir, &request, &actor).await {
        Ok(outcome) => Json(json!({
            "ok": true,
            "message": outcome.message,
            "expire_at": outcome.expire_at,
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// `POST /api/license/unbind`：解绑组织（清掉绑定信息，回到未绑定态）。
async fn license_unbind(
    State(state): State<Arc<AppState>>,
    admin: auth::AdminUser,
) -> Json<serde_json::Value> {
    let actor = format!("{}（解绑组织）", admin.id);
    match license_online::unbind(&state.data_dir, &actor) {
        Ok(()) => Json(json!({ "ok": true })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 离线导入请求体。
#[derive(Deserialize)]
struct LicenseImportRequest {
    #[serde(default)]
    token: String,
}

/// `POST /api/license/import`：离线兜底，粘贴授权服务签发的 token。
async fn license_import(
    State(state): State<Arc<AppState>>,
    admin: auth::AdminUser,
    Json(req): Json<LicenseImportRequest>,
) -> Json<serde_json::Value> {
    let actor = format!("{}（离线导入）", admin.id);
    match license_online::import_token(&state.data_dir, &req.token, &actor) {
        Ok(p) => Json(json!({
            "ok": true,
            "company": p.company,
            "sku": p.sku,
            "seats": p.seats,
            "expire_at": p.expire_at,
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// `POST /api/admin/user/role`：修改用户角色（仅管理员）。
async fn admin_user_role(
    State(state): State<Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<UserRoleReq>,
) -> Json<serde_json::Value> {
    let role = req.role.trim();
    if !matches!(role, "admin" | "ops" | "finance" | "support" | "user") {
        return Json(json!({ "ok": false, "error": "未知角色" }));
    }

    let snapshot = {
        let mut users = state.users.lock().await;
        match users.iter_mut().find(|u| u.id == req.id) {
            Some(u) => {
                if u.id == "u_admin" && role != "admin" {
                    return Json(json!({ "ok": false, "error": "内置管理员不可降级" }));
                }
                u.role = role.to_string();
                u.clone()
            }
            None => return Json(json!({ "ok": false, "error": "用户不存在" })),
        }
    };

    state.db.save_user(&snapshot).await;
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct UserRoleReq {
    #[serde(default)]
    id: String,
    #[serde(default)]
    role: String,
}

