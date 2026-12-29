//! 在线授权：匹配码绑定、启动校验、定时心跳、续期下发与离线码兜底。
//!
//! 契约（由 Pro 授权服务提供；两种凭据二选一，匹配码优先）：
//!   POST /v1/org/bind     { code, instance_id, name?, base_url?, version? }  首次绑定
//!   POST /v1/org/refresh  { code, instance_id, version? }                    心跳 / 续期
//!   POST /v1/license/activate | /v1/license/refresh  { license_no, … }       旧的授权号方式
//!   response: { ok, token?, next_refresh_secs?, org?: { … }, license?: { … }, error? }
//!
//! 工作方式：
//! - 凭据来自组织后台「绑定组织」页（落 `<DATA_DIR>/org_binding.json`），或环境变量；
//! - 启动时校验一次（本地还没有 token 走 bind/activate，已有则走 refresh）；
//! - 之后每 `AIAPP_LICENSE_HEARTBEAT_SECS`（默认 6 小时）刷新一次，成功则把新 token 写回
//!   `<DATA_DIR>/license.txt`——运营后台续期后，下一次心跳就自动拿到新的到期日；
//! - 未绑定 / 未配置时以 `IDLE_POLL_SECS` 为间隔等界面绑定，完全不联网；
//! - 连不上授权服务时保持现有本地 token（离线兜底），`AIAPP_ENFORCE_LICENSE` 语义不变；
//! - 每次校验结果落 `<DATA_DIR>/license_online.json`，历史落 `license_events.jsonl`。
//!
//! 配置（环境变量）：
//! - `AIAPP_PRO_URL`：授权服务地址（与遥测共用；空表示不启用在线校验）
//! - `AIAPP_PRO_API_KEY`：可选，`X-Api-Key`
//! - `AIAPP_BIND_CODE`：匹配码（运营后台建组织时生成，绑定即授权）
//! - `AIAPP_LICENSE_NO`：授权号（旧的在线激活凭据，匹配码为空时使用）
//! - `AIAPP_INSTANCE_ID`：实例 ID；空则首次启动生成并落盘 `<DATA_DIR>/instance_id`
//! - `AIAPP_LICENSE_HEARTBEAT_SECS`：心跳间隔秒数，默认 21600（6 小时），下限 300

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::license;

/// 默认心跳间隔（秒）。
pub const HEARTBEAT_DEFAULT_SECS: u64 = 6 * 3600;
/// 校验失败后的重试间隔上限（秒），避免授权服务短暂不可用时长时间不再尝试。
const RETRY_MAX_SECS: u64 = 600;

const STATE_FILE: &str = "license_online.json";
const EVENTS_FILE: &str = "license_events.jsonl";
const INSTANCE_FILE: &str = "instance_id";
/// 组织绑定信息（凭码绑定后落盘，配置优先取环境变量，其次取它）。
const BINDING_FILE: &str = "org_binding.json";
/// 未绑定 / 未配置时的等待间隔（秒）：不联网，只等界面绑定或环境变量补齐。
const IDLE_POLL_SECS: u64 = 60;

fn env_trim(key: &str) -> String {
    std::env::var(key)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

/// 环境变量优先，空则取落盘值。
fn pick_env(key: &str, fallback: &str) -> String {
    let v = env_trim(key);
    if v.is_empty() {
        fallback.trim().to_string()
    } else {
        v
    }
}

fn date_text(ts: i64) -> String {
    if ts <= 0 {
        return "长期".to_string();
    }
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "-".to_string())
}

/// 组织绑定信息：组织后台「绑定组织」页填的授权服务地址 + 匹配码（落 `org_binding.json`）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OrgBinding {
    #[serde(default)]
    pub pro_url: String,
    #[serde(default)]
    pub bind_code: String,
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub org_name: String,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub bound_at: i64,
    /// 上报给授权服务的实例名称 / 地址（可留空，运营后台可手工补）。
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
}

/// 已落盘的绑定信息（没有则返回 `None`）。
pub fn read_binding(data_dir: &Path) -> Option<OrgBinding> {
    std::fs::read_to_string(data_dir.join(BINDING_FILE))
        .ok()
        .and_then(|s| serde_json::from_str::<OrgBinding>(&s).ok())
        .filter(|b| !b.bind_code.trim().is_empty())
}

fn write_binding(data_dir: &Path, binding: &OrgBinding) {
    let path = data_dir.join(BINDING_FILE);
    let tmp = data_dir.join(format!("{BINDING_FILE}.tmp"));
    let body = match serde_json::to_vec_pretty(binding) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[license] 序列化组织绑定信息失败：{e}");
            return;
        }
    };
    if std::fs::create_dir_all(data_dir).is_err() || std::fs::write(&tmp, body).is_err() {
        eprintln!("[license] 写入组织绑定信息失败（{}）", path.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        eprintln!("[license] 替换组织绑定信息失败（{}）：{e}", path.display());
    }
}

/// 清除绑定信息（解绑后不再自动校验）。
pub fn clear_binding(data_dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(data_dir.join(BINDING_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除绑定信息失败：{e}")),
    }
}

/// 匹配码脱敏（`AORG-7F3K-••••-4M8X`）：只给展示用，不回传完整码。
pub fn mask_code(code: &str) -> String {
    let c = code.trim().to_ascii_uppercase();
    let parts: Vec<&str> = c.split('-').collect();
    match parts.len() {
        4 => format!("{}-{}-••••-{}", parts[0], parts[1], parts[3]),
        _ if c.len() > 6 => format!("{}••••{}", &c[..4], &c[c.len() - 4..]),
        _ => c,
    }
}

/// 在线凭据：匹配码（组织绑定）或旧的授权号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential<'a> {
    Code(&'a str),
    LicenseNo(&'a str),
}

/// 在线校验配置。
#[derive(Debug, Clone)]
pub struct OnlineConfig {
    pub pro_url: String,
    pub api_key: String,
    /// 匹配码（组织绑定凭据）；非空时走 `/v1/org/*`。
    pub bind_code: String,
    /// 旧的授权号凭据；`bind_code` 为空时才用。
    pub license_no: String,
    pub instance_id: String,
    /// 上报给授权服务展示的实例信息（可留空，运营后台可手工补）。
    pub name: String,
    pub base_url: String,
    pub heartbeat_secs: u64,
    /// 已绑定的组织名称（仅展示用；未绑定为空）。
    pub org_name: String,
}

impl OnlineConfig {
    /// 从环境变量读取（只读，不产生文件）：实例 ID 取 `AIAPP_INSTANCE_ID`，否则取已落盘的
    /// `<DATA_DIR>/instance_id`。需要落盘时由 [`OnlineConfig::ensure_instance_id`] 显式完成，
    /// 免得每个 HTTP 读接口都变成会写文件的副作用。
    ///
    /// 未配 `AIAPP_PRO_URL` + `AIAPP_LICENSE_NO` 时 `enabled()` 为假，纯离线部署不产生额外文件。
    pub fn from_env(data_dir: &Path) -> Self {
        let binding = read_binding(data_dir).unwrap_or_default();
        // 环境变量优先，其次取组织后台绑定的信息。
        let pro_url = {
            let env_url = env_trim("AIAPP_PRO_URL");
            let raw = if env_url.is_empty() {
                binding.pro_url.clone()
            } else {
                env_url
            };
            raw.trim_end_matches('/').to_string()
        };
        let api_key = env_trim("AIAPP_PRO_API_KEY");
        let bind_code = {
            let env_code = env_trim("AIAPP_BIND_CODE");
            if env_code.is_empty() {
                binding.bind_code.clone()
            } else {
                env_code
            }
        };
        let license_no = env_trim("AIAPP_LICENSE_NO");
        let heartbeat_secs = env_trim("AIAPP_LICENSE_HEARTBEAT_SECS")
            .parse::<u64>()
            .ok()
            .filter(|v| *v >= 300)
            .unwrap_or(HEARTBEAT_DEFAULT_SECS);
        let mut instance_id = env_trim("AIAPP_INSTANCE_ID");
        if instance_id.is_empty() {
            instance_id = read_instance_id(data_dir);
        }
        OnlineConfig {
            pro_url,
            api_key,
            bind_code,
            license_no,
            instance_id,
            name: pick_env("AIAPP_INSTANCE_NAME", &binding.name),
            base_url: pick_env("AIAPP_PUBLIC_URL", &binding.base_url),
            heartbeat_secs,
            org_name: binding.org_name.clone(),
        }
    }

    /// 已配置在线校验但还没有实例 ID 时，生成一个并落盘（首次启动时调用）。
    pub fn ensure_instance_id(&mut self, data_dir: &Path) {
        if self.instance_id.is_empty() && !self.pro_url.is_empty() && self.credential().is_some() {
            self.instance_id = load_or_create_instance_id(data_dir);
        }
    }

    /// 当前凭据：匹配码优先，其次旧的授权号；都没有则为 `None`。
    pub fn credential(&self) -> Option<Credential<'_>> {
        if !self.bind_code.trim().is_empty() {
            Some(Credential::Code(self.bind_code.as_str()))
        } else if !self.license_no.trim().is_empty() {
            Some(Credential::LicenseNo(self.license_no.as_str()))
        } else {
            None
        }
    }

    /// 匹配码脱敏文本（未用匹配码时为空）。
    pub fn mask_code(&self) -> String {
        if self.bind_code.trim().is_empty() {
            String::new()
        } else {
            mask_code(&self.bind_code)
        }
    }

    /// 是否启用了在线校验（地址、凭据、实例 ID 三者齐备）。
    pub fn enabled(&self) -> bool {
        !self.pro_url.is_empty() && self.credential().is_some() && !self.instance_id.is_empty()
    }
}

/// 最近一次在线校验的结果（给 `/api/license` 与组织后台展示）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OnlineState {
    #[serde(default)]
    pub last_check_at: i64,
    #[serde(default)]
    pub last_ok: bool,
    #[serde(default)]
    pub last_message: String,
    #[serde(default)]
    pub next_check_at: i64,
    #[serde(default)]
    pub heartbeat_secs: u64,
    #[serde(default)]
    pub instance_id: String,
    /// 旧的授权号凭据（匹配码绑定后为空）。
    #[serde(default)]
    pub license_no: String,
    #[serde(default)]
    pub pro_url: String,
    /// 匹配码脱敏文本与组织名称（凭码绑定时给界面展示）。
    #[serde(default)]
    pub code_masked: String,
    #[serde(default)]
    pub org_name: String,
}

/// 续期 / 校验历史中的一条。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseEvent {
    pub ts: i64,
    /// activate / refresh / renew / import / error
    pub kind: String,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub expire_at: i64,
}

fn read_instance_id(data_dir: &Path) -> String {
    std::fs::read_to_string(data_dir.join(INSTANCE_FILE))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn load_or_create_instance_id(data_dir: &Path) -> String {
    let existing = read_instance_id(data_dir);
    if !existing.is_empty() {
        return existing;
    }
    let path = data_dir.join(INSTANCE_FILE);
    let id = format!("inst_{}", random_hex8());
    if std::fs::create_dir_all(data_dir).is_ok() {
        if let Err(e) = std::fs::write(&path, &id) {
            eprintln!("[license] 写入实例 ID 失败（{}）：{e}", path.display());
        }
    }
    id
}

fn random_hex8() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 4];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn read_state(data_dir: &Path) -> OnlineState {
    std::fs::read_to_string(data_dir.join(STATE_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_state(data_dir: &Path, state: &OnlineState) {
    let path = data_dir.join(STATE_FILE);
    let tmp = data_dir.join(format!("{STATE_FILE}.tmp"));
    let body = match serde_json::to_vec_pretty(state) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[license] 序列化在线校验状态失败：{e}");
            return;
        }
    };
    if std::fs::create_dir_all(data_dir).is_err() || std::fs::write(&tmp, body).is_err() {
        eprintln!("[license] 写入在线校验状态失败（{}）", path.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        eprintln!("[license] 替换在线校验状态失败（{}）：{e}", path.display());
    }
}

/// 最近一次在线校验结果（文件不存在时返回默认值）。
pub fn online_state(data_dir: &Path) -> OnlineState {
    read_state(data_dir)
}

fn append_event(data_dir: &Path, event: &LicenseEvent) {
    let path = data_dir.join(EVENTS_FILE);
    let line = match serde_json::to_string(event) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[license] 序列化授权事件失败：{e}");
            return;
        }
    };
    if std::fs::create_dir_all(data_dir).is_err() {
        return;
    }
    use std::io::Write;
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if let Err(e) = writeln!(f, "{line}") {
                eprintln!("[license] 写入授权事件失败（{}）：{e}", path.display());
            }
        }
        Err(e) => eprintln!("[license] 打开授权事件文件失败（{}）：{e}", path.display()),
    }
}

/// 续期 / 校验历史，最新在前，最多 `limit` 条。
pub fn events(data_dir: &Path, limit: usize) -> Vec<LicenseEvent> {
    let text = match std::fs::read_to_string(data_dir.join(EVENTS_FILE)) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut list: Vec<LicenseEvent> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<LicenseEvent>(l).ok())
        .collect();
    list.reverse();
    list.truncate(limit);
    list
}

/// Pro 侧的错误码 → 中文提示（未知码原样返回）。
fn error_text(code: &str) -> String {
    match code {
        "unknown_license" => "授权号不存在".to_string(),
        "license_revoked" => "授权已被吊销".to_string(),
        "unknown_code" => "匹配码无效".to_string(),
        "org_disabled" => "该组织已停用，请联系授权方".to_string(),
        "instance_disabled" => "实例已被停用".to_string(),
        "sign_failed" => "授权服务签发 token 失败".to_string(),
        other => format!("授权服务返回错误：{other}"),
    }
}

/// 一次在线校验的结果摘要（返回给接口 / 日志）。
pub struct SyncOutcome {
    pub ok: bool,
    pub message: String,
    pub expire_at: i64,
    /// 这次校验是否把到期日往后推了（续期生效）。
    pub renewed: bool,
}

fn sync_failed(cfg: &OnlineConfig, data_dir: &Path, message: String) -> SyncOutcome {
    let now = chrono::Utc::now().timestamp();
    let state = OnlineState {
        last_check_at: now,
        last_ok: false,
        last_message: message.clone(),
        next_check_at: now + (cfg.heartbeat_secs.min(RETRY_MAX_SECS) as i64),
        heartbeat_secs: cfg.heartbeat_secs,
        instance_id: cfg.instance_id.clone(),
        license_no: cfg.license_no.clone(),
        pro_url: cfg.pro_url.clone(),
        code_masked: cfg.mask_code(),
        org_name: cfg.org_name.clone(),
    };
    write_state(data_dir, &state);
    SyncOutcome {
        ok: false,
        message,
        expire_at: 0,
        renewed: false,
    }
}

async fn call(cfg: &OnlineConfig, path: &str, body: &Value) -> Result<Value, String> {
    let url = format!("{}{}", cfg.pro_url, path);
    let client = reqwest::Client::new();
    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(10))
        .json(body);
    if !cfg.api_key.is_empty() {
        req = req.header("X-Api-Key", &cfg.api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("连不上授权服务（{url}）：{e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("读取授权服务响应失败：{e}"))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| format!("授权服务响应无法解析（HTTP {status}）"))?;
    Ok(value)
}

/// 向授权服务激活 / 刷新，成功则把新 token 写回 `<DATA_DIR>/license.txt`。
///
/// `kind` 只影响日志与历史记录的措辞（`activate` / `refresh`）：两者在服务端是同一套逻辑，
/// 都会重新签发 token，因此续期后任一次调用都能拿到新到期日。
pub async fn sync_online(
    cfg: &OnlineConfig,
    data_dir: &Path,
    kind: &str,
    actor: &str,
) -> SyncOutcome {
    let cred = match cfg.credential() {
        Some(c) if !cfg.pro_url.is_empty() && !cfg.instance_id.is_empty() => c,
        _ => {
            return sync_failed(
                cfg,
                data_dir,
                "未绑定组织（需要授权服务地址与匹配码）".to_string(),
            );
        }
    };
    let before = license::status(data_dir).expire_at;
    let first = matches!(kind, "activate" | "bind");
    let mut body = match cred {
        Credential::Code(code) => json!({
            "code": code,
            "instance_id": cfg.instance_id,
            "version": env!("CARGO_PKG_VERSION"),
        }),
        Credential::LicenseNo(no) => json!({
            "license_no": no,
            "instance_id": cfg.instance_id,
            "version": env!("CARGO_PKG_VERSION"),
        }),
    };
    if !cfg.name.is_empty() {
        body["name"] = json!(cfg.name);
    }
    if !cfg.base_url.is_empty() {
        body["base_url"] = json!(cfg.base_url);
    }
    let path = match (cred, first) {
        (Credential::Code(_), true) => "/v1/org/bind",
        (Credential::Code(_), false) => "/v1/org/refresh",
        (Credential::LicenseNo(_), true) => "/v1/license/activate",
        (Credential::LicenseNo(_), false) => "/v1/license/refresh",
    };
    let value = match call(cfg, path, &body).await {
        Ok(v) => v,
        Err(e) => {
            append_event(
                data_dir,
                &LicenseEvent {
                    ts: chrono::Utc::now().timestamp(),
                    kind: "error".to_string(),
                    actor: actor.to_string(),
                    detail: e.clone(),
                    expire_at: before,
                },
            );
            return sync_failed(cfg, data_dir, e);
        }
    };
    if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let code = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let message = error_text(code);
        append_event(
            data_dir,
            &LicenseEvent {
                ts: chrono::Utc::now().timestamp(),
                kind: "error".to_string(),
                actor: actor.to_string(),
                detail: message.clone(),
                expire_at: before,
            },
        );
        return sync_failed(cfg, data_dir, message);
    }

    let token = match value.get("token").and_then(Value::as_str) {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => {
            return sync_failed(cfg, data_dir, "授权服务未返回 token".to_string());
        }
    };
    if let Err(e) = license::save_token(data_dir, &token) {
        return sync_failed(cfg, data_dir, format!("写入 license.txt 失败：{e}"));
    }
    // 绑定成功后把组织信息记回绑定文件（界面据此显示组织名 / 实例 ID）。
    if let Some(org) = value.get("org") {
        if matches!(cred, Credential::Code(_)) && org.get("id").is_some() {
            let mut binding = read_binding(data_dir).unwrap_or_default();
            binding.bind_code = cfg.bind_code.clone();
            binding.pro_url = cfg.pro_url.clone();
            binding.instance_id = cfg.instance_id.clone();
            binding.org_id = org.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            binding.org_name = org.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            if binding.bound_at <= 0 {
                binding.bound_at = chrono::Utc::now().timestamp();
            }
            if binding.name.is_empty() {
                binding.name = cfg.name.clone();
            }
            if binding.base_url.is_empty() {
                binding.base_url = cfg.base_url.clone();
            }
            write_binding(data_dir, &binding);
        }
    }
    // 以本地验签结果为准（公钥不匹配的 token 不能算成功）。
    let status = license::status(data_dir);
    let expire_at = status.expire_at;
    let expired = !status.valid && status.reason == "expired";
    let renewed = expire_at > before && before > 0;
    let message = if expired {
        format!("授权已到期（{}），等待授权服务续期", date_text(expire_at))
    } else if renewed {
        format!(
            "续期生效：到期日 {} → {}",
            date_text(before),
            date_text(expire_at)
        )
    } else {
        format!("校验通过，有效期至 {}", date_text(expire_at))
    };

    let now = chrono::Utc::now().timestamp();
    let org_name = value
        .get("org")
        .and_then(|o| o.get("name"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .unwrap_or_else(|| cfg.org_name.clone());
    let state = OnlineState {
        last_check_at: now,
        last_ok: true,
        last_message: message.clone(),
        next_check_at: now + cfg.heartbeat_secs as i64,
        heartbeat_secs: cfg.heartbeat_secs,
        instance_id: cfg.instance_id.clone(),
        license_no: cfg.license_no.clone(),
        pro_url: cfg.pro_url.clone(),
        code_masked: cfg.mask_code(),
        org_name,
    };
    write_state(data_dir, &state);
    append_event(
        data_dir,
        &LicenseEvent {
            ts: now,
            kind: if renewed {
                "renew".to_string()
            } else {
                kind.to_string()
            },
            actor: actor.to_string(),
            detail: message.clone(),
            expire_at,
        },
    );
    SyncOutcome {
        ok: true,
        message,
        expire_at,
        renewed,
    }
}

/// 离线兜底：导入一段 token（人工从授权服务拿到的 license），验签通过才落盘。
pub fn import_token(data_dir: &Path, token: &str, actor: &str) -> Result<license::LicensePayload, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("token 不能为空".to_string());
    }
    let pubkey = license::load_pubkey();
    if pubkey.is_empty() {
        return Err("未配置验签公钥（AIAPP_LICENSE_PUBKEY），无法导入".to_string());
    }
    let payload = license::verify(token, &pubkey).map_err(|e| e.to_string())?;
    license::save_token(data_dir, token)?;
    let now = chrono::Utc::now().timestamp();
    let expired = payload.expire_at > 0 && payload.expire_at < now;
    append_event(
        data_dir,
        &LicenseEvent {
            ts: now,
            kind: "import".to_string(),
            actor: actor.to_string(),
            detail: format!(
                "离线导入授权（{}），有效期至 {}",
                if expired { "已过期" } else { "生效" },
                date_text(payload.expire_at)
            ),
            expire_at: payload.expire_at,
        },
    );
    Ok(payload)
}

/// 立即校验一次（管理员点「立即校验」时调用）。
///
/// 未绑定组织时直接报错，让界面能明确说「这台服务还没有绑定组织」，
/// 而不是静默成功。
pub async fn refresh_now(data_dir: &Path, actor: &str) -> Result<SyncOutcome, String> {
    let mut cfg = OnlineConfig::from_env(data_dir);
    cfg.ensure_instance_id(data_dir);
    if !cfg.enabled() {
        return Err("尚未绑定组织（需要授权服务地址与匹配码）".to_string());
    }
    Ok(sync_online(&cfg, data_dir, "refresh", actor).await)
}

/// 绑定请求：组织后台「绑定组织」页提交的授权服务地址与匹配码。
#[derive(Debug, Clone, Default)]
pub struct BindRequest {
    pub pro_url: String,
    pub bind_code: String,
    pub name: String,
    pub base_url: String,
}

/// 凭匹配码绑定组织：先向授权服务核对一次（拿到组织名与 token），成功才落盘绑定信息。
///
/// 匹配码无效 / 组织已停用 / 连不上授权服务都原样返回错误，不留下半截绑定。
pub async fn bind_now(
    data_dir: &Path,
    req: &BindRequest,
    actor: &str,
) -> Result<SyncOutcome, String> {
    let pro_url = req.pro_url.trim().trim_end_matches('/').to_string();
    let bind_code = req.bind_code.trim().to_ascii_uppercase();
    if pro_url.is_empty() {
        return Err("授权服务地址必填（例如 http://127.0.0.1:8090）".to_string());
    }
    if bind_code.is_empty() {
        return Err("匹配码必填".to_string());
    }
    if !pro_url.starts_with("http://") && !pro_url.starts_with("https://") {
        return Err("授权服务地址需以 http:// 或 https:// 开头".to_string());
    }
    if env_trim("AIAPP_BIND_CODE").is_empty() && !env_trim("AIAPP_PRO_URL").is_empty() {
        // 环境变量写了授权服务地址但没写匹配码时，仍以界面绑定为准。
    }
    let instance_id = {
        let existing = read_instance_id(data_dir);
        if existing.is_empty() {
            load_or_create_instance_id(data_dir)
        } else {
            existing
        }
    };
    let binding = OrgBinding {
        pro_url: pro_url.clone(),
        bind_code: bind_code.clone(),
        org_id: String::new(),
        org_name: String::new(),
        instance_id: instance_id.clone(),
        bound_at: chrono::Utc::now().timestamp(),
        name: req.name.trim().to_string(),
        base_url: req.base_url.trim().to_string(),
    };
    let cfg = OnlineConfig {
        pro_url,
        api_key: env_trim("AIAPP_PRO_API_KEY"),
        bind_code,
        license_no: String::new(),
        instance_id,
        name: binding.name.clone(),
        base_url: binding.base_url.clone(),
        heartbeat_secs: env_trim("AIAPP_LICENSE_HEARTBEAT_SECS")
            .parse::<u64>()
            .ok()
            .filter(|v| *v >= 300)
            .unwrap_or(HEARTBEAT_DEFAULT_SECS),
        org_name: String::new(),
    };
    // 先校验一次：失败时把绑定信息落回去让界面能看到错误原因，但 token 不变。
    write_binding(data_dir, &binding);
    let outcome = sync_online(&cfg, data_dir, "bind", actor).await;
    if !outcome.ok {
        clear_binding(data_dir)?;
        return Err(outcome.message);
    }
    append_event(
        data_dir,
        &LicenseEvent {
            ts: chrono::Utc::now().timestamp(),
            kind: "bind".to_string(),
            actor: actor.to_string(),
            detail: format!(
                "匹配码绑定成功（{}），有效期至 {}",
                mask_code(&cfg.bind_code),
                date_text(outcome.expire_at)
            ),
            expire_at: outcome.expire_at,
        },
    );
    Ok(outcome)
}

/// 解绑组织：清掉绑定信息与在线状态，本机回到未绑定态（已落盘的 license.txt 保留）。
pub fn unbind(data_dir: &Path, actor: &str) -> Result<(), String> {
    clear_binding(data_dir)?;
    let mut state = read_state(data_dir);
    state.last_ok = false;
    state.last_message = "已解绑组织".to_string();
    state.next_check_at = 0;
    state.code_masked = String::new();
    state.org_name = String::new();
    write_state(data_dir, &state);
    append_event(
        data_dir,
        &LicenseEvent {
            ts: chrono::Utc::now().timestamp(),
            kind: "unbind".to_string(),
            actor: actor.to_string(),
            detail: "已解绑组织".to_string(),
            expire_at: 0,
        },
    );
    Ok(())
}

/// 启动时校验 + 定时心跳。未绑定组织时完全不联网，只等界面绑定或环境变量补齐。
pub fn spawn_online(data_dir: PathBuf) {
    let mut cfg = OnlineConfig::from_env(&data_dir);
    cfg.ensure_instance_id(&data_dir);
    if !cfg.enabled() {
        eprintln!("[license] 尚未绑定组织（授权服务地址 + 匹配码）；沿用本地 license.txt");
        spawn_idle(data_dir);
        return;
    }
    println!(
        "[license] 在线授权已启用：{} · {} · 实例 {} · 心跳 {} 秒",
        cfg.pro_url,
        if cfg.bind_code.is_empty() {
            format!("授权号 {}", cfg.license_no)
        } else {
            format!("匹配码 {}", cfg.mask_code())
        },
        cfg.instance_id,
        cfg.heartbeat_secs
    );
    tokio::spawn(async move {
        let first_kind = if license::load_token(&data_dir).is_some() {
            "refresh"
        } else {
            "activate"
        };
        let outcome = sync_online(&cfg, &data_dir, first_kind, "系统（启动校验）").await;
        eprintln!("[license] 启动校验：{}", outcome.message);
        // 失败后按更短的间隔重试，避免授权服务短暂不可用就一直等满一个心跳周期。
        let delay = if outcome.ok {
            cfg.heartbeat_secs
        } else {
            cfg.heartbeat_secs.min(RETRY_MAX_SECS)
        };
        heartbeat_loop(data_dir, Some(delay)).await;
    });
}

/// 未绑定时的等待任务：每隔 [`IDLE_POLL_SECS`] 看一次配置，界面绑定成功后转为正常心跳。
/// 期间完全不联网。
fn spawn_idle(data_dir: PathBuf) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(IDLE_POLL_SECS)).await;
            let mut cfg = OnlineConfig::from_env(&data_dir);
            if !cfg.enabled() {
                continue;
            }
            cfg.ensure_instance_id(&data_dir);
            let first_kind = if license::load_token(&data_dir).is_some() {
                "refresh"
            } else {
                "bind"
            };
            let outcome = sync_online(&cfg, &data_dir, first_kind, "系统（绑定后校验）").await;
            eprintln!("[license] 绑定后校验：{}", outcome.message);
            // 转交正常心跳。
            heartbeat_loop(data_dir, Some(if outcome.ok { cfg.heartbeat_secs } else { IDLE_POLL_SECS }))
                .await;
            return;
        }
    });
}

/// 心跳循环：每轮按当前配置（可能已被界面改过绑定）重新取一次，再发心跳。
/// `first_delay` 为第一次心跳前的等待秒数。
async fn heartbeat_loop(data_dir: PathBuf, first_delay: Option<u64>) {
    let mut delay = first_delay;
    loop {
        match delay {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
            None => {
                let secs = OnlineConfig::from_env(&data_dir).heartbeat_secs;
                tokio::time::sleep(Duration::from_secs(secs)).await;
            }
        }
        let current = OnlineConfig::from_env(&data_dir);
        if !current.enabled() {
            // 被解绑了：回到等待态。
            eprintln!("[license] 组织已解绑，暂停心跳");
            spawn_idle(data_dir);
            return;
        }
        let outcome = sync_online(&current, &data_dir, "refresh", "系统（定时心跳）").await;
        eprintln!("[license] 心跳：{}", outcome.message);
        delay = Some(if outcome.ok {
            current.heartbeat_secs
        } else {
            current.heartbeat_secs.min(RETRY_MAX_SECS)
        });
    }
}
