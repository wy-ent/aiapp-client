//! 应用与插件：客户端里可扩展能力的统一登记处（架构统一为「应用」）。
//!
//! 这里说的**应用**包括两种来源，同一个清单格式、同一套打开方式，只是 marketplace
//! 上的角色不同：
//!
//! * `kind = app` —— 自己做出来的小应用（对话里生成、或「新建应用」建的）：市场上
//!   只有一个「打开」。
//! * `kind = plugin` —— 从市场装进来的插件：市场上只有一个「安装」，装完进「我的
//!   应用 › 插件」，支持启用 / 禁用 / 卸载 / 升级。插件分有界面 / 无界面两种：
//!   无界面的（发通知、跑定时）装好就退到后台；有界面的才能在 dock 栏挂一个图标
//!   按钮（`dock_pinned`）。
//!
//! 一条清单一个目录：项目级 `<root>/.aiapp/apps/<id>/app.json`（插件在
//! `<root>/.aiapp/plugins/<id>/app.json`），用户级 `~/.aiapp/apps/<id>/app.json`
//! 与 `~/.aiapp/plugins/<id>/app.json` —— 目录本身就是真相源（一条应用一个文件夹，
//! git 合并不会冲突，删掉文件夹就是删掉应用）。
//! 安装状态（是否装上、是否启用、用户改过的打开位置、是否挂 dock 栏图标）记在
//! `~/.aiapp/apps_state.json`，是纯状态不是真相源：丢了按清单重建，升级只比版本号。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 应用的来源：自己做的小应用 / 市场装来的插件。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    #[default]
    App,
    Plugin,
}

impl AppKind {
    /// 面向用户的叫法（界面文案直接用）。
    pub fn label(self) -> &'static str {
        match self {
            AppKind::App => crate::ui::i18n::tr("应用", "App"),
            AppKind::Plugin => crate::ui::i18n::tr("插件", "Plugin"),
        }
    }
}

/// 打开位置。清单里声明默认值，用户可以在应用里改（`InstalledApp::open`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenLocation {
    /// 右侧侧边栏（停靠面板）。
    Sidebar,
    /// dock 栏上的一个图标：点了才展开。
    Dock,
}

impl OpenLocation {
    pub fn label(self) -> &'static str {
        match self {
            OpenLocation::Sidebar => crate::ui::i18n::tr("侧边栏", "Sidebar"),
            OpenLocation::Dock => crate::ui::i18n::tr("Dock", "Dock"),
        }
    }
}

impl Default for OpenLocation {
    /// 应用（自己做的小应用）默认走 dock 栏图标，插件默认在侧边栏展开。
    fn default() -> Self {
        OpenLocation::Dock
    }
}

/// 一份应用清单（`app.json`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppManifest {
    /// 稳定标识：清单的 `id` 优先，缺了就用目录名。装上去之后状态按它索引。
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: AppKind,
    #[serde(default)]
    pub desc: String,
    /// 分类（数据源 / 自动化 / 开发工具 / 效率 / 报表…）：市场可以按它筛。
    #[serde(default)]
    pub category: String,
    #[serde(default = "default_version")]
    pub version: String,
    /// 有界面的才在 dock 栏出图标按钮；无界面的插件装了就退到后台。
    #[serde(default = "default_true")]
    pub has_ui: bool,
    /// 清单声明的默认打开位置（用户改过就听用户的，见 `InstalledApp::open`）。
    #[serde(default = "default_open")]
    pub open: OpenLocation,
    /// 界面入口文件（相对清单所在目录），默认 `index.html`。
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub author: String,
    /// 清单所在的目录（不进文件，扫描时填上）。
    #[serde(skip)]
    pub dir: PathBuf,
}

fn default_version() -> String {
    "0.0.1".to_string()
}

fn default_true() -> bool {
    true
}

/// 清单没写 `open` 时：应用走 dock 栏图标、插件在侧边栏展开。
fn default_open() -> OpenLocation {
    OpenLocation::Dock
}

impl AppManifest {
    /// 入口文件的相对路径（`entry` 缺省就是 `index.html`）。
    pub fn entry_rel(&self) -> String {
        let entry = self.entry.trim().trim_start_matches('/');
        if entry.is_empty() {
            "index.html".to_string()
        } else {
            entry.to_string()
        }
    }
}

/// 一条应用的安装 / 启用状态。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledApp {
    #[serde(default)]
    pub kind: AppKind,
    /// 装上的版本：升级就是拿它和清单里的 `version` 比。
    #[serde(default)]
    pub version: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 用户改过的打开位置；`None` = 听清单声明的。
    #[serde(default)]
    pub open: Option<OpenLocation>,
    /// 有界面的插件要不要在 dock 栏挂一个图标按钮（装上是默认挂）。
    #[serde(default = "default_true")]
    pub dock_pinned: bool,
    /// 装的时候这条应用来自哪个组织（组织内市场的应用 / 插件才有，空 = 公开市场）。
    /// 界面上凡是显示它名字的地方都要挂一枚组织 tag。
    #[serde(default)]
    pub org: String,
}

impl Default for InstalledApp {
    fn default() -> Self {
        Self {
            kind: AppKind::default(),
            version: String::new(),
            enabled: true,
            open: None,
            dock_pinned: true,
            org: String::new(),
        }
    }
}

impl InstalledApp {
    /// 这个应用实际生效的打开位置：用户改过就听用户的，否则听清单声明的。
    pub fn open_location(&self, manifest: &AppManifest) -> OpenLocation {
        self.open.unwrap_or(manifest.open)
    }

    /// 有界面的插件是否在 dock 栏挂图标。
    pub fn shows_dock_icon(&self, manifest: &AppManifest) -> bool {
        self.enabled && manifest.has_ui && self.dock_pinned
    }
}

/// `~/.aiapp/apps_state.json`：安装状态，纯状态不是真相源。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppsState {
    #[serde(default)]
    pub entries: BTreeMap<String, InstalledApp>,
}

impl AppsState {
    pub fn get(&self, id: &str) -> Option<&InstalledApp> {
        self.entries.get(id)
    }
}

/// 一条「清单 + 状态」的应用条目（界面按它渲染）。
#[derive(Clone, Debug)]
pub struct AppEntry {
    pub manifest: AppManifest,
    /// `None` = 还没有状态（市场上看到、还没装上的插件）。
    pub state: Option<InstalledApp>,
}

impl AppEntry {
    pub fn id(&self) -> &str {
        &self.manifest.id
    }

    pub fn installed(&self) -> bool {
        self.state.is_some()
    }

    pub fn enabled(&self) -> bool {
        self.state.as_ref().is_none_or(|state| state.enabled)
    }

    pub fn open_location(&self) -> OpenLocation {
        match &self.state {
            Some(state) => state.open_location(&self.manifest),
            None => self.manifest.open,
        }
    }

    /// 已装的版本和清单里的版本不一致（列表里有新版本）：可以升级。
    pub fn upgradable(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| !state.version.is_empty() && state.version != self.manifest.version)
    }

    /// 这条应用来自哪个组织（组织内市场的条目才有；公开市场的条目是 `None`）。
    pub fn org(&self) -> Option<&str> {
        self.state
            .as_ref()
            .map(|state| state.org.trim())
            .filter(|org| !org.is_empty())
    }

    /// 有界面 + 启用 + 挂在 dock 栏：dock 栏上出一个图标按钮。
    pub fn shows_dock_icon(&self) -> bool {
        match &self.state {
            Some(state) => state.shows_dock_icon(&self.manifest),
            None => false,
        }
    }

    /// 界面在预览服务上的地址：`{base}/__preview/apps/{id}/{entry}`。应用装在
    /// `~/.aiapp/apps/` 时不在工作区里，只有这条路由能把它端出来。
    pub fn view_url(&self, base: &str) -> String {
        format!(
            "{base}/__preview/apps/{}/{}",
            self.id(),
            self.manifest.entry_rel()
        )
    }

    /// 在右侧面板里展开的那个入口（侧边栏模式 / dock 栏图标点开都走它）。
    pub fn panel_title(&self) -> String {
        if self.manifest.name.trim().is_empty() {
            self.manifest.id.clone()
        } else {
            self.manifest.name.clone()
        }
    }
}

/// 用户级应用目录：`~/.aiapp/apps`（可用 `AIAPP_APPS_DIR` 覆盖，方便测试）。
pub fn apps_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIAPP_APPS_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    crate::core::prefs::home_dir().join(".aiapp").join("apps")
}

/// 用户级插件目录：`~/.aiapp/plugins`。
pub fn plugins_dir() -> PathBuf {
    apps_dir()
        .parent()
        .map(|parent| parent.join("plugins"))
        .unwrap_or_else(|| crate::core::prefs::home_dir().join(".aiapp").join("plugins"))
}

/// 安装状态文件：`~/.aiapp/apps_state.json`。
pub fn state_path() -> PathBuf {
    apps_dir()
        .parent()
        .map(|parent| parent.join("apps_state.json"))
        .unwrap_or_else(|| crate::core::prefs::home_dir().join(".aiapp").join("apps_state.json"))
}

/// 扫一个应用目录：每个子目录一份 `app.json`，坏清单跳过不炸。
///
/// 目录名当缺省 id；清单里写了 `id` 就以清单为准（重命名目录不会丢状态）。
pub fn scan_dir(dir: &Path) -> Vec<AppManifest> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<AppManifest> = Vec::new();
    for item in read.flatten() {
        let path = item.path();
        if !path.is_dir() {
            continue;
        }
        let Some(folder) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(raw) = std::fs::read_to_string(path.join("app.json")) else {
            continue;
        };
        let Ok(mut manifest) = serde_json::from_str::<AppManifest>(&raw) else {
            eprintln!(
                "{}",
                crate::trf!(
                    "aiapp: 跳过无法解析的应用清单：{folder}/app.json",
                    "aiapp: skipped unreadable app manifest: {folder}/app.json",
                    folder = folder
                )
            );
            continue;
        };
        if manifest.id.trim().is_empty() {
            manifest.id = folder.to_string();
        }
        if manifest.name.trim().is_empty() {
            manifest.name = manifest.id.clone();
        }
        // 清单没声明 `open` 时按来源定默认值：应用走 dock 栏图标，插件在侧边栏展开。
        if manifest.open == OpenLocation::Dock && manifest.kind == AppKind::Plugin {
            // 插件只有显式写了 `open: "dock"` 才挂 dock 栏。`app.json` 里没写这一项时
            // 反序列化走的是 `default_open()`，这里没法区分「没写」和「写了 dock」，
            // 所以统一按 `kind` 定：插件的默认位置是侧边栏。
            manifest.open = OpenLocation::Sidebar;
        }
        manifest.dir = path;
        out.push(manifest);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 读安装状态（文件不存在 → 空状态）。
pub fn load_state() -> AppsState {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<AppsState>(&raw).ok())
        .unwrap_or_default()
}

/// 写安装状态（先写临时文件再改名，中途断电不会写坏）。
pub fn save_state(state: &AppsState) -> std::io::Result<()> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(state)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// 项目级 + 用户级的全部清单（项目级优先：同一个 id 以项目里的为准）。
pub fn scan(root: Option<&Path>) -> Vec<AppManifest> {
    let mut out: Vec<AppManifest> = Vec::new();
    if let Some(root) = root {
        out.extend(scan_dir(&root.join(".aiapp").join("apps")));
        out.extend(scan_dir(&root.join(".aiapp").join("plugins")));
    }
    let seen: Vec<String> = out.iter().map(|m| m.id.clone()).collect();
    for manifest in scan_dir(&apps_dir()).into_iter().chain(scan_dir(&plugins_dir())) {
        if !seen.contains(&manifest.id) {
            out.push(manifest);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 全部应用（清单 + 安装状态），界面渲染这一份。
pub fn entries(root: Option<&Path>, state: &AppsState) -> Vec<AppEntry> {
    scan(root)
        .into_iter()
        .map(|manifest| {
            let state = state.get(&manifest.id).cloned();
            AppEntry { manifest, state }
        })
        .collect()
}

/// 装上（或更新到清单里的版本）：状态记下版本号、默认启用。
pub fn install<'a>(state: &'a mut AppsState, manifest: &AppManifest) -> &'a mut InstalledApp {
    install_in(state, manifest, "")
}

/// 同上，另外记下这条应用来自哪个组织（组织内市场的条目才有；空 = 公开市场）。
///
/// 组织记在这条状态里：装上之后就跟着它走，界面上凡是显示名字的地方都要挂组织 tag。
pub fn install_in<'a>(
    state: &'a mut AppsState,
    manifest: &AppManifest,
    org: &str,
) -> &'a mut InstalledApp {
    state
        .entries
        .entry(manifest.id.clone())
        .and_modify(|installed| {
            installed.kind = manifest.kind;
            installed.version = manifest.version.clone();
            if !org.trim().is_empty() {
                installed.org = org.trim().to_string();
            }
        })
        .or_insert_with(|| InstalledApp {
            kind: manifest.kind,
            version: manifest.version.clone(),
            enabled: true,
            open: None,
            dock_pinned: true,
            org: org.trim().to_string(),
        })
}

/// 卸载：把状态删掉（清单目录留着，市场里还能再装一次）。
pub fn uninstall(state: &mut AppsState, id: &str) -> bool {
    state.entries.remove(id).is_some()
}

/// 启用 / 禁用（禁用后 dock 栏不再有它的图标，模型也调不到它）。
pub fn set_enabled(state: &mut AppsState, id: &str, enabled: bool) -> bool {
    match state.entries.get_mut(id) {
        Some(installed) => {
            installed.enabled = enabled;
            true
        }
        None => false,
    }
}

/// 升级：把装上的版本号追到清单里的版本。
pub fn upgrade(state: &mut AppsState, manifest: &AppManifest) -> bool {
    match state.entries.get_mut(&manifest.id) {
        Some(installed) => {
            installed.version = manifest.version.clone();
            true
        }
        None => false,
    }
}

/// 改打开位置（侧边栏 / Dock）：用户的选择盖过清单声明。
pub fn set_open_location(state: &mut AppsState, id: &str, location: OpenLocation) -> bool {
    match state.entries.get_mut(id) {
        Some(installed) => {
            installed.open = Some(location);
            true
        }
        None => false,
    }
}

/// 一个应用的清单目录（项目级优先，其次用户级）：预览服务按它找界面文件。
pub fn dir_of(root: &Path, id: &str) -> Option<PathBuf> {
    scan(Some(root))
        .into_iter()
        .find(|manifest| manifest.id == id)
        .map(|manifest| manifest.dir)
}

/// dock 栏上要显示的图标（有界面 + 启用 + 挂在 dock 栏），按应用顺序。
pub fn dock_icons(root: Option<&Path>, state: &AppsState) -> Vec<AppEntry> {
    entries(root, state)
        .into_iter()
        .filter(|entry| entry.shows_dock_icon())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str, kind: AppKind, open: OpenLocation, version: &str) -> AppManifest {
        AppManifest {
            id: id.to_string(),
            name: id.to_string(),
            kind,
            desc: String::new(),
            category: String::new(),
            version: version.to_string(),
            has_ui: true,
            open,
            entry: String::new(),
            author: String::new(),
            dir: PathBuf::new(),
        }
    }

    #[test]
    fn install_enable_disable_upgrade_round_trip() {
        let plugin = manifest("db-query", AppKind::Plugin, OpenLocation::Sidebar, "1.2.0");
        let mut state = AppsState::default();

        // 没装：市场里只有「安装」。
        assert!(state.get("db-query").is_none());
        install(&mut state, &plugin);
        let installed = state.get("db-query").expect("装上了");
        assert_eq!(installed.version, "1.2.0");
        assert!(installed.enabled);

        // 禁用 → 启用。
        assert!(set_enabled(&mut state, "db-query", false));
        assert!(!state.get("db-query").unwrap().enabled);
        assert!(set_enabled(&mut state, "db-query", true));

        // 有新版本：清单版本变了 → 可升级 → 升级后版本追上。
        let newer = manifest("db-query", AppKind::Plugin, OpenLocation::Sidebar, "1.3.0");
        let entry = AppEntry {
            manifest: newer.clone(),
            state: state.get("db-query").cloned(),
        };
        assert!(entry.upgradable());
        assert!(upgrade(&mut state, &newer));
        let entry = AppEntry {
            manifest: newer,
            state: state.get("db-query").cloned(),
        };
        assert!(!entry.upgradable());
        assert_eq!(state.get("db-query").unwrap().version, "1.3.0");

        // 卸载：
        assert!(uninstall(&mut state, "db-query"));
        assert!(state.get("db-query").is_none());
        // 再卸载一次什么都不做（不是错误）。
        assert!(!uninstall(&mut state, "db-query"));
    }

    #[test]
    fn installing_an_org_item_keeps_the_org_tag_on_the_entry() {
        let plugin = manifest("crm-sync", AppKind::Plugin, OpenLocation::Sidebar, "1.3.0");
        let mut state = AppsState::default();

        // 公开市场的条目：没有组织 tag。
        install(&mut state, &plugin);
        let entry = AppEntry {
            manifest: plugin.clone(),
            state: state.get("crm-sync").cloned(),
        };
        assert_eq!(entry.org(), None);

        // 组织内市场的条目：装上之后组织名跟着这条状态走。
        let mut org_state = AppsState::default();
        install_in(&mut org_state, &plugin, "星辰科技");
        let entry = AppEntry {
            manifest: plugin.clone(),
            state: org_state.get("crm-sync").cloned(),
        };
        assert_eq!(entry.org(), Some("星辰科技"));

        // 重新装一遍（升级）不会把组织抹掉。
        install(&mut org_state, &plugin);
        assert_eq!(org_state.get("crm-sync").unwrap().org, "星辰科技");

        // 空的组织名不写进去。
        let mut plain = AppsState::default();
        install_in(&mut plain, &plugin, "   ");
        assert_eq!(plain.get("crm-sync").unwrap().org, "");
    }

    #[test]
    fn a_timeline_of_status_changes_for_unknown_ids_is_a_no_op() {
        let mut state = AppsState::default();
        assert!(!set_enabled(&mut state, "nope", true));
        assert!(!set_open_location(&mut state, "nope", OpenLocation::Dock));
        assert!(!upgrade(
            &mut state,
            &manifest("nope", AppKind::App, OpenLocation::Dock, "1.0.0")
        ));
    }

    #[test]
    fn open_location_defaults_to_the_manifest_and_the_user_override_wins() {
        let app = manifest("weekly", AppKind::App, OpenLocation::Dock, "0.1.0");
        let plugin = manifest("db-query", AppKind::Plugin, OpenLocation::Sidebar, "1.0.0");
        let mut state = AppsState::default();
        install(&mut state, &plugin);
        let entry = AppEntry {
            manifest: plugin.clone(),
            state: state.get("db-query").cloned(),
        };
        assert_eq!(entry.open_location(), OpenLocation::Sidebar);

        // 用户把它挪到 dock 栏：盖过清单声明。
        assert!(set_open_location(&mut state, "db-query", OpenLocation::Dock));
        let entry = AppEntry {
            manifest: plugin,
            state: state.get("db-query").cloned(),
        };
        assert_eq!(entry.open_location(), OpenLocation::Dock);

        // 应用没装也有默认位置（dock 栏图标）。
        let entry = AppEntry {
            manifest: app,
            state: None,
        };
        assert_eq!(entry.open_location(), OpenLocation::Dock);
    }

    #[test]
    fn only_enabled_plugins_with_a_ui_hang_an_icon_on_the_dock() {
        let mut state = AppsState::default();
        let mut plugin = manifest("db-query", AppKind::Plugin, OpenLocation::Sidebar, "1.0.0");
        let mut faceless = manifest("feishu-notify", AppKind::Plugin, OpenLocation::Dock, "1.0.0");
        faceless.has_ui = false;
        install(&mut state, &plugin);
        install(&mut state, &faceless);

        let entry = |manifest: &AppManifest, state: &AppsState| AppEntry {
            manifest: manifest.clone(),
            state: state.get(&manifest.id).cloned(),
        };
        assert!(entry(&plugin, &state).shows_dock_icon());
        // 没有界面的插件装好就退到后台：dock 栏上不留图标。
        assert!(!entry(&faceless, &state).shows_dock_icon());

        // 禁用之后图标收起。
        set_enabled(&mut state, "db-query", false);
        assert!(!entry(&plugin, &state).shows_dock_icon());
        set_enabled(&mut state, "db-query", true);

        // 用户把它从 dock 栏摘掉（插件仍在，只是不占位置）。
        state.entries.get_mut("db-query").unwrap().dock_pinned = false;
        assert!(!entry(&plugin, &state).shows_dock_icon());

        // 没装的应用不挂图标。
        plugin.id = "not-installed".into();
        assert!(!entry(&plugin, &state).shows_dock_icon());
    }

    #[test]
    fn scanning_reads_manifests_and_skips_broken_ones() {
        let dir = std::env::temp_dir().join(format!("aiapp-apps-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let good = dir.join("db-query");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("app.json"),
            r#"{
                "name": "数据库查询",
                "kind": "plugin",
                "desc": "读本机 MySQL / Postgres",
                "category": "数据源",
                "version": "1.2.0",
                "open": "sidebar"
            }"#,
        )
        .unwrap();
        // 坏清单（不是 JSON）：跳过，不影响别的。
        let broken = dir.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("app.json"), "{ not json").unwrap();
        // 没有清单的文件夹：跳过。
        std::fs::create_dir_all(dir.join("empty")).unwrap();

        let found = scan_dir(&dir);
        assert_eq!(found.len(), 1);
        let manifest = &found[0];
        // 清单没写 id：用目录名；名字缺省回落到 id。
        assert_eq!(manifest.id, "db-query");
        assert_eq!(manifest.name, "数据库查询");
        assert_eq!(manifest.kind, AppKind::Plugin);
        assert_eq!(manifest.category, "数据源");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.open, OpenLocation::Sidebar);
        // 入口缺省是 index.html。
        assert_eq!(manifest.entry_rel(), "index.html");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plugin_manifest_without_an_open_field_lands_in_the_sidebar() {
        let dir = std::env::temp_dir().join(format!("aiapp-apps-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("notify");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("app.json"),
            r#"{ "kind": "plugin", "name": "飞书通知", "has_ui": false, "version": "1.0.0" }"#,
        )
        .unwrap();
        let found = scan_dir(&dir);
        assert_eq!(found[0].open, OpenLocation::Sidebar);
        assert!(!found[0].has_ui);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_app_entry_knows_the_url_of_its_ui() {
        let mut manifest = manifest("db-query", AppKind::Plugin, OpenLocation::Sidebar, "1.0.0");
        let entry = AppEntry {
            manifest: manifest.clone(),
            state: None,
        };
        assert_eq!(
            entry.view_url("http://127.0.0.1:4444"),
            "http://127.0.0.1:4444/__preview/apps/db-query/index.html"
        );
        // 清单自己声明了入口文件：地址跟着走，缺省才是 index.html。
        manifest.entry = "ui/main.html".into();
        let entry = AppEntry {
            manifest,
            state: None,
        };
        assert_eq!(
            entry.view_url("http://h"),
            "http://h/__preview/apps/db-query/ui/main.html"
        );
    }
}
