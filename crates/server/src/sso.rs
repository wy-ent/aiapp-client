//! Enterprise SSO: OIDC Authorization Code + PKCE.
//!
//! One protocol covers the common enterprise IdPs (Entra ID / Okta / Keycloak / Authing /
//! Google Workspace / Feishu & WeCom OIDC bridges). Trust comes from TLS + the client
//! secret; the profile is read from the IdP `userinfo` endpoint, so no JWKS verification
//! (and no extra crypto surface) is needed.
//!
//! Flow:
//!   GET /api/auth/sso/start      → 302 to the IdP, sets a 10-minute signed state cookie
//!   GET /api/auth/sso/callback   → verifies state, exchanges the code, binds the account,
//!                                  302 back to the UI with the normal `aiapp_token` cookie
//!
//! Configuration lives in the admin console (table `settings`, secret encrypted at rest
//! with AES-256-GCM derived from `AUTH_SECRET`); environment variables are only a bootstrap
//! fallback so an empty database can still start SSO without the UI.

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{auth, AppState, AppUser};

/// Settings key holding the non-secret SSO config.
const CONFIG_KEY: &str = "sso";
/// Settings key holding the AES-GCM encrypted client secret.
const SECRET_KEY: &str = "sso_client_secret";
/// Short-lived cookie binding the browser round-trip to this login attempt.
const STATE_COOKIE: &str = "aiapp_sso_state";
/// IdP round-trip must finish within this window.
const STATE_TTL: u64 = 600;
/// Normal session lifetime (same as password login).
const TOKEN_TTL: u64 = 7 * 24 * 3600;

// ---------------------------------------------------------------- configuration

fn default_display_name() -> String {
    "Enterprise SSO".to_string()
}
fn default_role() -> String {
    "user".to_string()
}
fn default_org() -> String {
    "main".to_string()
}
fn default_plan() -> String {
    "enterprise".to_string()
}
fn default_true() -> bool {
    true
}

/// Resolved SSO configuration (secret included; never serialize this directly).
#[derive(Clone, Serialize, Deserialize)]
pub struct SsoConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_display_name")]
    pub display_name: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default, skip_serializing)]
    pub client_secret: String,
    #[serde(default)]
    pub scopes: String,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub admin_groups: Vec<String>,
    #[serde(default = "default_role")]
    pub default_role: String,
    #[serde(default = "default_true")]
    pub auto_create: bool,
    #[serde(default = "default_org")]
    pub org: String,
    #[serde(default = "default_plan")]
    pub plan: String,
}

impl Default for SsoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            display_name: default_display_name(),
            issuer: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            scopes: "openid profile email".into(),
            allowed_domains: Vec::new(),
            admin_groups: Vec::new(),
            default_role: default_role(),
            auto_create: true,
            org: default_org(),
            plan: default_plan(),
        }
    }
}

impl SsoConfig {
    fn effective_scopes(&self) -> &str {
        if self.scopes.trim().is_empty() {
            "openid profile email"
        } else {
            self.scopes.as_str()
        }
    }

    fn is_usable(&self) -> bool {
        self.enabled && !self.issuer.trim().is_empty() && !self.client_id.trim().is_empty()
    }
}

/// Bootstrap-only environment configuration (`SSO_*`); the admin console overrides it.
fn from_env() -> SsoConfig {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let list = |k: &str| {
        env(k)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let mut cfg = SsoConfig {
        enabled: env("SSO_ENABLED")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false),
        issuer: env("SSO_ISSUER").unwrap_or_default(),
        client_id: env("SSO_CLIENT_ID").unwrap_or_default(),
        client_secret: env("SSO_CLIENT_SECRET").unwrap_or_default(),
        scopes: env("SSO_SCOPES").unwrap_or_else(|| "openid profile email".into()),
        allowed_domains: list("SSO_ALLOWED_DOMAINS"),
        admin_groups: list("SSO_ADMIN_GROUPS"),
        ..Default::default()
    };
    if let Some(name) = env("SSO_DISPLAY_NAME") {
        cfg.display_name = name;
    }
    if let Some(role) = env("SSO_DEFAULT_ROLE") {
        cfg.default_role = role;
    }
    if let Some(org) = env("SSO_ORG") {
        cfg.org = org;
    }
    if !cfg.issuer.is_empty() && !cfg.client_id.is_empty() && env("SSO_ENABLED").is_none() {
        // Presence of issuer + client id is enough to expose the button in env-only setups.
        cfg.enabled = true;
    }
    cfg
}

/// Load the effective config: admin-console settings first, environment as fallback.
pub async fn load_config(state: &AppState) -> SsoConfig {
    let mut cfg = match state.db.get_setting(CONFIG_KEY).await {
        Some(raw) => serde_json::from_str::<SsoConfig>(&raw).unwrap_or_default(),
        None => from_env(),
    };
    let stored_secret = state.db.get_setting(SECRET_KEY).await;
    let secret = match stored_secret {
        Some(encrypted) => decrypt_secret(&state.auth_secret, &encrypted)
            .unwrap_or_else(|| cfg.client_secret.clone()),
        None => cfg.client_secret.clone(),
    };
    if secret.trim().is_empty() {
        cfg.client_secret = from_env().client_secret;
    } else {
        cfg.client_secret = secret;
    }
    cfg
}

// ---------------------------------------------------------------- secret at rest

/// Symmetric key derived from `AUTH_SECRET` (SQLite/PG only ever sees ciphertext).
fn master_key(auth_secret: &str) -> [u8; 32] {
    let digest = Sha256::digest(format!("aiapp::sso::v1::{auth_secret}").as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

pub(crate) fn encrypt_secret(auth_secret: &str, plain: &str) -> Option<String> {
    let key = master_key(auth_secret);
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plain.as_bytes())
        .ok()?;
    let mut blob = nonce.to_vec();
    blob.extend_from_slice(&ciphertext);
    Some(format!("v1:{}", STANDARD.encode(blob)))
}

pub(crate) fn decrypt_secret(auth_secret: &str, stored: &str) -> Option<String> {
    let b64 = stored.strip_prefix("v1:")?;
    let blob = STANDARD.decode(b64).ok()?;
    if blob.len() <= 12 {
        return None;
    }
    let key = master_key(auth_secret);
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let plain = cipher
        .decrypt(Nonce::from_slice(&blob[..12]), &blob[12..])
        .ok()?;
    String::from_utf8(plain).ok()
}

// ---------------------------------------------------------------- discovery

#[derive(Clone, Deserialize)]
pub struct Endpoints {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub userinfo_endpoint: Option<String>,
}

type DiscoveryCache = Option<(String, Instant, Endpoints)>;
static DISCOVERY: OnceLock<tokio::sync::Mutex<DiscoveryCache>> = OnceLock::new();

async fn discover(issuer: &str) -> Result<Endpoints, String> {
    let cache = DISCOVERY.get_or_init(|| tokio::sync::Mutex::new(None));
    {
        let guard = cache.lock().await;
        if let Some((cached_issuer, at, endpoints)) = guard.as_ref() {
            if cached_issuer == issuer && at.elapsed() < Duration::from_secs(3600) {
                return Ok(endpoints.clone());
            }
        }
    }

    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let response = reqwest::Client::new()
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("discovery request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("discovery returned HTTP {}", response.status()));
    }
    let doc: Value = response
        .json()
        .await
        .map_err(|e| format!("invalid discovery document: {e}"))?;
    let str_at = |key: &str| doc.get(key).and_then(Value::as_str).map(str::to_string);
    let endpoints = Endpoints {
        authorization_endpoint: str_at("authorization_endpoint")
            .ok_or("discovery document has no authorization_endpoint")?,
        token_endpoint: str_at("token_endpoint")
            .ok_or("discovery document has no token_endpoint")?,
        userinfo_endpoint: str_at("userinfo_endpoint"),
    };
    *cache.lock().await = Some((issuer.to_string(), Instant::now(), endpoints.clone()));
    Ok(endpoints)
}

// ---------------------------------------------------------------- state cookie

#[derive(Serialize, Deserialize)]
struct StateClaims {
    /// Always "sso_state"; distinguishes this token from a session token.
    sub: String,
    state: String,
    verifier: String,
    redirect: String,
    exp: usize,
}

fn sign_state(secret: &str, claims: &StateClaims) -> Option<String> {
    encode(
        &Header::default(),
        claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .ok()
}

fn verify_state(secret: &str, token: &str) -> Option<StateClaims> {
    let data = decode::<StateClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::new(Algorithm::HS256),
    )
    .ok()?;
    if data.claims.sub != "sso_state" {
        return None;
    }
    Some(data.claims)
}

// ---------------------------------------------------------------- helpers

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|pair| {
        let (k, v) = pair.trim().split_once('=')?;
        (k.trim() == name).then(|| v.trim().to_string())
    })
}

/// Public base URL: `PUBLIC_BASE_URL` when set, otherwise derived from the request.
fn base_url(headers: &HeaderMap) -> String {
    if let Ok(v) = std::env::var("PUBLIC_BASE_URL") {
        let v = v.trim().trim_end_matches('/');
        if !v.is_empty() {
            return v.to_string();
        }
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("http");
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:8080");
    format!("{proto}://{host}")
}

fn redirect_uri(headers: &HeaderMap) -> String {
    format!("{}/api/auth/sso/callback", base_url(headers))
}

/// Only same-site absolute paths are accepted as post-login targets.
fn safe_redirect(target: &str) -> String {
    let target = target.trim();
    if target.starts_with('/') && !target.starts_with("//") && !target.contains(['\r', '\n']) {
        target.to_string()
    } else {
        "/".to_string()
    }
}

fn append_query(path: &str, kv: &str) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}{kv}")
}

fn redirect_response(location: &str, cookies: &[String]) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

fn session_cookie(token: &str, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("aiapp_token={token}; HttpOnly; Path=/; Max-Age={TOKEN_TTL}; SameSite=Lax{secure}")
}

fn error_redirect(code: &str) -> Response {
    redirect_response(&format!("/?sso_error={code}"), &[])
}

fn value_str<'a>(value: &'a Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value.get(*key).and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    })
}

fn groups_of(value: &Value) -> Vec<String> {
    match value.get("groups") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(raw)) => raw
            .split([',', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Stable identity namespace for one issuer.
fn provider_key(issuer: &str) -> String {
    url::Url::parse(issuer)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| issuer.trim().to_string())
}

// ---------------------------------------------------------------- public endpoints

/// Login capabilities of this deployment (drives the "Enterprise login" button).
pub async fn providers(State(state): State<std::sync::Arc<AppState>>) -> Json<Value> {
    let cfg = load_config(&state).await;
    Json(json!({
        "ok": true,
        "sso": { "enabled": cfg.is_usable(), "name": cfg.display_name }
    }))
}

#[derive(Deserialize, Default)]
pub struct StartQuery {
    #[serde(default)]
    redirect: Option<String>,
}

/// Begin the OIDC flow: build the authorize URL and pin state + PKCE verifier in a cookie.
pub async fn start(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<StartQuery>,
) -> Response {
    let cfg = load_config(&state).await;
    if !cfg.is_usable() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "sso_not_configured" })),
        )
            .into_response();
    }

    let endpoints = match discover(&cfg.issuer).await {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[sso] {e}");
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": "idp_unreachable" })),
            )
                .into_response();
        }
    };

    let state_token = random_hex(24);
    let verifier = random_hex(48);
    let challenge = pkce_challenge(&verifier);
    let claims = StateClaims {
        sub: "sso_state".into(),
        state: state_token.clone(),
        verifier,
        redirect: safe_redirect(query.redirect.as_deref().unwrap_or("/")),
        exp: (now_secs() + STATE_TTL) as usize,
    };
    let Some(state_jwt) = sign_state(&state.auth_secret, &claims) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": "state_sign_failed" })),
        )
            .into_response();
    };

    let Ok(mut url) = url::Url::parse(&endpoints.authorization_endpoint) else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": "invalid_authorization_endpoint" })),
        )
            .into_response();
    };
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", cfg.client_id.trim())
        .append_pair("redirect_uri", &redirect_uri(&headers))
        .append_pair("scope", cfg.effective_scopes())
        .append_pair("state", &state_token)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let secure = base_url(&headers).starts_with("https://");
    let secure_flag = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{STATE_COOKIE}={state_jwt}; HttpOnly; Path=/; Max-Age={STATE_TTL}; SameSite=Lax{secure_flag}"
    );
    redirect_response(url.as_str(), &[cookie])
}

#[derive(Deserialize, Default)]
pub struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Finish the OIDC flow: verify state, exchange the code, bind the account, set the session.
pub async fn callback(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let cfg = load_config(&state).await;
    if !cfg.is_usable() {
        return error_redirect("sso_not_configured");
    }
    if let Some(error) = query.error.as_deref() {
        return error_redirect(&format!("idp_{}", error.replace([' ', '-'], "_")));
    }
    let (Some(code), Some(returned_state)) = (query.code, query.state) else {
        return error_redirect("missing_code");
    };
    let Some(cookie) = read_cookie(&headers, STATE_COOKIE) else {
        return error_redirect("state_missing");
    };
    let Some(claims) = verify_state(&state.auth_secret, &cookie) else {
        return error_redirect("state_invalid");
    };
    if claims.state != returned_state {
        return error_redirect("state_mismatch");
    }
    if (claims.exp as u64) < now_secs() {
        return error_redirect("state_expired");
    }

    let endpoints = match discover(&cfg.issuer).await {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[sso] {e}");
            return error_redirect("idp_unreachable");
        }
    };
    let redirect_uri = redirect_uri(&headers);
    let client = reqwest::Client::new();

    // 1) code → tokens (client_secret_basic / client_secret_post both work).
    let token_response = client
        .post(&endpoints.token_endpoint)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("client_id", cfg.client_id.trim()),
            ("client_secret", cfg.client_secret.trim()),
            ("code_verifier", claims.verifier.as_str()),
        ])
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let token_body: Value = match token_response {
        Ok(resp) => {
            let status = resp.status();
            match resp.json::<Value>().await {
                Ok(body) => {
                    if !status.is_success() {
                        eprintln!("[sso] token endpoint rejected the code: {body}");
                        return error_redirect("token_rejected");
                    }
                    body
                }
                Err(e) => {
                    eprintln!("[sso] invalid token response: {e}");
                    return error_redirect("token_invalid");
                }
            }
        }
        Err(e) => {
            eprintln!("[sso] token exchange failed: {e}");
            return error_redirect("idp_unreachable");
        }
    };
    let Some(access_token) = token_body
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return error_redirect("no_access_token");
    };

    // 2) profile from the userinfo endpoint (trusted over TLS, no JWKS needed).
    let Some(userinfo_url) = endpoints.userinfo_endpoint.clone() else {
        eprintln!("[sso] issuer exposes no userinfo_endpoint");
        return error_redirect("no_userinfo_endpoint");
    };
    let profile: Value = match client
        .get(&userinfo_url)
        .bearer_auth(&access_token)
        .timeout(Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[sso] invalid userinfo response: {e}");
                return error_redirect("userinfo_invalid");
            }
        },
        Ok(resp) => {
            eprintln!("[sso] userinfo returned HTTP {}", resp.status());
            return error_redirect("userinfo_failed");
        }
        Err(e) => {
            eprintln!("[sso] userinfo request failed: {e}");
            return error_redirect("idp_unreachable");
        }
    };

    let Some(subject) = value_str(&profile, &["sub"]) else {
        return error_redirect("missing_subject");
    };
    let email = value_str(&profile, &["email"]).unwrap_or_default();
    let display = value_str(&profile, &["name", "preferred_username", "nickname"])
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            email
                .split('@')
                .next()
                .map(str::to_string)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| subject.clone());

    // 3) tenant guard: optional email-domain allowlist.
    if !cfg.allowed_domains.is_empty() {
        let domain = email
            .rsplit_once('@')
            .map(|(_, d)| d.to_ascii_lowercase())
            .unwrap_or_default();
        let allowed = cfg
            .allowed_domains
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(&domain) && !domain.is_empty());
        if !allowed {
            return error_redirect("domain_not_allowed");
        }
    }

    let provider = provider_key(&cfg.issuer);
    let groups = groups_of(&profile);
    let wants_admin = groups.iter().any(|g| {
        cfg.admin_groups
            .iter()
            .any(|allowed| allowed.trim() == g.trim())
    });

    // 4) account binding: identity first, then a verified email (one account for personal + SSO),
    //    then provisioning on demand.
    let mut existing_id = state.db.find_sso_user(&provider, &subject).await;
    if existing_id.is_none() && !email.is_empty() {
        existing_id = state.db.find_user_by_email(&email).await;
        if let Some(id) = existing_id.clone() {
            // First SSO sign-in for an existing password account: link them instead of duplicating.
            state
                .db
                .save_sso_identity(&provider, &subject, &id, &email)
                .await;
        }
    }
    let mut user = match existing_id.as_deref() {
        Some(id) => state.db.get_user(id).await,
        None => None,
    };

    if user.is_none() {
        if !cfg.auto_create {
            return error_redirect("user_not_provisioned");
        }
        let digest = Sha256::digest(format!("{provider}::{subject}").as_bytes());
        let id = format!("u_sso_{}", &hex::encode(digest)[..16]);
        user = state.db.get_user(&id).await;
        if user.is_none() {
            let created = AppUser {
                id: id.clone(),
                name: display.clone(),
                role: if wants_admin {
                    "admin".into()
                } else {
                    cfg.default_role.clone()
                },
                status: "active".into(),
                apps_generated: 0,
                launches: 0,
                incentive: 0,
                org: cfg.org.clone(),
                created_at: crate::chrono_now(),
                installed: Vec::new(),
                // SSO accounts never carry a local password.
                password_hash: String::new(),
                ai_api_key: String::new(),
                ai_base_url: String::new(),
                ai_model: String::new(),
                plan: cfg.plan.clone(),
                ad_bonus: 0,
            };
            state.db.save_user(&created).await;
            user = Some(created);
        }
        state
            .db
            .save_sso_identity(&provider, &subject, &id, &email)
            .await;
        state.db.save_user_email(&id, &email).await;
    }

    let Some(mut user) = user else {
        return error_redirect("user_lookup_failed");
    };
    if user.status != "active" {
        return error_redirect("account_disabled");
    }
    // Promote through IdP groups; never demote automatically (a broken claim must not lock an admin out).
    if wants_admin && user.role != "admin" {
        user.role = "admin".into();
    }
    if !display.trim().is_empty() && user.name != display {
        user.name = display.clone();
    }
    state.db.save_user(&user).await;
    state
        .db
        .save_sso_identity(&provider, &subject, &user.id, &email)
        .await;
    state.db.save_user_email(&user.id, &email).await;

    // 5) session: same cookie/format as the password login.
    let Ok(token) = auth::make_token(&state.auth_secret, &user.id, &user.role, "") else {
        return error_redirect("token_sign_failed");
    };
    let secure = base_url(&headers).starts_with("https://");
    let target = append_query(&safe_redirect(&claims.redirect), "sso=ok");
    redirect_response(&target, &[session_cookie(&token, secure)])
}

// ---------------------------------------------------------------- admin endpoints

/// Non-secret view of the configuration returned to the admin console.
fn public_view(cfg: &SsoConfig, headers: &HeaderMap) -> Value {
    json!({
        "enabled": cfg.enabled,
        "display_name": cfg.display_name,
        "issuer": cfg.issuer,
        "client_id": cfg.client_id,
        "scopes": cfg.effective_scopes(),
        "allowed_domains": cfg.allowed_domains,
        "admin_groups": cfg.admin_groups,
        "default_role": cfg.default_role,
        "auto_create": cfg.auto_create,
        "org": cfg.org,
        "plan": cfg.plan,
        "secret_set": !cfg.client_secret.trim().is_empty(),
        "redirect_uri": redirect_uri(headers),
    })
}

/// `GET /api/admin/sso` — read the current SSO configuration (secret masked).
pub async fn admin_get(
    State(state): State<std::sync::Arc<AppState>>,
    _admin: auth::AdminUser,
    headers: HeaderMap,
) -> Json<Value> {
    let cfg = load_config(&state).await;
    Json(json!({ "ok": true, "config": public_view(&cfg, &headers) }))
}

/// Body of `POST /api/admin/sso`.
#[derive(Deserialize, Default)]
pub struct SaveRequest {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    issuer: String,
    #[serde(default)]
    client_id: String,
    /// Empty / omitted = keep the stored secret.
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    scopes: String,
    #[serde(default)]
    allowed_domains: Vec<String>,
    #[serde(default)]
    admin_groups: Vec<String>,
    #[serde(default)]
    default_role: String,
    #[serde(default)]
    auto_create: Option<bool>,
    #[serde(default)]
    org: String,
    #[serde(default)]
    plan: String,
}

/// `POST /api/admin/sso` — save the configuration (secret encrypted at rest).
pub async fn admin_save(
    State(state): State<std::sync::Arc<AppState>>,
    _admin: auth::AdminUser,
    headers: HeaderMap,
    Json(req): Json<SaveRequest>,
) -> Response {
    let mut cfg = load_config(&state).await;
    let issuer = req.issuer.trim().to_string();
    let client_id = req.client_id.trim().to_string();

    if !issuer.is_empty() {
        match url::Url::parse(&issuer) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {}
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "issuer must be an http(s) URL" })),
                )
                    .into_response()
            }
        }
    }
    if req.enabled && (issuer.is_empty() || client_id.is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "issuer and client_id are required when SSO is enabled" })),
        )
            .into_response();
    }

    // Secret: keep the old one unless a new value is supplied.
    let new_secret = req.client_secret.trim();
    if !new_secret.is_empty() {
        match encrypt_secret(&state.auth_secret, new_secret) {
            Some(encrypted) => state.db.set_setting(SECRET_KEY, &encrypted).await,
            None => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": "failed to encrypt the client secret" })),
                )
                    .into_response()
            }
        }
        cfg.client_secret = new_secret.to_string();
    }
    if req.enabled && cfg.client_secret.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "client_secret is required when SSO is enabled" })),
        )
            .into_response();
    }

    cfg.enabled = req.enabled;
    if !req.display_name.trim().is_empty() {
        cfg.display_name = req.display_name.trim().to_string();
    }
    cfg.issuer = issuer;
    cfg.client_id = client_id;
    if !req.scopes.trim().is_empty() {
        cfg.scopes = req.scopes.trim().to_string();
    }
    cfg.allowed_domains = req
        .allowed_domains
        .into_iter()
        .map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    cfg.admin_groups = req
        .admin_groups
        .into_iter()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty())
        .collect();
    if !req.default_role.trim().is_empty() {
        cfg.default_role = req.default_role.trim().to_string();
    }
    if let Some(auto_create) = req.auto_create {
        cfg.auto_create = auto_create;
    }
    if !req.org.trim().is_empty() {
        cfg.org = req.org.trim().to_string();
    }
    if !req.plan.trim().is_empty() {
        cfg.plan = req.plan.trim().to_string();
    }

    // `client_secret` is `skip_serializing`, so this JSON never contains it.
    match serde_json::to_string(&cfg) {
        Ok(raw) => state.db.set_setting(CONFIG_KEY, &raw).await,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response()
        }
    }
    Json(json!({ "ok": true, "config": public_view(&cfg, &headers) })).into_response()
}

#[derive(Deserialize, Default)]
pub struct TestRequest {
    #[serde(default)]
    issuer: Option<String>,
}

/// `POST /api/admin/sso/test` — verify discovery for the given (or saved) issuer.
pub async fn admin_test(
    State(state): State<std::sync::Arc<AppState>>,
    _admin: auth::AdminUser,
    Json(req): Json<TestRequest>,
) -> Json<Value> {
    let cfg = load_config(&state).await;
    let issuer = req
        .issuer
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.issuer.clone());
    if issuer.is_empty() {
        return Json(json!({ "ok": false, "error": "issuer is required" }));
    }
    match discover(&issuer).await {
        Ok(endpoints) => Json(json!({
            "ok": true,
            "authorization_endpoint": endpoints.authorization_endpoint,
            "token_endpoint": endpoints.token_endpoint,
            "userinfo_endpoint": endpoints.userinfo_endpoint,
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}
