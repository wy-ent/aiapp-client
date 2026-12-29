//! 市场索引：应用 / 插件的目录（`index.json`），一份 schema 三个来源。
//!
//! 市场不搭自有后端：目录就是一个公开 git 仓库里的 `index.json`，代码仍在作者
//! 自己的仓库里（`repo` + `ref` 钉死版本）。三个来源：
//!
//! * **国内 · CNB** —— `cnb.cool/<slug>/-/git/raw/main/index.json`（匿名可读）；
//! * **国际 · GitHub** —— `raw.githubusercontent.com/<slug>/main/index.json`；
//! * **组织内** —— 组织服务的 `GET /api/market`（要登录，只在团队空间里出现）。
//!
//! 界面上的「来源」默认是**自动**：组织内优先，再补国内 · CNB，CNB 取不到换
//! GitHub。公开来源抓下来的结果按来源缓存到 `~/.aiapp/market_cache.json`（纯缓存，
//! 删了下次重新抓），组织内那份跟着登录状态走，不进这个缓存。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::apps::AppKind;

/// 一个市场条目是从哪个来源来的。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MarketHost {
    /// 国内 · CNB 索引。
    #[default]
    Cnb,
    /// 国际 · GitHub 索引。
    Github,
    /// 组织内（组织服务的 `GET /api/market`）。
    Org,
}

impl MarketHost {
    /// 卡片上那枚来源徽标的字。
    pub fn badge(self) -> &'static str {
        match self {
            MarketHost::Cnb => "CNB",
            MarketHost::Github => "GitHub",
            MarketHost::Org => crate::ui::i18n::tr("组织内", "Org"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MarketHost::Cnb => "cnb",
            MarketHost::Github => "github",
            MarketHost::Org => "org",
        }
    }
}

/// 界面上的来源选择：自动 / 组织内 / 国内 · CNB / 国际 · GitHub。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MarketSource {
    /// 自动：组织内（已登录时）+ 国内 · CNB，CNB 取不到就换 GitHub。
    #[default]
    Auto,
    Org,
    Cnb,
    Github,
}

impl MarketSource {
    pub fn label(self) -> &'static str {
        match self {
            MarketSource::Auto => crate::ui::i18n::tr("自动", "Auto"),
            MarketSource::Org => crate::ui::i18n::tr("组织内", "Org"),
            MarketSource::Cnb => crate::ui::i18n::tr("国内 · CNB", "CNB"),
            MarketSource::Github => crate::ui::i18n::tr("国际 · GitHub", "GitHub"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MarketSource::Auto => "auto",
            MarketSource::Org => "org",
            MarketSource::Cnb => "cnb",
            MarketSource::Github => "github",
        }
    }

    /// 存的字符串（`prefs.market_source`）读回来；认不出按「自动」。
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "org" => MarketSource::Org,
            "cnb" => MarketSource::Cnb,
            "github" => MarketSource::Github,
            _ => MarketSource::Auto,
        }
    }
}

/// 市场索引里的一条（应用或插件）：只有元数据 + 指回作者仓库的地址。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MarketItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: AppKind,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    /// 作者的仓库（`wy-ent/db-query` 这种 `owner/name`）。
    #[serde(default)]
    pub repo: String,
    /// 钉死的版本（tag 或 commit）。
    #[serde(default, rename = "ref")]
    pub git_ref: String,
    /// 这个条目是哪个来源给的（不入索引文件，抓回来时填上）。
    #[serde(default)]
    pub host: MarketHost,
    /// 组织名：只有 `host = org` 时有值，界面上那枚组织 tag 用它。
    #[serde(default)]
    pub org: String,
}

impl MarketItem {
    /// 界面上该显示的名字（清单缺名字就用 id）。
    pub fn title(&self) -> String {
        if self.name.trim().is_empty() {
            self.id.clone()
        } else {
            self.name.clone()
        }
    }

    /// 来源那一行的仓库地址：`wnb.cool/wyent/db-query@v1.2.0` 这种写法。
    pub fn repo_line(&self) -> String {
        let repo = self.repo.trim();
        if repo.is_empty() {
            return String::new();
        }
        let git_ref = self.git_ref.trim();
        if git_ref.is_empty() {
            repo.to_string()
        } else {
            format!("{repo}@{git_ref}")
        }
    }
}

/// 一个公开索引的地址（国内 · CNB 在前，国际 · GitHub 在后）。
pub fn public_sources() -> [(MarketHost, &'static str); 2] {
    [
        (
            MarketHost::Cnb,
            "https://cnb.cool/wyent/aiapp-market/-/git/raw/main/index.json",
        ),
        (
            MarketHost::Github,
            "https://raw.githubusercontent.com/wy-ent/aiapp-market/main/index.json",
        ),
    ]
}

/// 解析一份 `index.json`：`{ "version": 1, "apps": [ … ] }`，缺 id 的条目丢掉。
pub fn parse_index(host: MarketHost, body: &str) -> Vec<MarketItem> {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let Some(list) = value.get("apps").and_then(|apps| apps.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<MarketItem> = Vec::new();
    for raw in list {
        let Ok(mut item) = serde_json::from_value::<MarketItem>(raw.clone()) else {
            continue;
        };
        item.id = item.id.trim().to_string();
        if item.id.is_empty() {
            continue;
        }
        item.host = host;
        // 同一个索引里重复 id：先来的算数。
        if out.iter().any(|seen| seen.id == item.id) {
            continue;
        }
        out.push(item);
    }
    out
}

/// 公开市场缓存：`~/.aiapp/market_cache.json`（纯缓存，删了会自动重抓）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MarketCache {
    #[serde(default)]
    pub host: MarketHost,
    #[serde(default)]
    pub fetched_at: u64,
    #[serde(default)]
    pub apps: Vec<MarketItem>,
}

pub fn cache_path() -> PathBuf {
    crate::core::prefs::home_dir()
        .join(".aiapp")
        .join("market_cache.json")
}

pub fn load_cache() -> Option<MarketCache> {
    let raw = std::fs::read_to_string(cache_path()).ok()?;
    let mut cache: MarketCache = serde_json::from_str(&raw).ok()?;
    if cache.apps.is_empty() {
        return None;
    }
    // 老缓存里没写 host：按默认（CNB）算，别让来源徽标空着。
    if cache.host == MarketHost::Org {
        cache.host = MarketHost::Cnb;
    }
    for item in cache.apps.iter_mut() {
        if item.host == MarketHost::Org {
            item.host = cache.host;
        }
    }
    Some(cache)
}

pub fn save_cache(cache: &MarketCache) {
    let path = cache_path();
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(body) = serde_json::to_string_pretty(cache) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis() as u64)
        .unwrap_or(0)
}

/// 抓一份公开索引：先试国内 · CNB，取不到再试国际 · GitHub。
///
/// 返回 `(来源, 条目)`；两边都取不到就是 `None`（界面退回上一次的缓存 / 内置模板）。
pub fn fetch_public() -> Option<(MarketHost, Vec<MarketItem>)> {
    for (host, url) in public_sources() {
        let Ok((status, body)) = crate::model::api::http_json("GET", url, "", None, 8) else {
            continue;
        };
        if !(200..300).contains(&status) {
            continue;
        }
        let items = parse_index(host, &body);
        if !items.is_empty() {
            return Some((host, items));
        }
    }
    None
}

/// 抓公开索引并写缓存（后台线程里调）。
pub fn refresh_public() -> Option<MarketCache> {
    let (host, apps) = fetch_public()?;
    let cache = MarketCache {
        host,
        fetched_at: now_ms(),
        apps,
    };
    save_cache(&cache);
    Some(cache)
}

/// 按界面上的来源挑出要显示的那一份（同 id 只留一条，组织内在前）。
///
/// * 公开那份已经按抓取顺序定好了（CNB 优先，取不到才是 GitHub）；
/// * `Auto` / `Org` 把组织内的条目排在最前面，再补公开的；
/// * `Cnb` / `Github` 只留对应来源的公开条目（组织内那条也不显示）。
pub fn pick(
    source: MarketSource,
    org: &[MarketItem],
    public: &[MarketItem],
    latest_public_host: MarketHost,
) -> Vec<MarketItem> {
    let mut out: Vec<MarketItem> = Vec::new();
    let mut push = |out: &mut Vec<MarketItem>, item: &MarketItem| {
        if !out.iter().any(|seen| seen.id == item.id) {
            out.push(item.clone());
        }
    };
    match source {
        MarketSource::Auto => {
            for item in org {
                push(&mut out, item);
            }
            for item in public {
                push(&mut out, item);
            }
        }
        MarketSource::Org => {
            for item in org {
                push(&mut out, item);
            }
        }
        MarketSource::Cnb => {
            for item in public.iter().filter(|i| i.host == MarketHost::Cnb) {
                push(&mut out, item);
            }
        }
        MarketSource::Github => {
            for item in public.iter().filter(|i| i.host == MarketHost::Github) {
                push(&mut out, item);
            }
        }
    }
    // 自动 / 组织内 下公开那份实际用的是哪个来源（CNB 取不到就是 GitHub）：
    // 卡片徽标要照实写，不能一律写 CNB。
    let _ = latest_public_host;
    out
}

/// 分类清单（去掉空的、重复的，按出现顺序）：界面上那排分类 chip 用它。
pub fn categories(items: &[MarketItem]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let category = item.category.trim();
        if category.is_empty() || out.iter().any(|seen| seen == category) {
            continue;
        }
        out.push(category.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{
        "version": 1,
        "apps": [
            {"id": "db-query", "name": "数据库查询", "kind": "plugin", "category": "数据源",
             "version": "1.2.0", "repo": "wy-ent/db-query", "ref": "v1.2.0"},
            {"id": "weekly-report", "name": "周报导出", "kind": "app", "category": "报表",
             "version": "0.3.0", "repo": "wy-ent/weekly-report", "ref": "v0.3.0"},
            {"id": "", "name": "没有 id 的条目"},
            {"id": "db-query", "name": "重复的 id"}
        ]
    }"#;

    #[test]
    fn parse_index_keeps_valid_items_and_drops_duplicates() {
        let items = parse_index(MarketHost::Cnb, BODY);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "db-query");
        assert_eq!(items[0].kind, AppKind::Plugin);
        assert_eq!(items[0].host, MarketHost::Cnb);
        assert_eq!(items[0].repo_line(), "wy-ent/db-query@v1.2.0");
        assert_eq!(items[1].kind, AppKind::App);
    }

    #[test]
    fn parse_index_tolerates_garbage() {
        assert!(parse_index(MarketHost::Github, "not json").is_empty());
        assert!(parse_index(MarketHost::Github, "{}").is_empty());
    }

    #[test]
    fn auto_puts_org_first_then_public() {
        let org = vec![MarketItem {
            id: "crm-sync".into(),
            host: MarketHost::Org,
            org: "星辰科技".into(),
            ..Default::default()
        }];
        let public = parse_index(MarketHost::Cnb, BODY);
        let picked = pick(MarketSource::Auto, &org, &public, MarketHost::Cnb);
        assert_eq!(picked.len(), 3);
        assert_eq!(picked[0].id, "crm-sync");
        assert_eq!(picked[0].org, "星辰科技");
    }

    #[test]
    fn auto_dedups_same_id_keeping_org() {
        let org = vec![MarketItem {
            id: "db-query".into(),
            host: MarketHost::Org,
            org: "星辰科技".into(),
            ..Default::default()
        }];
        let public = parse_index(MarketHost::Cnb, BODY);
        let picked = pick(MarketSource::Auto, &org, &public, MarketHost::Cnb);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].host, MarketHost::Org);
    }

    #[test]
    fn github_source_hides_org_and_cnb_items() {
        let org = vec![MarketItem {
            id: "crm-sync".into(),
            host: MarketHost::Org,
            ..Default::default()
        }];
        let public = parse_index(MarketHost::Cnb, BODY);
        assert!(pick(MarketSource::Github, &org, &public, MarketHost::Cnb).is_empty());
        assert!(pick(MarketSource::Org, &org, &public, MarketHost::Cnb).len() == 1);
    }

    #[test]
    fn source_round_trips_through_text() {
        for source in [
            MarketSource::Auto,
            MarketSource::Org,
            MarketSource::Cnb,
            MarketSource::Github,
        ] {
            assert_eq!(MarketSource::parse(source.as_str()), source);
        }
        assert_eq!(MarketSource::parse("nonsense"), MarketSource::Auto);
    }

    #[test]
    fn categories_are_unique_and_skip_empty() {
        let items = parse_index(MarketHost::Cnb, BODY);
        assert_eq!(categories(&items), vec!["数据源".to_string(), "报表".to_string()]);
    }
}
