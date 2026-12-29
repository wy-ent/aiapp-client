//! license 校验（只验签，不签发）。
//!
//! 签名算法 Ed25519：私钥只存在于订阅服务，本模块仅持有公钥，
//! 因此即使开源，也无法伪造授权。
//!
//! license 来源（按优先级）：
//! 1. 环境变量 `AIAPP_LICENSE`（整串 token）
//! 2. `<DATA_DIR>/license.txt`
//!
//! 公钥来源：
//! 1. 环境变量 `AIAPP_LICENSE_PUBKEY`（hex）
//! 2. 编译期常量 `DEFAULT_PUBKEY`（留空表示未配置，此时视为无授权）
//!
//! 强制校验：`AIAPP_ENFORCE_LICENSE=true` 时，无有效授权将拒绝生成。
//!
//! 在线校验（启动激活 + 定时心跳 + 续期下发）见 [`crate::license_online`]：它拿到的 token
//! 由 [`save_token`] 写回 `<DATA_DIR>/license.txt`，因此本模块始终只做离线验签。

use anyhow::{bail, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 默认公钥（发行时填入，留空则不校验）。
pub const DEFAULT_PUBKEY: &str = "";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicensePayload {
    pub company: String,
    pub sku: String,
    pub seats: i64,
    pub order_no: String,
    pub issued_at: i64,
    pub expire_at: i64,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LicenseStatus {
    pub valid: bool,
    /// configured / missing / invalid / expired / bad_signature / bad_format
    pub reason: String,
    pub company: String,
    pub sku: String,
    pub seats: i64,
    pub expire_at: i64,
    pub features: Vec<String>,
}

impl LicenseStatus {
    fn empty(reason: &str) -> Self {
        LicenseStatus {
            valid: false,
            reason: reason.to_string(),
            company: String::new(),
            sku: String::new(),
            seats: 0,
            expire_at: 0,
            features: Vec::new(),
        }
    }
}

/// 校验 token，返回载荷。
pub fn verify(token: &str, pubkey_hex: &str) -> Result<LicensePayload> {
    let mut parts = token.trim().split('.');
    let ver = parts.next().unwrap_or_default();
    let body_b64 = parts.next().unwrap_or_default();
    let sig_hex = parts.next().unwrap_or_default();
    if ver != "AIL2" || body_b64.is_empty() || sig_hex.is_empty() {
        bail!("license 格式错误");
    }

    let pk = hex::decode(pubkey_hex.trim()).map_err(|e| anyhow::anyhow!("公钥格式错误：{e}"))?;
    if pk.len() != 32 {
        bail!("公钥长度必须为 32 字节");
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&pk);
    let vk = VerifyingKey::from_bytes(&arr).map_err(|e| anyhow::anyhow!("公钥无效：{e}"))?;

    let sig_bytes = hex::decode(sig_hex).map_err(|e| anyhow::anyhow!("签名格式错误：{e}"))?;
    let sig = Signature::from_slice(&sig_bytes).map_err(|e| anyhow::anyhow!("签名无效：{e}"))?;
    vk.verify_strict(body_b64.as_bytes(), &sig)
        .map_err(|_| anyhow::anyhow!("license 签名不匹配"))?;

    let raw = URL_SAFE_NO_PAD.decode(body_b64)?;
    Ok(serde_json::from_slice(&raw)?)
}

/// 写入 token 到 `<DATA_DIR>/license.txt`（先写临时文件再原子替换，避免半截文件）。
pub fn save_token(data_dir: &Path, token: &str) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let path = data_dir.join("license.txt");
    let tmp = data_dir.join("license.txt.tmp");
    std::fs::write(&tmp, token.trim()).map_err(|e| format!("写入临时文件失败：{e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换 license.txt 失败：{e}"))?;
    Ok(())
}

/// 读取 token：环境变量优先，其次 `<DATA_DIR>/license.txt`。
pub fn load_token(data_dir: &Path) -> Option<String> {
    if let Ok(t) = std::env::var("AIAPP_LICENSE") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Some(t);
        }
    }
    let path = data_dir.join("license.txt");
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 读取公钥：环境变量优先，其次编译期常量。
pub fn load_pubkey() -> String {
    if let Ok(k) = std::env::var("AIAPP_LICENSE_PUBKEY") {
        let k = k.trim().to_string();
        if !k.is_empty() {
            return k;
        }
    }
    DEFAULT_PUBKEY.trim().to_string()
}

/// 是否强制校验。
pub fn enforced() -> bool {
    matches!(
        std::env::var("AIAPP_ENFORCE_LICENSE")
            .unwrap_or_default()
            .trim(),
        "1" | "true" | "TRUE" | "yes"
    )
}

/// 到期且启用强制校验时，写操作进入只读模式。
pub fn read_only(data_dir: &Path) -> bool {
    if !enforced() {
        return false;
    }
    let s = status(data_dir);
    !s.valid && s.reason == "expired"
}

/// 当前授权状态。
pub fn status(data_dir: &Path) -> LicenseStatus {
    let pubkey = load_pubkey();
    if pubkey.is_empty() {
        return LicenseStatus::empty("configured");
    }
    let token = match load_token(data_dir) {
        Some(t) => t,
        None => return LicenseStatus::empty("missing"),
    };
    match verify(&token, &pubkey) {
        Ok(p) => {
            let now = chrono::Utc::now().timestamp();
            let expired = p.expire_at > 0 && p.expire_at < now;
            LicenseStatus {
                valid: !expired,
                reason: if expired { "expired" } else { "ok" }.to_string(),
                company: p.company,
                sku: p.sku,
                seats: p.seats,
                expire_at: p.expire_at,
                features: p.features,
            }
        }
        Err(e) => {
            let msg = e.to_string();
            let reason = if msg.contains("签名") {
                "bad_signature"
            } else {
                "bad_format"
            };
            LicenseStatus::empty(reason)
        }
    }
}

/// 生成前门禁：返回 `Err` 表示需要拒绝。
pub fn gate(data_dir: &Path) -> Result<(), String> {
    if !enforced() {
        return Ok(());
    }
    let s = status(data_dir);
    if s.valid {
        Ok(())
    } else {
        Err(format!("授权无效（{}），请导入有效 license", s.reason))
    }
}
