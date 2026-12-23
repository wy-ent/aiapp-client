//! API key persistence.
//!
//! Secrets are never written to `prefs.json`. Following Zed's design:
//!
//! * Release builds store each API key in the OS credential store (macOS
//!   Keychain through `Security.framework`).
//! * Debug builds use a user-only (`0600`) development credentials file under
//!   the config directory, because an unsigned development binary changes its
//!   identity on every rebuild and macOS would otherwise prompt for Keychain
//!   access over and over. Set `AIAPP_USE_KEYCHAIN=1` to force the system
//!   Keychain in a debug build.
//! * Platforms without a Keychain integration fall back to a user-only
//!   (`0600`) local credentials file.
//!
//! The stored value is keyed by the stable model config id, so it survives
//! restarts and edits of the other model fields.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const KEYCHAIN_SERVICE: &str = "aiapp.model-api";
const DEV_CREDENTIALS_FILE: &str = "development_credentials.json";
const LOCAL_CREDENTIALS_FILE: &str = "credentials.json";

/// Where secrets are kept for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Zed-style development fallback file (debug builds).
    DevFile,
    /// System credential store (macOS Keychain).
    Keychain,
    /// User-only local file on platforms without a Keychain integration.
    LocalFile,
}

fn force_keychain() -> bool {
    std::env::var_os("AIAPP_USE_KEYCHAIN")
        .is_some_and(|value| !value.is_empty() && value != "0")
}

pub fn backend() -> Backend {
    #[cfg(target_os = "macos")]
    {
        if cfg!(debug_assertions) && !force_keychain() {
            Backend::DevFile
        } else {
            Backend::Keychain
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = force_keychain;
        Backend::LocalFile
    }
}

/// True when writes can happen synchronously and cheaply on the UI thread.
pub fn is_file_backend() -> bool {
    !matches!(backend(), Backend::Keychain)
}

/// Short description shown under the API Key field in settings.
pub fn storage_hint() -> String {
    match backend() {
        Backend::DevFile => crate::i18n::tr(
            "保存在本机开发凭据文件（权限 0600，不写入 prefs.json），重启后自动加载",
            "Stored in a user-only development credentials file (0600, not prefs.json), loaded on startup",
        )
        .to_string(),
        Backend::Keychain => crate::i18n::tr(
            "保存在系统钥匙串（不写入 prefs.json），重启后自动加载",
            "Stored in the system keychain (not prefs.json), loaded on startup",
        )
        .to_string(),
        Backend::LocalFile => crate::i18n::tr(
            "保存在本机凭据文件（权限 0600，不写入 prefs.json），重启后自动加载",
            "Stored in a user-only local credentials file (0600, not prefs.json), loaded on startup",
        )
        .to_string(),
    }
}

fn dev_file_path() -> PathBuf {
    crate::prefs::config_dir().join(DEV_CREDENTIALS_FILE)
}

fn local_file_path() -> PathBuf {
    crate::prefs::config_dir().join(LOCAL_CREDENTIALS_FILE)
}

/// Stable key for one model configuration inside the file stores.
pub fn credential_url(model_id: &str) -> String {
    format!("aiapp://model-api/{model_id}")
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
        .ok_or_else(|| crate::i18n::tr("凭据文件路径无效", "Invalid credentials file path").to_string())?;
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
                crate::i18n::tr(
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
        Err(crate::i18n::tr(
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

pub fn read_secret(model_id: &str) -> Result<Option<String>, String> {
    match backend() {
        Backend::Keychain => keychain::read(model_id),
        Backend::DevFile => file_read(&dev_file_path(), &credential_url(model_id)),
        Backend::LocalFile => file_read(&local_file_path(), &credential_url(model_id)),
    }
}

pub fn write_secret(model_id: &str, secret: &str) -> Result<(), String> {
    match backend() {
        Backend::Keychain => keychain::write(model_id, secret),
        Backend::DevFile => file_write(
            &dev_file_path(),
            &credential_url(model_id),
            model_id,
            secret,
        ),
        Backend::LocalFile => file_write(
            &local_file_path(),
            &credential_url(model_id),
            model_id,
            secret,
        ),
    }
}

pub fn delete_secret(model_id: &str) -> Result<(), String> {
    match backend() {
        Backend::Keychain => keychain::delete(model_id),
        Backend::DevFile => file_delete(&dev_file_path(), &credential_url(model_id)),
        Backend::LocalFile => file_delete(&local_file_path(), &credential_url(model_id)),
    }
}

/// Load persisted API keys into `models`, migrating any legacy plaintext
/// `api_key` values that are still in `prefs.json` into the secure store.
///
/// Returns human-readable errors; error messages never contain the secret.
pub fn sync_models(models: &mut [crate::prefs::ModelConfig]) -> Vec<String> {
    sync_models_with(models, read_secret, write_secret)
}

fn sync_models_with<R, W>(models: &mut [crate::prefs::ModelConfig], read: R, write: W) -> Vec<String>
where
    R: Fn(&str) -> Result<Option<String>, String>,
    W: Fn(&str, &str) -> Result<(), String>,
{
    let mut errors = Vec::new();
    for model in models.iter_mut() {
        if model.id.trim().is_empty() {
            continue;
        }
        let legacy = model.api_key.trim().to_string();
        if !legacy.is_empty() {
            match write(&model.id, &legacy) {
                Ok(()) => {
                    model.api_key = legacy;
                    continue;
                }
                Err(err) => {
                    // Keep the plaintext key in memory so this session still works.
                    errors.push(err);
                    continue;
                }
            }
        }
        match read(&model.id) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::ModelConfig;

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
}
