//! 应用与插件（`apps::` 那一层）在界面上的动作：装 / 卸 / 启用 / 禁用 / 升级 /
//! 改打开位置，以及刷新列表。
//!
//! 状态只有一份：`~/.aiapp/apps_state.json`；清单是磁盘上的 `app.json`。这个模块
//! 只做两件事 —— 改状态并写盘、把扫描结果放进 `App::apps_list` 让视图渲染。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::apps::{self, AppEntry, AppsState, OpenLocation};
use crate::core::market;
use crate::core::prefs;

use super::state::{App, AppView, MarketFilter, RightDockTab};

impl App {
    /// 扫一遍应用清单并接上安装状态，结果放进 `apps_list`。
    ///
    /// 远程工作区没有本地目录，只扫用户级目录（不碰远端）。
    pub(crate) fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        let root = if self.ws.remote.is_some() {
            None
        } else {
            Some(self.ws.root.clone())
        };
        self.apps_list = apps::entries(root.as_deref(), &self.apps_state);
        cx.notify();
    }

    /// 改状态后统一走的收尾：写盘 + 重扫 + 重绘。写盘失败只报一句提示，
    /// 界面上已经改过的状态不回滚（下次打开应用还会照旧读盘）。
    fn persist_apps_state(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = apps::save_state(&self.apps_state) {
            self.normal_notice = Some(crate::trf!(
                "保存应用状态失败：{err}",
                "Failed to save app state: {err}",
                err = err
            ));
        }
        self.refresh_apps(cx);
    }

    /// 一条应用在 `apps_list` 里的清单（要从它拿版本号、kind 等）。
    fn app_entry(&self, id: &str) -> Option<AppEntry> {
        self.apps_list.iter().find(|entry| entry.id() == id).cloned()
    }

    /// 装上（或重新装上）一个应用 / 插件：市场上那个「安装」。
    pub(crate) fn install_app(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.app_entry(id) else {
            return;
        };
        apps::install(&mut self.apps_state, &entry.manifest);
        self.persist_apps_state(cx);
    }

    /// 卸载插件：状态删掉（清单目录留在磁盘上，市场里还能再装）。
    pub(crate) fn uninstall_app(&mut self, id: &str, cx: &mut Context<Self>) {
        if apps::uninstall(&mut self.apps_state, id) {
            self.drop_app_if_open(id);
            self.persist_apps_state(cx);
        }
    }

    /// 启用 / 禁用。
    pub(crate) fn set_app_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        if apps::set_enabled(&mut self.apps_state, id, enabled) {
            // 禁用之后界面还停在台上就成了「一个关不掉的页签」：收掉它。
            if !enabled {
                self.drop_app_if_open(id);
            }
            self.persist_apps_state(cx);
        }
    }

    /// 卸载 / 禁用之后：这个应用的界面要是还开着，连页签一起收掉。
    fn drop_app_if_open(&mut self, id: &str) {
        if self.app_view.as_ref().is_some_and(|view| view.id == id) {
            self.close_app_view();
            if self.right_dock == Some(RightDockTab::App(id.to_string())) {
                self.set_right_dock(None);
            }
        }
    }

    /// 跟着列表上的开关切一下启用状态。
    pub(crate) fn toggle_app_enabled(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.app_entry(id) else {
            return;
        };
        let next = !entry.enabled();
        self.set_app_enabled(id, next, cx);
    }

    /// 升级到清单里的版本。
    pub(crate) fn upgrade_app(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.app_entry(id) else {
            return;
        };
        if apps::upgrade(&mut self.apps_state, &entry.manifest) {
            self.persist_apps_state(cx);
        }
    }

    /// 改打开位置（侧边栏 / Dock）：用户的选择盖过清单声明的默认值。
    pub(crate) fn set_app_open_location(
        &mut self,
        id: &str,
        location: OpenLocation,
        cx: &mut Context<Self>,
    ) {
        if apps::set_open_location(&mut self.apps_state, id, location) {
            self.persist_apps_state(cx);
        }
    }

    /// 有界面的插件要不要在 dock 栏挂图标。
    pub(crate) fn toggle_app_dock_icon(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(installed) = self.apps_state.entries.get_mut(id) else {
            return;
        };
        installed.dock_pinned = !installed.dock_pinned;
        self.persist_apps_state(cx);
    }

    /// 打开一个应用的界面：停到右侧面板的「应用页签」上（dock 栏图标点开、应用卡片
    /// 「打开应用」、`toggle_right_dock` 回到上次那一页，都走这里）。
    ///
    /// 应用装在哪里都认（项目级 `<root>/.aiapp/apps/<id>/` 与用户级
    /// `~/.aiapp/apps/<id>/`）：界面走预览服务的 `/__preview/apps/<id>/<entry>`，目录
    /// 由注册表给。WebView 与预览面板一样「关闭即释放」：换页签或收起面板就丢掉，
    /// 再点是重新加载一次。
    pub(crate) fn open_app(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.app_entry(id) else {
            return;
        };
        if !entry.manifest.has_ui {
            self.normal_notice = Some(crate::trf!(
                "「{}」没有界面，装好就在后台",
                "{} has no UI — it runs in the background",
                entry.panel_title()
            ));
            cx.notify();
            return;
        }
        if !entry.enabled() {
            self.normal_notice = Some(crate::trf!(
                "「{}」已禁用，先在「我的应用 › 插件」里启用",
                "{} is disabled — enable it under My apps › Plugins",
                entry.panel_title()
            ));
            cx.notify();
            return;
        }
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        // 已经开着同一个应用：只切回那一页，不重新加载。
        if self.app_view.as_ref().is_some_and(|view| view.id == id) {
            self.set_right_dock(Some(RightDockTab::App(id.to_string())));
            cx.notify();
            return;
        }
        let url = entry.view_url(&base);
        let webview = cx.new(|cx| {
            gpui_webview::WebView::build(wry::WebViewBuilder::new(), window, cx)
                .expect("failed to create WebView")
        });
        webview.update(cx, |view, _| view.load_url(&url));
        self.app_view = Some(AppView {
            id: id.to_string(),
            webview,
        });
        self.set_right_dock(Some(RightDockTab::App(id.to_string())));
        cx.notify();
    }

    /// 丢掉打开着的应用界面（卸载 / 禁用之后界面还停在台上时用；换页签、收起面板
    /// 由 [`App::set_right_dock`] 统一丢）。
    pub(crate) fn close_app_view(&mut self) {
        self.app_view = None;
    }

    /// dock 栏上该显示的图标（有界面 + 启用 + 挂在 dock 栏）。
    pub(crate) fn dock_app_icons(&self) -> Vec<AppEntry> {
        self.apps_list
            .iter()
            .filter(|entry| entry.shows_dock_icon())
            .cloned()
            .collect()
    }

    /// 已装的插件（「我的应用 › 插件」那一列）。
    pub(crate) fn installed_plugins(&self) -> Vec<AppEntry> {
        self.apps_list
            .iter()
            .filter(|entry| entry.installed() && entry.manifest.kind == apps::AppKind::Plugin)
            .cloned()
            .collect()
    }

    /// 自己做的小应用。
    pub(crate) fn installed_apps(&self) -> Vec<AppEntry> {
        self.apps_list
            .iter()
            .filter(|entry| entry.installed() && entry.manifest.kind == apps::AppKind::App)
            .cloned()
            .collect()
    }

    /// 市场页当前的来源选择（`prefs.market_source`，认不出按「自动」）。
    pub(crate) fn market_source(&self) -> market::MarketSource {
        market::MarketSource::parse(&self.prefs.market_source)
    }

    /// 改来源（写回 `prefs.json`，下次启动照旧）。
    pub(crate) fn set_market_source(&mut self, source: market::MarketSource, cx: &mut Context<Self>) {
        self.prefs.market_source = source.as_str().to_string();
        self.market_source_open = false;
        self.market_filter = MarketFilter::All;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 组织内市场的条目（登录了组织、当前空间是团队时才有）。
    ///
    /// 数据来自 `team_login.market`（`GET /api/market` 的同步结果），并且按
    /// 团队版 › 显示范围过滤；退出登录 / 切回个人空间后这里就是空的。
    pub(crate) fn org_market_items(&self) -> Vec<market::MarketItem> {
        if !self.team_login.in_team_space() {
            return Vec::new();
        }
        let org = self.team_login.team_tag().unwrap_or_default();
        let viewer = self.team_login.viewer_id().to_string();
        self.team_login
            .market
            .apps
            .iter()
            .filter(|item| self.prefs.team_app_scope_allows(&viewer, &item.owner))
            .map(|item| market::MarketItem {
                id: item.id.clone(),
                name: item.name.clone(),
                // 团队市场里的条目按插件算：它们是从市场装进来的扩展。
                kind: apps::AppKind::Plugin,
                category: String::new(),
                desc: item.description.clone(),
                version: item.version.clone(),
                author: item.owner.clone(),
                repo: String::new(),
                git_ref: String::new(),
                host: market::MarketHost::Org,
                org: org.clone(),
            })
            .collect()
    }

    /// 市场页要显示的全部条目：按来源挑好的那一份（已按 id 去重）。
    pub(crate) fn market_list(&self) -> Vec<market::MarketItem> {
        let org = self.org_market_items();
        market::pick(
            self.market_source(),
            &org,
            &self.market_items,
            self.market_items
                .first()
                .map(|item| item.host)
                .unwrap_or(market::MarketHost::Cnb),
        )
    }

    /// 市场页的卡片：条目 + 本地安装状态（装上没有、启用没有、能不能升级）。
    pub(crate) fn market_cards(&self, kind: apps::AppKind) -> Vec<MarketCard> {
        self.market_list()
            .into_iter()
            .filter(|item| item.kind == kind)
            .map(|item| {
                let entry = self.apps_list.iter().find(|entry| entry.id() == item.id);
                let state = entry.and_then(|entry| entry.state.clone());
                MarketCard {
                    installed: state.is_some(),
                    enabled: state.as_ref().is_none_or(|state| state.enabled),
                    upgradable: state
                        .as_ref()
                        .is_some_and(|state| !state.version.is_empty() && state.version != item.version),
                    item,
                }
            })
            .collect()
    }

    /// 从市场装一个条目（记下它来自哪个组织，装完在「我的应用」里也挂组织 tag）。
    pub(crate) fn install_market_item(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(item) = self.market_list().into_iter().find(|item| item.id == id) else {
            return;
        };
        let manifest = item_manifest(&item);
        apps::install_in(&mut self.apps_state, &manifest, &item.org);
        // 装完让本地注册表也认得它（「我的应用」按 `apps_list` 渲染）。
        if !self.apps_list.iter().any(|entry| entry.id() == id) {
            self.apps_list.push(apps::AppEntry {
                manifest: manifest.clone(),
                state: self.apps_state.get(id).cloned(),
            });
        }
        self.persist_apps_state(cx);
    }

    /// 进市场页时抓一次公开索引：内存里空着就先读缓存，缓存也没有（或太旧）就后台抓。
    pub(crate) fn sync_market(&mut self, cx: &mut Context<Self>) {
        if self.market_loading {
            return;
        }
        if self.market_items.is_empty() {
            if let Some(cache) = market::load_cache() {
                self.market_items = cache.apps;
                self.market_fetched_at = Some(cache.fetched_at);
            }
        }
        let fresh = self
            .market_fetched_at
            .is_some_and(|at| crate::chat::now_ms().saturating_sub(at) < MARKET_TTL_MS);
        if fresh {
            cx.notify();
            return;
        }
        self.market_loading = true;
        let task = cx.background_spawn(async move { market::refresh_public() });
        cx.spawn(async move |this, cx| {
            let fetched = task.await;
            let _ = this.update(cx, |this, cx| {
                this.market_loading = false;
                if let Some(cache) = fetched {
                    this.market_items = cache.apps;
                    this.market_fetched_at = Some(cache.fetched_at);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// 公开索引的缓存有效期：一天内不重抓（要立刻刷新就点「刷新来源列表」）。
const MARKET_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// 市场卡片：一条索引条目 + 它在本地的安装状态。
#[derive(Clone, Debug)]
pub(crate) struct MarketCard {
    pub item: market::MarketItem,
    pub installed: bool,
    pub enabled: bool,
    pub upgradable: bool,
}

/// 把一条市场条目变成一份清单（装上之后 `apps_list` / 卡片都按清单读）。
pub(crate) fn item_manifest(item: &market::MarketItem) -> apps::AppManifest {
    apps::AppManifest {
        id: item.id.clone(),
        name: item.title(),
        kind: item.kind,
        desc: item.desc.clone(),
        category: item.category.clone(),
        version: item.version.clone(),
        has_ui: true,
        open: match item.kind {
            apps::AppKind::App => apps::OpenLocation::Dock,
            apps::AppKind::Plugin => apps::OpenLocation::Sidebar,
        },
        entry: String::new(),
        author: item.author.clone(),
        dir: std::path::PathBuf::new(),
    }
}

/// 从磁盘读一份状态（启动时用；读不出来就是空状态，界面照样能开）。
pub(crate) fn load_apps_state() -> AppsState {
    apps::load_state()
}
