//! 版本检查与安装包下载：GitHub Releases 与 CNB 发行版两个下载源。
//!
//! 这里只管「查最新版本」与「把安装包下到本地」两件事，不碰界面；界面状态在
//! `crate::app::update`。网络一律走系统 `curl`（与模型请求同一条路，TLS / 代理
//! 行为一致）；CNB 那边没有匿名可用的版本列表接口（`api.cnb.cool` 一律 401），
//! 所以标签列表走公开仓库可匿名读的 `git ls-remote`，安装包直链按 CNB 发行版的
//! 下载路径拼出来。
//!
//! 两个源的取舍：
//! * GitHub 走 `api.github.com/repos/<repo>/releases`，能拿到更新说明、附件大小与
//!   官方附件地址；匿名调用有每小时 60 次的 IP 限流，正常「启动查一次 + 手动点」
//!   完全够用。
//! * CNB 走 `git ls-remote --tags https://cnb.cool/<repo>.git`，只拿得到标签，更新
//!   说明为空、附件大小未知（界面显示不确定进度）。

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// GitHub 仓库（正式发布与 Pre-release 都挂在它的 Releases 上）。
pub const GITHUB_REPO: &str = "wy-ent/aiapp-client";
/// CNB 仓库（国内下载源，标签与 GitHub 双推保持同步）。
pub const CNB_REPO: &str = "wyent/aiapp-client";

/// GitHub Releases 页面地址（界面上的链接行用）。
pub const GITHUB_RELEASES_PAGE: &str = "https://github.com/wy-ent/aiapp-client/releases";
/// CNB 发行版页面地址。
pub const CNB_RELEASES_PAGE: &str = "https://cnb.cool/wyent/aiapp-client/-/releases";

/// 安装包下载源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSource {
    /// 自动：按系统区域挑默认源（国内 → CNB，其它 → GitHub），
    /// 那个源不通时换另一个再试。
    #[default]
    Auto,
    /// 只用 GitHub Releases。
    GitHub,
    /// 只用 CNB 发行版。
    Cnb,
}

impl UpdateSource {
    pub const ALL: [UpdateSource; 3] = [UpdateSource::Auto, UpdateSource::GitHub, UpdateSource::Cnb];

    pub fn label(self) -> &'static str {
        match self {
            UpdateSource::Auto => crate::ui::i18n::tr("自动", "Auto"),
            UpdateSource::GitHub => "GitHub",
            UpdateSource::Cnb => "CNB",
        }
    }

    /// 界面上的发行版页面链接。
    pub fn releases_page(self) -> &'static str {
        match self {
            UpdateSource::Cnb => CNB_RELEASES_PAGE,
            UpdateSource::Auto | UpdateSource::GitHub => GITHUB_RELEASES_PAGE,
        }
    }
}

/// 更新通道：稳定版只要正式标签，预发布连 `-alpha / -beta / -rc / -dev` 一起看。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    PreRelease,
}

impl UpdateChannel {
    pub const ALL: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::PreRelease];

    pub fn label(self) -> &'static str {
        match self {
            UpdateChannel::Stable => crate::ui::i18n::tr("稳定版", "Stable"),
            UpdateChannel::PreRelease => crate::ui::i18n::tr("预发布", "Pre-release"),
        }
    }

    /// 这个标签算不算在本通道内：带 `-` 后是预发布标签。
    pub fn accepts(self, tag: &str) -> bool {
        match self {
            UpdateChannel::Stable => !tag.contains('-'),
            UpdateChannel::PreRelease => true,
        }
    }
}

/// 解析出来的版本号：`0.1.0-dev.3` → `core = [0, 1, 0]`、`pre = Some("dev.3")`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub core: [u64; 3],
    pub pre: Option<String>,
}

/// 标签 → 版本号：开头的 `v` 去掉，不是 `x.y.z[-pre]` 形状的返回 `None`
/// （非版本标签，比如 `nightly`）。
pub fn parse_version(tag: &str) -> Option<Version> {
    let text = tag.trim().trim_start_matches(['v', 'V']);
    if text.is_empty() {
        return None;
    }
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre.to_string())),
        None => (text, None),
    };
    let mut parts = core.split('.');
    let mut nums = [0u64; 3];
    for slot in nums.iter_mut() {
        *slot = parts.next()?.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Version { core: nums, pre })
}

/// 预发布后缀的大小比较：按 `.` 分段，两边都是数字就按数字比，否则按字典序；
/// 前缀相同时段多的更新（`dev.3` > `dev`）。
fn cmp_pre(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    _ => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            // 同号下正式版比预发布新。
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => cmp_pre(a, b),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `tag` 是不是比 `current` 新。任一边解析不出来都算「不是」。
pub fn is_newer(tag: &str, current: &str) -> bool {
    match (parse_version(tag), parse_version(current)) {
        (Some(new), Some(old)) => new > old,
        _ => false,
    }
}

/// 当前运行的版本号：CI 打标签编译时通过 `AIAPP_VERSION` 写进去的是标签名
/// （`v0.1.0`），本地开发编译没设就是 `Cargo.toml` 里的版本。
pub fn current_version() -> String {
    match option_env!("AIAPP_VERSION") {
        Some(tag) if !tag.trim().is_empty() => tag.trim().to_string(),
        _ => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// 当前平台在 Release 里对应的附件名。两个源共用同一套命名（见 desktop.yml）。
pub const fn platform_asset_name() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aiapp-macos-arm64.dmg")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("aiapp-macos-x64.dmg")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("aiapp-windows-x64.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("aiapp-linux-x64")
    } else {
        None
    }
}

/// 界面上「运行平台」那一行：系统 + 架构。
pub const fn platform_label() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "macOS · arm64"
        } else {
            "macOS · x64"
        }
    } else if cfg!(target_os = "windows") {
        "Windows · x64"
    } else if cfg!(target_arch = "aarch64") {
        "Linux · arm64"
    } else {
        "Linux · x64"
    }
}

/// 一个可以下载的发行版。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// 标签名（`v0.1.0`）。
    pub tag: String,
    /// 更新说明（GitHub 的 `body`；CNB 拿不到，为空）。
    pub notes: String,
    /// 发布日期（`YYYY-MM-DD`；CNB 拿不到，为空）。
    pub published_at: String,
    /// 是不是预发布标签。
    pub prerelease: bool,
    /// 这个信息是从哪个源拿到的。
    pub source: UpdateSource,
    /// 当前平台要下的附件名。
    pub asset_name: String,
    /// 附件的完整下载地址。
    pub asset_url: String,
    /// 附件字节数，`0` 表示不知道（CNB 源）。
    pub asset_size: u64,
}

impl ReleaseInfo {
    /// 界面上显示的版本名：去掉标签前面的 `v`。
    pub fn version_label(&self) -> &str {
        self.tag.trim().trim_start_matches(['v', 'V'])
    }
}

/// 「自动」时优先哪个源：系统区域是国内就 CNB，否则 GitHub。
///
/// 只读环境变量（`LC_ALL / LC_MESSAGES / LANG` 里的 `zh_CN`，以及 `TZ` 落在国内
/// 时区），不猜 IP；猜错了另一个源也会兜底。
pub fn auto_prefers_cnb() -> bool {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_default();
    if locale.contains("zh_CN") || locale.contains("zh-Hans") {
        return true;
    }
    let zone = std::env::var("TZ").unwrap_or_default();
    matches!(
        zone.trim(),
        "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Harbin" | "Asia/Urumqi" | "PRC"
    )
}

/// 这次要按什么顺序试源：手动指定的只试那一个；自动的两个都试，先试默认源。
pub fn source_order(source: UpdateSource) -> Vec<UpdateSource> {
    match source {
        UpdateSource::Auto => {
            if auto_prefers_cnb() {
                vec![UpdateSource::Cnb, UpdateSource::GitHub]
            } else {
                vec![UpdateSource::GitHub, UpdateSource::Cnb]
            }
        }
        other => vec![other],
    }
}

/// 查最新版本：返回该通道里最新的一个发行版。
///
/// 「自动」时按 [`source_order`] 逐个源试，第一个成功的就返回；全部失败才报错
/// （错误里带上每个源各自的原因）。手动指定源时不通就报错，不悄悄换源。
pub fn latest(source: UpdateSource, channel: UpdateChannel) -> Result<ReleaseInfo, String> {
    let mut errors = Vec::new();
    for candidate in source_order(source) {
        let result = match candidate {
            UpdateSource::Cnb => latest_cnb(channel),
            UpdateSource::GitHub | UpdateSource::Auto => latest_github(channel),
        };
        match result {
            Ok(info) => return Ok(info),
            Err(err) => errors.push(format!("{}：{err}", candidate.label())),
        }
    }
    Err(errors.join("；"))
}

fn latest_github(channel: UpdateChannel) -> Result<ReleaseInfo, String> {
    let asset_name = platform_asset_name().ok_or_else(|| {
        crate::ui::i18n::tr(
            "当前平台没有对应的安装包",
            "No package is built for this platform",
        )
        .to_string()
    })?;
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=30");
    let (status, body) = crate::model::api::http_json("GET", &url, "", None, 12)?;
    if !(200..300).contains(&status) {
        return Err(crate::trf!(
            "GitHub 接口返回 {status}",
            "GitHub API returned {status}"
        ));
    }
    let list: Vec<serde_json::Value> = serde_json::from_str(&body)
        .map_err(|err| crate::trf!("GitHub 返回的不是发行版列表：{err}", "Unexpected GitHub response: {err}"))?;

    let mut best: Option<(Version, &serde_json::Value)> = None;
    for item in &list {
        if item.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(tag) = item.get("tag_name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !channel.accepts(tag) {
            continue;
        }
        let Some(version) = parse_version(tag) else {
            continue;
        };
        if best.as_ref().is_some_and(|(top, _)| *top >= version) {
            continue;
        }
        best = Some((version, item));
    }
    let Some((_, newest)) = best else {
        return Err(crate::ui::i18n::tr(
            "这个通道下还没有发行版",
            "No release in this channel yet",
        )
        .to_string());
    };
    let tag = newest
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    // 优先用接口给的附件地址与大小；这个平台没有附件时按约定路径拼一个。
    let asset = newest.get("assets").and_then(|v| v.as_array()).and_then(|assets| {
        assets
            .iter()
            .find(|asset| asset.get("name").and_then(|v| v.as_str()) == Some(asset_name))
    });
    let asset_url = match asset.and_then(|a| a.get("browser_download_url")).and_then(|v| v.as_str()) {
        Some(url) => url.to_string(),
        None => asset_url(UpdateSource::GitHub, &tag, asset_name),
    };
    let asset_size = asset.and_then(|a| a.get("size")).and_then(|v| v.as_u64()).unwrap_or(0);
    Ok(ReleaseInfo {
        notes: newest.get("body").and_then(|v| v.as_str()).unwrap_or_default().trim().to_string(),
        published_at: day_of(
            newest
                .get("published_at")
                .or_else(|| newest.get("created_at"))
                .and_then(|v| v.as_str())
                .unwrap_or_default(),
        ),
        prerelease: tag.contains('-'),
        source: UpdateSource::GitHub,
        asset_name: asset_name.to_string(),
        asset_url,
        asset_size,
        tag,
    })
}

fn latest_cnb(channel: UpdateChannel) -> Result<ReleaseInfo, String> {
    let asset_name = platform_asset_name().ok_or_else(|| {
        crate::ui::i18n::tr(
            "当前平台没有对应的安装包",
            "No package is built for this platform",
        )
        .to_string()
    })?;
    // CNB 的版本列表接口要登录（匿名一律 401），公开仓库的标签可以匿名 `ls-remote`。
    let url = format!("https://cnb.cool/{CNB_REPO}.git");
    let output = crate::core::process::command("git")
        .arg("ls-remote")
        .arg("--tags")
        .arg(&url)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| crate::trf!("无法调用 git：{err}", "Unable to run git: {err}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            crate::trf!("git ls-remote 失败（退出码 {:?}）", "git ls-remote failed ({:?})", output.status.code())
        } else {
            err
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut best: Option<(Version, String)> = None;
    for line in text.lines() {
        let Some(reference) = line.split_whitespace().nth(1) else {
            continue;
        };
        let Some(tag) = reference.strip_prefix("refs/tags/") else {
            continue;
        };
        // 附注标签会多出一行 `^{}` 指向它的提交，那不是另一个标签。
        if tag.ends_with("^{}") {
            continue;
        }
        if !channel.accepts(tag) {
            continue;
        }
        let Some(version) = parse_version(tag) else {
            continue;
        };
        if best.as_ref().is_some_and(|(top, _)| *top >= version) {
            continue;
        }
        best = Some((version, tag.to_string()));
    }
    let Some((_, tag)) = best else {
        return Err(crate::ui::i18n::tr(
            "这个通道下还没有发行版",
            "No release in this channel yet",
        )
        .to_string());
    };
    Ok(ReleaseInfo {
        asset_url: asset_url(UpdateSource::Cnb, &tag, asset_name),
        notes: String::new(),
        published_at: String::new(),
        prerelease: tag.contains('-'),
        source: UpdateSource::Cnb,
        asset_name: asset_name.to_string(),
        asset_size: 0,
        tag,
    })
}

/// 按源的约定路径拼附件地址（GitHub 用接口没给地址时、CNB 一律用它）。
pub fn asset_url(source: UpdateSource, tag: &str, asset_name: &str) -> String {
    match source {
        UpdateSource::Cnb => format!("https://cnb.cool/{CNB_REPO}/-/releases/download/{tag}/{asset_name}"),
        UpdateSource::GitHub | UpdateSource::Auto => {
            format!("https://github.com/{GITHUB_REPO}/releases/download/{tag}/{asset_name}")
        }
    }
}

/// `2026-12-29T01:40:12Z` → `2026-12-29`；不是这个形状就原样返回。
fn day_of(stamp: &str) -> String {
    match stamp.split_once('T') {
        Some((day, _)) => day.to_string(),
        None => stamp.to_string(),
    }
}

/// 安装包下到哪儿：`<配置目录>/downloads`。
pub fn downloads_dir() -> PathBuf {
    crate::core::prefs::config_dir().join("downloads")
}

/// 下载安装包到 `dest`（先写 `.part` 临时文件，下完再改名）。
///
/// `progress` 里写已下载的字节数，`cancel` 置真就中断。跑在后台线程里，不碰界面。
pub fn download(
    info: &ReleaseInfo,
    dest: &Path,
    progress: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| crate::trf!("无法创建下载目录：{err}", "Unable to create downloads folder: {err}"))?;
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let _ = std::fs::remove_file(&part);
    let mut child = crate::core::process::command("curl")
        .arg("-fL")
        .arg("--retry")
        .arg("2")
        .arg("--connect-timeout")
        .arg("10")
        .arg("-o")
        .arg(&part)
        .arg(&info.asset_url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| crate::trf!("无法调用 curl 下载：{err}", "Unable to run curl: {err}"))?;

    let started = std::time::Instant::now();
    // 60 秒没涨过字节就当卡住了：大包慢速也够用，卡死的连接不至于挂到天荒地老。
    let mut last_size = 0u64;
    let mut last_growth = std::time::Instant::now();
    let status = loop {
        if cancel.load(AtomicOrdering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&part);
            return Err(crate::ui::i18n::tr("已取消下载", "Download cancelled").to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let size = std::fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
                if size != last_size {
                    last_size = size;
                    last_growth = std::time::Instant::now();
                    progress.store(size, AtomicOrdering::Relaxed);
                } else if last_growth.elapsed() > Duration::from_secs(60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&part);
                    return Err(crate::ui::i18n::tr("下载卡住了，已中止", "Download stalled and was aborted").to_string());
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&part);
                return Err(crate::trf!("下载进程异常：{err}", "Download process error: {err}"));
            }
        }
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stderr);
    }
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        let err = stderr.trim().to_string();
        return Err(if err.is_empty() {
            crate::trf!("下载失败（退出码 {:?}）", "Download failed (exit code {:?})", status.code())
        } else {
            err
        });
    }
    std::fs::rename(&part, dest)
        .map_err(|err| crate::trf!("下载完成但改名失败：{err}", "Downloaded but rename failed: {err}"))?;
    let size = std::fs::metadata(dest).map(|meta| meta.len()).unwrap_or(last_size);
    progress.store(size, AtomicOrdering::Relaxed);
    let _ = started;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_scales_and_prerelease_order() {
        assert!(is_newer("v0.1.0", "v0.1.0-dev"));
        assert!(is_newer("v0.2.0", "v0.1.9"));
        assert!(is_newer("v0.1.0-dev.3", "v0.1.0-dev"));
        assert!(is_newer("v0.1.0-rc.1", "v0.1.0-beta.2"));
        assert!(!is_newer("v0.1.0-dev", "v0.1.0"));
        assert!(!is_newer("v0.1.0", "v0.1.0"));
        assert!(!is_newer("nightly", "v0.1.0"));
    }

    #[test]
    fn parse_version_shapes() {
        assert_eq!(
            parse_version(" v1.2.3-rc.1 "),
            Some(Version {
                core: [1, 2, 3],
                pre: Some("rc.1".to_string())
            })
        );
        assert_eq!(parse_version("0.1.0").map(|v| v.core), Some([0, 1, 0]));
        assert!(parse_version("1.2").is_none());
        assert!(parse_version("v1.2.3.4").is_none());
    }

    #[test]
    fn channel_filters_prerelease_tags() {
        assert!(UpdateChannel::Stable.accepts("v0.1.0"));
        assert!(!UpdateChannel::Stable.accepts("v0.1.0-dev"));
        assert!(UpdateChannel::PreRelease.accepts("v0.1.0-dev"));
    }

    #[test]
    fn asset_url_follows_each_source() {
        assert_eq!(
            asset_url(UpdateSource::Cnb, "v0.1.0", "aiapp-linux-x64"),
            "https://cnb.cool/wyent/aiapp-client/-/releases/download/v0.1.0/aiapp-linux-x64"
        );
        assert_eq!(
            asset_url(UpdateSource::GitHub, "v0.1.0", "aiapp-linux-x64"),
            "https://github.com/wy-ent/aiapp-client/releases/download/v0.1.0/aiapp-linux-x64"
        );
    }
}
