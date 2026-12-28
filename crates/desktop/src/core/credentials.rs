//! API key persistence.
//!
//! Secrets are never written to `prefs.json`.
//!
//! * A properly code-signed macOS build stores each secret in the OS credential
//!   store (macOS Keychain through `Security.framework`). The Keychain matches
//!   "Always Allow" against the app's code signature, so this is only safe when
//!   the binary carries a stable signing identity.
//! * Unsigned / ad-hoc signed builds — every `cargo build` binary, including
//!   `cargo build --release` — have no stable identity: macOS has no designated
//!   requirement to remember, so it prompts on *every* launch and the stored
//!   secret can't be read back. Those builds use a user-only (`0600`)
//!   credentials file under the config directory instead, which also keeps
//!   debug and release builds sharing the same keys.
//! * Platforms without a Keychain integration fall back to the same local file.
//!
//! `AIAPP_USE_KEYCHAIN=1` forces the system Keychain, `AIAPP_USE_KEYCHAIN=0`
//! forces the local credentials file.
//!
//! The stored value is keyed by the stable model config id, so it survives
//! restarts and edits of the other model fields.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const KEYCHAIN_SERVICE: &str = "aiapp.model-api";
/// User-only credentials file used whenever the Keychain can't be trusted.
const CREDENTIALS_FILE: &str = "credentials.json";
/// Development file written by older builds; only read for migration.
const LEGACY_DEV_CREDENTIALS_FILE: &str = "development_credentials.json";

/// Where secrets are kept for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// System credential store (macOS Keychain).
    Keychain,
    /// User-only local file on platforms without a Keychain integration, and on
    /// macOS builds whose code signature is not stable enough for Keychain ACLs.
    LocalFile,
}

fn keychain_override() -> Option<bool> {
    let value = std::env::var("AIAPP_USE_KEYCHAIN").ok()?;
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Is the running process signed with an identity the Keychain can remember?
///
/// "Always Allow" in the Keychain dialog records the app's *designated
/// requirement*. An ad-hoc (linker-signed) or unsigned binary has none: macOS
/// falls back to its cdhash, which changes on every build, so the dialog shows
/// up on every launch and the saved secret is effectively unreachable. Only a
/// real signing identity (Developer ID / Apple Development, which carries a
/// team identifier) makes the Keychain worth using.
#[cfg(target_os = "macos")]
mod code_signing {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_foundation_sys::base::{CFRelease, CFTypeRef, OSStatus};
    use core_foundation_sys::dictionary::CFDictionaryRef;
    use security_framework_sys::base::errSecSuccess;
    use security_framework_sys::code_signing::{SecCSFlags, SecCodeCopySelf, SecCodeRef};

    /// `kSecCSSigningInformation`: include the code signature in the result.
    const SEC_CS_SIGNING_INFORMATION: SecCSFlags = 1 << 1;
    /// `kSecCodeSignatureAdhoc` from `<Security/SecCode.h>`.
    const SEC_CODE_SIGNATURE_ADHOC: i64 = 0x0002;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecCodeCopySigningInformation(
            code: SecCodeRef,
            flags: SecCSFlags,
            information: *mut CFDictionaryRef,
        ) -> OSStatus;
    }

    pub fn has_stable_identity() -> bool {
        unsafe {
            let mut code: SecCodeRef = std::ptr::null_mut();
            if SecCodeCopySelf(0, &mut code) != errSecSuccess || code.is_null() {
                return false;
            }
            let mut info: CFDictionaryRef = std::ptr::null();
            let status =
                SecCodeCopySigningInformation(code, SEC_CS_SIGNING_INFORMATION, &mut info);
            CFRelease(code as CFTypeRef);
            if status != errSecSuccess || info.is_null() {
                return false;
            }
            let info = CFDictionary::<CFString, CFType>::wrap_under_create_rule(info);
            let flags = info
                .find(&CFString::new("flags"))
                .and_then(|value| value.downcast::<CFNumber>())
                .and_then(|flags| flags.to_i64());
            if flags.is_none_or(|flags| flags & SEC_CODE_SIGNATURE_ADHOC != 0) {
                return false;
            }
            // A real identity carries a team identifier; without one the
            // requirement can still change between builds.
            info.find(&CFString::new("teamid"))
                .and_then(|value| value.downcast::<CFString>())
                .is_some_and(|team| !team.to_string().is_empty())
        }
    }
}

fn detect_backend() -> Backend {
    #[cfg(target_os = "macos")]
    {
        match keychain_override() {
            Some(true) => Backend::Keychain,
            Some(false) => Backend::LocalFile,
            None if code_signing::has_stable_identity() => Backend::Keychain,
            None => Backend::LocalFile,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = keychain_override;
        Backend::LocalFile
    }
}

/// Where secrets are kept for this process. Detected once per run: the code
/// signature cannot change while the process is alive.
pub fn backend() -> Backend {
    static BACKEND: std::sync::OnceLock<Backend> = std::sync::OnceLock::new();
    *BACKEND.get_or_init(detect_backend)
}

/// True when writes can happen synchronously and cheaply on the UI thread.
pub fn is_file_backend() -> bool {
    !matches!(backend(), Backend::Keychain)
}

/// Short description shown under the API Key field in settings.
pub fn storage_hint() -> String {
    match backend() {
        Backend::Keychain => crate::ui::i18n::tr(
            "保存在系统钥匙串（不写入 prefs.json），重启后自动加载",
            "Stored in the system keychain (not prefs.json), loaded on startup",
        )
        .to_string(),
        Backend::LocalFile => crate::ui::i18n::tr(
            "保存在本机凭据文件 credentials.json（权限 0600，不写入 prefs.json），重启后自动加载",
            "Stored in the user-only credentials.json file (0600, not prefs.json), loaded on startup",
        )
        .to_string(),
    }
}

fn credentials_file_path() -> PathBuf {
    crate::core::prefs::config_dir().join(CREDENTIALS_FILE)
}

fn legacy_dev_file_path() -> PathBuf {
    crate::core::prefs::config_dir().join(LEGACY_DEV_CREDENTIALS_FILE)
}

/// Stable key for one model configuration inside the file stores.
pub fn credential_url(model_id: &str) -> String {
    format!("aiapp://model-api/{model_id}")
}

/// Stable key for a saved SSH host's password inside the file stores.
pub fn ssh_credential_url(host_name: &str) -> String {
    format!("aiapp://ssh/{host_name}")
}

/// 连接器凭据在凭据库里的账号键：与模型 API Key 共用同一套存储，按前缀区分。
pub fn connector_account(id: &str) -> String {
    format!("connector:{id}")
}

/// 读回一个连接器的凭据（没连上 / 还没填时是 `None`）。
pub fn read_connector_secret(id: &str) -> Result<Option<String>, String> {
    let stored = read_secret(&connector_account(id))?;
    Ok(stored.filter(|secret| !secret.trim().is_empty()))
}

fn ssh_keychain_account(host_name: &str) -> String {
    format!("ssh:{host_name}")
}

/// 团队版登录会话（token）在凭据库里的账号键：与模型 API Key、连接器凭据共用
/// 同一套存储，按前缀区分。
pub fn team_account() -> String {
    "team:token".to_string()
}

/// 读回团队版登录会话 token（没登录 / 已退出时是 `None`）。
pub fn read_team_token() -> Option<String> {
    let stored = read_secret(&team_account()).ok().flatten();
    stored.filter(|token| !token.trim().is_empty())
}

/// 保存团队版登录会话 token（登录成功后调用）。
pub fn write_team_token(token: &str) -> Result<(), String> {
    let token = token.trim();
    if token.is_empty() {
        return Err(crate::ui::i18n::tr("组织服务没有返回登录凭据", "The organization service returned no session token").to_string());
    }
    write_secret(&team_account(), token)
}

/// 删除团队版登录会话 token（退出登录 / 服务端说会话已失效时调用）。
/// 本来就没有也不算错。
pub fn delete_team_token() -> Result<(), String> {
    delete_secret(&team_account())
}

// -------------------------------------------------------------------------
// File-backed stores (development fallback / local fallback, and tests)
// -------------------------------------------------------------------------

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct FileStore {
    #[serde(default)]
    entries: BTreeMap<String, FileEntry>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct FileEntry {
    account: String,
    secret: String,
}

fn read_file_store(path: &Path) -> Result<FileStore, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|err| {
            crate::trf!(
                "凭据文件损坏：{path}（{err}）",
                "Credentials file is corrupted: {path} ({err})",
                path = path.display(),
                err = err
            )
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FileStore::default()),
        Err(err) => Err(crate::trf!(
            "无法读取凭据文件 {path}：{err}",
            "Cannot read credentials file {path}: {err}",
            path = path.display(),
            err = err
        )),
    }
}

fn write_file_store(path: &Path, store: &FileStore) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| crate::ui::i18n::tr("凭据文件路径无效", "Invalid credentials file path").to_string())?;
    fs::create_dir_all(parent).map_err(|err| {
        crate::trf!(
            "无法创建凭据目录 {path}：{err}",
            "Cannot create credentials directory {path}: {err}",
            path = parent.display(),
            err = err
        )
    })?;
    let text = serde_json::to_vec_pretty(store).map_err(|err| {
        crate::trf!(
            "无法序列化凭据：{err}",
            "Cannot serialize credentials: {err}",
            err = err
        )
    })?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    #[cfg(unix)]
    let write_result = {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;

        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut file| {
                file.write_all(&text)?;
                file.sync_all()
            })
    };
    #[cfg(not(unix))]
    let write_result = fs::write(&tmp, &text);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(crate::trf!(
            "无法写入凭据文件 {path}：{err}",
            "Cannot write credentials file {path}: {err}",
            path = path.display(),
            err = err
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        crate::trf!(
            "无法保存凭据文件 {path}：{err}",
            "Cannot save credentials file {path}: {err}",
            path = path.display(),
            err = err
        )
    })
}

pub fn file_read(path: &Path, url: &str) -> Result<Option<String>, String> {
    let store = read_file_store(path)?;
    Ok(store.entries.get(url).map(|entry| entry.secret.clone()))
}

pub fn file_write(path: &Path, url: &str, account: &str, secret: &str) -> Result<(), String> {
    let mut store = read_file_store(path)?;
    store.entries.insert(
        url.to_string(),
        FileEntry {
            account: account.to_string(),
            secret: secret.to_string(),
        },
    );
    write_file_store(path, &store)
}

pub fn file_delete(path: &Path, url: &str) -> Result<(), String> {
    let mut store = read_file_store(path)?;
    if store.entries.remove(url).is_some() {
        write_file_store(path, &store)?;
    }
    Ok(())
}

// -------------------------------------------------------------------------
// macOS Keychain
// -------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::passwords::{
        delete_generic_password, generic_password, set_generic_password, PasswordOptions,
    };
    use security_framework_sys::base::errSecItemNotFound;

    use super::KEYCHAIN_SERVICE;

    fn keychain_error(err: &security_framework::base::Error) -> String {
        crate::trf!(
            "系统钥匙串访问失败（错误码 {code}）：{err}",
            "Keychain access failed (code {code}): {err}",
            code = err.code(),
            err = err
        )
    }

    pub fn read(account: &str) -> Result<Option<String>, String> {
        let options = PasswordOptions::new_generic_password(KEYCHAIN_SERVICE, account);
        match generic_password(options) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
                crate::ui::i18n::tr(
                    "系统钥匙串中保存的 API Key 编码无效",
                    "The API key stored in the system keychain is not valid UTF-8",
                )
                .to_string()
            }),
            Err(err) if err.code() == errSecItemNotFound => Ok(None),
            Err(err) => Err(keychain_error(&err)),
        }
    }

    pub fn write(account: &str, secret: &str) -> Result<(), String> {
        set_generic_password(KEYCHAIN_SERVICE, account, secret.as_bytes())
            .map_err(|err| keychain_error(&err))
    }

    pub fn delete(account: &str) -> Result<(), String> {
        match delete_generic_password(KEYCHAIN_SERVICE, account) {
            Ok(()) => Ok(()),
            Err(err) if err.code() == errSecItemNotFound => Ok(()),
            Err(err) => Err(keychain_error(&err)),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod keychain {
    pub fn read(_account: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub fn write(_account: &str, _secret: &str) -> Result<(), String> {
        Err(crate::ui::i18n::tr(
            "当前平台不支持系统钥匙串",
            "The system keychain is not available on this platform",
        )
        .to_string())
    }

    pub fn delete(_account: &str) -> Result<(), String> {
        Ok(())
    }
}

// -------------------------------------------------------------------------
// Backend dispatch
// -------------------------------------------------------------------------

/// Read one entry from the local credentials file.
///
/// Keys written by older builds lived in `development_credentials.json`; they
/// are migrated forward on first read so upgrading never loses a saved key.
fn local_file_read(url: &str, account: &str) -> Result<Option<String>, String> {
    local_file_read_in(&credentials_file_path(), &legacy_dev_file_path(), url, account)
}

fn local_file_read_in(
    path: &Path,
    legacy: &Path,
    url: &str,
    account: &str,
) -> Result<Option<String>, String> {
    if let Some(secret) = file_read(path, url)? {
        return Ok(Some(secret));
    }
    let legacy = file_read(legacy, url).ok().flatten();
    match legacy {
        Some(secret) if !secret.is_empty() => {
            let _ = file_write(path, url, account, &secret);
            Ok(Some(secret))
        }
        _ => Ok(None),
    }
}

/// Remove an entry from the local credentials file and from the legacy
/// development file, so a deleted key cannot come back through migration.
fn local_file_delete(url: &str) -> Result<(), String> {
    local_file_delete_in(&credentials_file_path(), &legacy_dev_file_path(), url)
}

fn local_file_delete_in(path: &Path, legacy: &Path, url: &str) -> Result<(), String> {
    let result = file_delete(path, url);
    let _ = file_delete(legacy, url);
    result
}

pub fn read_secret(model_id: &str) -> Result<Option<String>, String> {
    match backend() {
        Backend::Keychain => keychain::read(model_id),
        Backend::LocalFile => local_file_read(&credential_url(model_id), model_id),
    }
}

pub fn write_secret(model_id: &str, secret: &str) -> Result<(), String> {
    match backend() {
        Backend::Keychain => keychain::write(model_id, secret),
        Backend::LocalFile => file_write(
            &credentials_file_path(),
            &credential_url(model_id),
            model_id,
            secret,
        ),
    }
}

pub fn delete_secret(model_id: &str) -> Result<(), String> {
    match backend() {
        Backend::Keychain => keychain::delete(model_id),
        Backend::LocalFile => local_file_delete(&credential_url(model_id)),
    }
}

/// Load a saved SSH host password (used to reopen a remote project without
/// re-entering the password). Returns `None` when nothing is stored.
pub fn read_ssh_password(host_name: &str) -> Option<String> {
    let account = ssh_keychain_account(host_name);
    let url = ssh_credential_url(host_name);
    let stored = match backend() {
        Backend::Keychain => keychain::read(&account).ok().flatten(),
        Backend::LocalFile => local_file_read(&url, &account).ok().flatten(),
    };
    stored.filter(|pw| !pw.is_empty())
}

/// Persist a saved SSH host password into the credential store.
pub fn write_ssh_password(host_name: &str, password: &str) -> Result<(), String> {
    if password.is_empty() {
        return Ok(());
    }
    let account = ssh_keychain_account(host_name);
    let url = ssh_credential_url(host_name);
    match backend() {
        Backend::Keychain => keychain::write(&account, password),
        Backend::LocalFile => file_write(&credentials_file_path(), &url, &account, password),
    }
}

/// Drop the saved password of an SSH host (after the host was renamed or
/// deleted, the entry under the old name is stale). Nothing stored is not an
/// error.
pub fn delete_ssh_password(host_name: &str) -> Result<(), String> {
    let account = ssh_keychain_account(host_name);
    let url = ssh_credential_url(host_name);
    match backend() {
        Backend::Keychain => keychain::delete(&account),
        Backend::LocalFile => local_file_delete(&url),
    }
}

/// One model whose secret must be resolved at startup: the stable id plus any
/// legacy plaintext key still sitting in `prefs.json`.
pub struct ModelSecretTask {
    pub id: String,
    pub legacy_key: String,
}

/// Resolved secret for one model, or the human-readable error that prevented
/// reading it. Error messages never contain the secret.
pub type ModelSecretResult = (String, Result<Option<String>, String>);

fn load_model_secrets_with<R, W>(
    tasks: &[ModelSecretTask],
    read: &R,
    write: &W,
) -> Vec<ModelSecretResult>
where
    R: Fn(&str) -> Result<Option<String>, String>,
    W: Fn(&str, &str) -> Result<(), String>,
{
    tasks
        .iter()
        .map(|task| {
            let legacy = task.legacy_key.trim();
            let result = if legacy.is_empty() {
                read(&task.id)
            } else {
                // Migrate the plaintext key into the store. If the write fails
                // the caller still keeps the plaintext in memory for this run.
                write(&task.id, legacy).map(|()| Some(legacy.to_string()))
            };
            (task.id.clone(), result)
        })
        .collect()
}

/// Resolve the secrets for `tasks`. May be called from a background thread: on
/// macOS the system keychain can show a permission prompt.
pub fn load_model_secrets(tasks: &[ModelSecretTask]) -> Vec<ModelSecretResult> {
    load_model_secrets_with(tasks, &read_secret, &write_secret)
}

/// Apply resolved secrets to `models`, returning human-readable errors.
pub fn apply_model_secrets(
    models: &mut [crate::core::prefs::ModelConfig],
    results: Vec<ModelSecretResult>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for (id, result) in results {
        let Some(model) = models.iter_mut().find(|m| m.id == id) else {
            continue;
        };
        match result {
            Ok(Some(secret)) => {
                if !secret.is_empty() {
                    model.api_key = secret;
                }
            }
            Ok(None) => {}
            Err(err) => errors.push(err),
        }
    }
    errors
}

/// Snapshot the secrets that startup needs to resolve.
pub fn model_secret_tasks(models: &[crate::core::prefs::ModelConfig]) -> Vec<ModelSecretTask> {
    models
        .iter()
        .filter(|model| !model.id.trim().is_empty())
        .map(|model| ModelSecretTask {
            id: model.id.clone(),
            legacy_key: model.api_key.clone(),
        })
        .collect()
}

/// Load persisted API keys into `models`, migrating any legacy plaintext
/// `api_key` values that are still in `prefs.json` into the secure store.
///
/// Returns human-readable errors; error messages never contain the secret.
pub fn sync_models(models: &mut [crate::core::prefs::ModelConfig]) -> Vec<String> {
    let tasks = model_secret_tasks(models);
    let results = load_model_secrets(&tasks);
    apply_model_secrets(models, results)
}

#[cfg(test)]
fn sync_models_with<R, W>(models: &mut [crate::core::prefs::ModelConfig], read: R, write: W) -> Vec<String>
where
    R: Fn(&str) -> Result<Option<String>, String>,
    W: Fn(&str, &str) -> Result<(), String>,
{
    let tasks = model_secret_tasks(models);
    let results = load_model_secrets_with(&tasks, &read, &write);
    apply_model_secrets(models, results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::prefs::ModelConfig;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-credentials-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn model(id: &str, api_key: &str) -> ModelConfig {
        ModelConfig {
            id: id.to_string(),
            api_key: api_key.to_string(),
            ..ModelConfig::default()
        }
    }

    #[test]
    fn file_store_roundtrip_keeps_secret_out_of_other_entries() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("creds.json");
        let url_a = credential_url("deepseek");
        let url_b = credential_url("openai");

        assert_eq!(file_read(&path, &url_a).unwrap(), None);
        file_write(&path, &url_a, "deepseek", "sk-aaa").unwrap();
        file_write(&path, &url_b, "openai", "sk-bbb").unwrap();
        assert_eq!(file_read(&path, &url_a).unwrap().as_deref(), Some("sk-aaa"));
        assert_eq!(file_read(&path, &url_b).unwrap().as_deref(), Some("sk-bbb"));

        file_write(&path, &url_a, "deepseek", "sk-aaa2").unwrap();
        assert_eq!(file_read(&path, &url_a).unwrap().as_deref(), Some("sk-aaa2"));

        file_delete(&path, &url_a).unwrap();
        assert_eq!(file_read(&path, &url_a).unwrap(), None);
        assert_eq!(file_read(&path, &url_b).unwrap().as_deref(), Some("sk-bbb"));
        // Deleting a missing entry is not an error.
        file_delete(&path, &url_a).unwrap();

        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn file_store_is_user_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = temp_dir("perms");
        let path = dir.join("creds.json");
        file_write(&path, &credential_url("deepseek"), "deepseek", "sk-secret").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_models_migrates_legacy_plaintext_keys() {
        let dir = temp_dir("migrate");
        let path = dir.join("creds.json");
        let read = |id: &str| file_read(&path, &credential_url(id));
        let write = |id: &str, secret: &str| file_write(&path, &credential_url(id), id, secret);

        let mut models = vec![
            model("deepseek", " sk-legacy "),
            model("other", ""),
        ];
        let errors = sync_models_with(&mut models, read, write);
        assert!(errors.is_empty());
        assert_eq!(models[0].api_key, "sk-legacy");
        assert_eq!(models[1].api_key, "");
        assert_eq!(
            file_read(&path, &credential_url("deepseek")).unwrap().as_deref(),
            Some("sk-legacy")
        );

        // A subsequent startup hydrates the key from the store.
        let mut reloaded = vec![model("deepseek", ""), model("other", "sk-other")];
        let errors = sync_models_with(&mut reloaded, read, write);
        assert!(errors.is_empty());
        assert_eq!(reloaded[0].api_key, "sk-legacy");
        assert_eq!(reloaded[1].api_key, "sk-other");
        assert_eq!(
            file_read(&path, &credential_url("other")).unwrap().as_deref(),
            Some("sk-other")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_models_keeps_legacy_key_when_store_fails() {
        let mut models = vec![model("deepseek", "sk-legacy")];
        let errors = sync_models_with(
            &mut models,
            |_| Ok(None),
            |_, _| Err("store down".to_string()),
        );
        assert_eq!(errors, vec!["store down".to_string()]);
        assert_eq!(models[0].api_key, "sk-legacy");
    }

    #[test]
    fn corrupted_file_reports_error_without_secret() {
        let dir = temp_dir("corrupt");
        let path = dir.join("creds.json");
        fs::write(&path, "not json").unwrap();
        let err = file_read(&path, &credential_url("deepseek")).unwrap_err();
        assert!(err.contains("凭据文件损坏") || err.contains("corrupted"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_development_file_is_migrated_into_shared_credentials() {
        let dir = temp_dir("migrate-file");
        let path = dir.join(CREDENTIALS_FILE);
        let legacy = dir.join(LEGACY_DEV_CREDENTIALS_FILE);
        let url = credential_url("deepseek");
        // Older debug builds wrote keys here.
        file_write(&legacy, &url, "deepseek", "sk-legacy").unwrap();

        assert_eq!(
            local_file_read_in(&path, &legacy, &url, "deepseek").unwrap().as_deref(),
            Some("sk-legacy")
        );
        // The key is copied forward, so the shared file now holds it too.
        assert_eq!(
            file_read(&path, &url).unwrap().as_deref(),
            Some("sk-legacy")
        );

        // A newer key in the shared file always wins over the legacy one.
        file_write(&path, &url, "deepseek", "sk-new").unwrap();
        assert_eq!(
            local_file_read_in(&path, &legacy, &url, "deepseek").unwrap().as_deref(),
            Some("sk-new")
        );

        // Deleting removes both copies, so migration can't resurrect the key.
        local_file_delete_in(&path, &legacy, &url).unwrap();
        assert_eq!(file_read(&path, &url).unwrap(), None);
        assert_eq!(file_read(&legacy, &url).unwrap(), None);
        assert_eq!(local_file_read_in(&path, &legacy, &url, "deepseek").unwrap(), None);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn load_and_apply_model_secrets_resolves_keys_by_id() {
        let mut models = vec![model("deepseek", ""), model("openai", "")];
        let tasks = model_secret_tasks(&models);
        assert_eq!(tasks.len(), 2);

        let results = load_model_secrets_with(
            &tasks,
            &|id| {
                Ok(match id {
                    "deepseek" => Some("sk-deep".to_string()),
                    _ => None,
                })
            },
            &|_, _| Ok(()),
        );
        let errors = apply_model_secrets(&mut models, results);
        assert!(errors.is_empty());
        assert_eq!(models[0].api_key, "sk-deep");
        assert_eq!(models[1].api_key, "");

        // A failing lookup reports an error and leaves the model untouched.
        let tasks = model_secret_tasks(&models);
        let results = load_model_secrets_with(
            &tasks,
            &|_| Err("keychain denied".to_string()),
            &|_, _| Ok(()),
        );
        let errors = apply_model_secrets(&mut models, results);
        assert_eq!(errors, vec!["keychain denied".to_string()]);
        assert_eq!(models[0].api_key, "sk-deep");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn adhoc_signed_binary_reports_no_stable_identity() {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let Ok(output) = std::process::Command::new("/usr/bin/codesign")
            .args(["-dv", "--verbose=2"])
            .arg(&exe)
            .output()
        else {
            return;
        };
        let text = String::from_utf8_lossy(&output.stderr);
        if text.contains("Signature=adhoc") {
            assert!(
                !code_signing::has_stable_identity(),
                "ad-hoc signed binaries have no keychain identity and must use the local file"
            );
        }
    }
}
