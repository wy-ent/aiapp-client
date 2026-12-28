//! 团队登录模式：组织服务（团队版服务端，`aiapp-client/crates/server`）的接口。
//!
//! 用到的接口都在服务端那边：
//!
//! * `GET  /api/auth/providers`  连通检测（公开接口，能回 `ok` 就说明地址是组织服务）
//! * `POST /api/auth/login`      账号密码换会话 token
//! * `GET  /api/auth/me`         当前登录的账号（`Authorization: Bearer <token>`）
//! * `GET  /api/license`         授权状态（公开接口，登录前后都能看）
//! * `POST /api/auth/logout`     退出登录
//! * `GET  /api/context`         空间列表与当前空间（个人空间 / 组织）
//! * `POST /api/context`         切空间：个人版 ↔ 团队版（换一个带新 `ctx` 的 token）
//! * `GET  /api/market`          团队市场（按当前空间过滤可见的应用）
//!
//! 这里只管发请求与解析响应，不碰界面状态（那是 `crate::app::team_login` 的事）；
//! token 存在凭据库（`crate::core::credentials`），组织地址存在 `prefs.json`
//! 的 `team_org_url`。

use serde_json::{json, Value};

use crate::model::api::http_json;

/// 连通检测：公开接口，不带 token 也能问。
pub const PROBE_PATH: &str = "/api/auth/providers";
pub const LOGIN_PATH: &str = "/api/auth/login";
pub const ME_PATH: &str = "/api/auth/me";
pub const LICENSE_PATH: &str = "/api/license";
pub const LOGOUT_PATH: &str = "/api/auth/logout";
/// 一个账号的多个空间：`GET /api/context` 读，`POST /api/context` 切（团队版 / 个人版）。
pub const CONTEXT_PATH: &str = "/api/context";
/// 团队市场：`GET /api/market`（服务端按当前空间过滤可见的应用）。
pub const MARKET_PATH: &str = "/api/market";

/// 组织地址不合法（不是 http / https）时说的一句人话。
fn check_org_url(org_url: &str) -> Result<String, String> {
    let base = org_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(crate::ui::i18n::tr("没有配置组织地址", "No organization URL configured").to_string());
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err(crate::ui::i18n::tr(
            "组织地址需以 http:// 或 https:// 开头",
            "The organization URL must start with http:// or https://",
        )
        .to_string());
    }
    Ok(base.to_string())
}

/// 一次组织服务调用的失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamError {
    /// 服务端说没登录 / 会话失效（HTTP 401）：本地存着的 token 该丢掉了。
    Unauthorized,
    /// 其他失败：网络不通、超时、5xx、地址不是组织服务、响应解析不了……
    Failed(String),
}

impl TeamError {
    /// 给用户看的一句话。
    pub fn message(&self) -> String {
        match self {
            TeamError::Unauthorized => crate::ui::i18n::tr(
                "登录已失效，请重新登录",
                "Your session has expired, please sign in again",
            )
            .to_string(),
            TeamError::Failed(msg) => msg.clone(),
        }
    }
}

/// 组织服务上的一个账号：登录响应里的 `user`，加上 `/api/auth/me` 的 `ctx`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamUser {
    pub id: String,
    pub name: String,
    /// `admin` / `ops` / `finance` / `support` / `user`（服务端原样给的角色码）。
    pub role: String,
    /// 当前空间：`""` = 个人空间，否则是组织 id。
    pub ctx: String,
}

impl TeamUser {
    /// 角色的显示名。
    pub fn role_label(&self) -> String {
        match self.role.trim() {
            "admin" => crate::ui::i18n::tr("管理员", "Admin").to_string(),
            "ops" => crate::ui::i18n::tr("运营", "Operations").to_string(),
            "finance" => crate::ui::i18n::tr("财务", "Finance").to_string(),
            "support" => crate::ui::i18n::tr("客服", "Support").to_string(),
            "user" => crate::ui::i18n::tr("成员", "Member").to_string(),
            "" => "—".to_string(),
            other => other.to_string(),
        }
    }

    /// 当前空间的显示名：个人空间，或组织 id。
    pub fn space_label(&self) -> String {
        if self.ctx.trim().is_empty() {
            crate::ui::i18n::tr("个人空间", "Personal space").to_string()
        } else {
            self.ctx.trim().to_string()
        }
    }

    /// 头像里的那个字：姓名首字（姓名为空时退回账号 id 的首字）。
    pub fn initial(&self) -> String {
        let name = if self.name.trim().is_empty() {
            self.id.trim()
        } else {
            self.name.trim()
        };
        name.chars().next().map(|c| c.to_string()).unwrap_or_default()
    }

    /// 账号卡片里显示的姓名（服务端没给名字时退回 id）。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            name.to_string()
        } else {
            self.id.trim().to_string()
        }
    }
}

/// 组织服务的授权状态（`GET /api/license` 的 `license`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamLicense {
    /// 授权是否有效（没过期、验签通过）。
    pub valid: bool,
    /// `active` / `expired` / `missing` / `invalid` / `configured`……
    pub state: String,
    /// 剩余天数：服务端按 `(expire_at - now) / 86400` 算好；已过期时是负数。
    pub days_left: i64,
    /// 到期时间（unix 秒；`0` = 没设）。
    pub expire_at: i64,
    pub seats: i64,
    pub company: String,
    pub sku: String,
    /// 到期后只读。
    pub read_only: bool,
    pub features: Vec<String>,
}

impl TeamLicense {
    /// 授权状态的显示名。
    pub fn state_label(&self) -> String {
        if self.valid {
            crate::ui::i18n::tr("有效", "Active").to_string()
        } else if self.state.trim() == "expired" {
            crate::ui::i18n::tr("已到期", "Expired").to_string()
        } else {
            crate::ui::i18n::tr("未生效", "Not active").to_string()
        }
    }

    /// 到期时间那一行：`2026-12-31 · 剩余 128 天`（没设到期时间时是「长期有效」，
    /// 已过期时是「2026-08-10 · 已过期 17 天」）。
    pub fn expiry_label(&self) -> String {
        if self.expire_at <= 0 {
            return crate::ui::i18n::tr("长期有效", "No expiry").to_string();
        }
        let date = format_date(self.expire_at);
        if self.valid {
            crate::trf!("{date} · 剩余 {days} 天", "{date} · {days} days left", days = self.days_left.max(0))
        } else if self.state.trim() == "expired" {
            crate::trf!(
                "{date} · 已过期 {days} 天",
                "{date} · expired {days} days ago",
                days = (-self.days_left).max(0)
            )
        } else {
            date
        }
    }

    /// 已启用功能那一行（没有时是 `—`）。
    pub fn features_label(&self) -> String {
        if self.features.is_empty() {
            "—".to_string()
        } else {
            self.features.join(" · ")
        }
    }
}

/// 一个账号能切的空间：个人空间（`id` 为空）+ 加入过的组织。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamOrg {
    pub id: String,
    pub name: String,
    /// 在这个组织里的角色（`owner` / `admin` / `member`）。
    pub role: String,
}

impl TeamOrg {
    /// 组织名（服务端没给名字时退回 id）。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            self.id.trim().to_string()
        } else {
            name.to_string()
        }
    }
}

/// `GET /api/context`：当前账号的空间列表与当前所在的空间。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TeamContext {
    /// 当前空间：`""` = 个人空间，否则是组织 id。
    pub active: String,
    pub orgs: Vec<TeamOrg>,
}

impl TeamContext {
    /// 当前空间的那个组织（个人空间 / 组织已经被移出时是 `None`）。
    pub fn active_org(&self) -> Option<&TeamOrg> {
        let active = self.active.trim();
        if active.is_empty() {
            return None;
        }
        self.orgs.iter().find(|org| org.id == active)
    }

    /// 当前空间的显示名：组织名，个人空间是「个人空间」。
    pub fn active_name(&self) -> Option<String> {
        self.active_org().map(TeamOrg::display_name)
    }
}

/// 团队市场里的一个应用（`GET /api/market` 的 `apps[]` 里用得到的字段）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamMarketApp {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// 发布者账号 id（`official` = 官方示例）。
    pub owner: String,
    /// `private` / `org` / `public`。
    pub share: String,
    pub status: String,
    pub launches: u64,
    /// 共享给哪个组织（`""` = 个人空间）。
    pub org: String,
}

impl TeamMarketApp {
    /// 共享范围那一枚标签的文案（组织共享 / 公开 / 仅自己）。
    pub fn share_label(&self) -> String {
        match self.share.trim() {
            "org" => crate::ui::i18n::tr("组织共享", "Shared in org").to_string(),
            "public" => crate::ui::i18n::tr("公开", "Public").to_string(),
            _ => crate::ui::i18n::tr("仅自己", "Only me").to_string(),
        }
    }
}

/// 服务端的一句话错误（`{ "ok": false, "error": "..." }`）或兜底的状态码。
fn error_text(status: u16, value: &Value) -> String {
    value
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {status}"))
}

/// 发一次组织服务请求，返回解析好的 JSON 正文。
fn call(
    method: &str,
    org_url: &str,
    path: &str,
    bearer: &str,
    body: Option<&str>,
    timeout_secs: u64,
) -> Result<Value, TeamError> {
    let base = check_org_url(org_url).map_err(TeamError::Failed)?;
    let url = format!("{base}{path}");
    let (status, text) =
        http_json(method, &url, bearer, body, timeout_secs).map_err(TeamError::Failed)?;
    if status == 401 {
        return Err(TeamError::Unauthorized);
    }
    let value: Value = serde_json::from_str(&text).map_err(|_| {
        TeamError::Failed(crate::trf!(
            "组织服务返回了无法解析的响应（HTTP {status}）",
            "The organization service returned an unreadable response (HTTP {status})"
        ))
    })?;
    if !(200..300).contains(&status) {
        return Err(TeamError::Failed(error_text(status, &value)));
    }
    Ok(value)
}

/// 从 `user` 对象里读一个账号：登录响应（顶层 `user`）与 `/api/auth/me`
/// （顶层 `user` + `ctx`）共用。
fn parse_user(root: &Value) -> Result<TeamUser, String> {
    let user = root
        .get("user")
        .ok_or_else(|| crate::ui::i18n::tr("组织服务的响应里没有账号信息", "The organization service returned no account info").to_string())?;
    let id = user.get("id").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let name = user.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if id.is_empty() && name.is_empty() {
        return Err(crate::ui::i18n::tr("组织服务的响应里没有账号信息", "The organization service returned no account info").to_string());
    }
    Ok(TeamUser {
        id,
        name,
        role: user.get("role").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
        ctx: root.get("ctx").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
    })
}

/// 解析 `GET /api/license` 的响应。
fn parse_license(root: &Value) -> Result<TeamLicense, String> {
    let license = root
        .get("license")
        .ok_or_else(|| crate::ui::i18n::tr("组织服务的响应里没有授权信息", "The organization service returned no license info").to_string())?;
    Ok(TeamLicense {
        valid: license.get("valid").and_then(Value::as_bool).unwrap_or(false),
        state: license.get("state").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
        days_left: license.get("days_left").and_then(Value::as_i64).unwrap_or(0),
        expire_at: license.get("expire_at").and_then(Value::as_i64).unwrap_or(0),
        seats: license.get("seats").and_then(Value::as_i64).unwrap_or(0),
        company: license.get("company").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
        sku: license.get("sku").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
        read_only: license.get("read_only").and_then(Value::as_bool).unwrap_or(false),
        features: license
            .get("features")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// 启动时的连通检测：`GET /api/auth/providers` 能正常回包就说明这个地址是组织服务。
pub fn probe(org_url: &str) -> Result<(), String> {
    call("GET", org_url, PROBE_PATH, "", None, 8)
        .map(|_| ())
        .map_err(|err| err.message())
}

/// 账号密码登录：成功时返回 `(会话 token, 账号)`。
pub fn login(org_url: &str, username: &str, password: &str) -> Result<(String, TeamUser), String> {
    let username = username.trim();
    if username.is_empty() {
        return Err(crate::ui::i18n::tr("请输入账号", "Please enter your account").to_string());
    }
    if password.is_empty() {
        return Err(crate::ui::i18n::tr("请输入密码", "Please enter your password").to_string());
    }
    let body = json!({ "username": username, "password": password }).to_string();
    let value = call("POST", org_url, LOGIN_PATH, "", Some(&body), 15).map_err(|err| err.message())?;
    let token = value
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if token.is_empty() {
        return Err(crate::ui::i18n::tr(
            "组织服务没有返回登录凭据",
            "The organization service returned no session token",
        )
        .to_string());
    }
    let user = parse_user(&value)?;
    Ok((token, user))
}

/// 用存着的 token 问一次「我是谁」：`401` 说明会话已经失效。
pub fn me(org_url: &str, token: &str) -> Result<TeamUser, TeamError> {
    let value = call("GET", org_url, ME_PATH, token, None, 10)?;
    parse_user(&value).map_err(TeamError::Failed)
}

/// 组织服务的授权状态（公开接口，没登录也能读）。
pub fn license(org_url: &str) -> Result<TeamLicense, TeamError> {
    let value = call("GET", org_url, LICENSE_PATH, "", None, 10)?;
    parse_license(&value).map_err(TeamError::Failed)
}

/// 通知服务端退出登录。token 是自包含的 JWT，服务端只是清 cookie：这一步失败
/// 不挡本地退出（调用方照样删掉凭据库里的 token）。
pub fn logout(org_url: &str, token: &str) -> Result<(), TeamError> {
    call("POST", org_url, LOGOUT_PATH, token, None, 8).map(|_| ())
}

/// 当前账号的空间列表与当前所在的空间（`GET /api/context`）。
pub fn context(org_url: &str, token: &str) -> Result<TeamContext, TeamError> {
    let value = call("GET", org_url, CONTEXT_PATH, token, None, 10)?;
    parse_context(&value).map_err(TeamError::Failed)
}

/// 切换空间（`POST /api/context`）：`org` 传 `""` 回个人空间，否则是组织 id。
///
/// 服务端会把新空间写进新签发的 token，所以切换成功后本机要存下新 token。
/// 返回 `(新 token, 切换后的空间列表)`。
pub fn switch_context(
    org_url: &str,
    token: &str,
    org: &str,
) -> Result<(String, TeamContext), TeamError> {
    let body = json!({ "org": org.trim() }).to_string();
    let value = call("POST", org_url, CONTEXT_PATH, token, Some(&body), 15)?;
    let new_token = value
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if new_token.is_empty() {
        return Err(TeamError::Failed(crate::ui::i18n::tr(
            "组织服务没有返回新的登录凭据",
            "The organization service returned no new session token",
        )
        .to_string()));
    }
    let ctx = parse_context(&value).map_err(TeamError::Failed)?;
    Ok((new_token, ctx))
}

/// 团队市场（`GET /api/market`）：服务端已经按当前空间过滤过可见性。
pub fn market(org_url: &str, token: &str) -> Result<Vec<TeamMarketApp>, TeamError> {
    let value = call("GET", org_url, MARKET_PATH, token, None, 15)?;
    Ok(parse_market(&value))
}

/// 解析 `GET /api/context`（`POST` 的响应也带 `active` / `orgs`）。
fn parse_context(root: &Value) -> Result<TeamContext, String> {
    let active = root
        .get("active")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let orgs = root
        .get("orgs")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
                    if id.is_empty() {
                        return None;
                    }
                    Some(TeamOrg {
                        id,
                        name: item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string(),
                        role: item
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(TeamContext { active, orgs })
}

/// 解析 `GET /api/market`：没有 `apps` 时给空列表（没上架应用的新组织就是这样）。
fn parse_market(root: &Value) -> Vec<TeamMarketApp> {
    let Some(apps) = root.get("apps").and_then(Value::as_array) else {
        return Vec::new();
    };
    apps.iter()
        .filter_map(|app| {
            let text = |key: &str| {
                app.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let id = text("id");
            let name = text("name");
            if id.is_empty() || name.is_empty() {
                return None;
            }
            Some(TeamMarketApp {
                id,
                name,
                description: text("description"),
                version: text("version"),
                owner: text("owner"),
                share: text("share"),
                status: text("status"),
                launches: app.get("launches").and_then(Value::as_u64).unwrap_or(0),
                org: text("org"),
            })
        })
        .collect()
}

/// unix 秒 → `YYYY-MM-DD`（UTC）。用服务端给的时间戳直接算，不引日期库。
/// `unix_secs <= 0` 时返回空串。
pub fn format_date(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return String::new();
    }
    let days = unix_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// 1970-01-01 起的天数 → `(年, 月, 日)`（Howard Hinnant 的 civil_from_days）。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn org_url_must_be_http() {
        assert!(check_org_url("team.acme-ai.cn").is_err());
        assert_eq!(
            check_org_url(" https://team.acme-ai.cn/ ").unwrap(),
            "https://team.acme-ai.cn"
        );
        assert!(check_org_url("   ").is_err());
    }

    #[test]
    fn parses_login_and_me_responses() {
        let login = json!({ "ok": true, "user": { "id": "u_7", "name": "陈晓", "role": "admin" } });
        let user = parse_user(&login).unwrap();
        assert_eq!(user.id, "u_7");
        assert_eq!(user.display_name(), "陈晓");
        assert_eq!(user.role_label(), "管理员");
        // 登录响应没有 ctx：落到个人空间。
        assert_eq!(user.space_label(), "个人空间");
        assert_eq!(user.initial(), "陈");

        let me = json!({ "ok": true, "user": { "id": "u_7", "name": "陈晓", "role": "user" }, "ctx": "org_acme" });
        let user = parse_user(&me).unwrap();
        assert_eq!(user.space_label(), "org_acme");
        assert_eq!(user.role_label(), "成员");

        // 没有 user 对象 / 空账号：报错而不是给一个空账号。
        assert!(parse_user(&json!({ "ok": true })).is_err());
        assert!(parse_user(&json!({ "ok": true, "user": {} })).is_err());
    }

    #[test]
    fn parses_license_response_and_labels() {
        let expiry = 1_798_675_200; // 2026-12-31T00:00:00Z
        let root = json!({
            "ok": true,
            "enforced": true,
            "license": {
                "valid": true,
                "reason": "ok",
                "state": "active",
                "days_left": 128,
                "read_only": false,
                "company": "Acme",
                "sku": "team",
                "seats": 5,
                "expire_at": expiry,
                "features": ["team_market", "cloud_apps", "shared_data"]
            }
        });
        let license = parse_license(&root).unwrap();
        assert!(license.valid);
        assert_eq!(license.seats, 5);
        assert_eq!(license.state_label(), "有效");
        assert_eq!(license.expiry_label(), "2026-12-31 · 剩余 128 天");
        assert_eq!(license.features_label(), "team_market · cloud_apps · shared_data");

        let expired = json!({
            "license": { "valid": false, "state": "expired", "days_left": -17, "expire_at": expiry }
        });
        let license = parse_license(&expired).unwrap();
        assert_eq!(license.state_label(), "已到期");
        assert_eq!(license.expiry_label(), "2026-12-31 · 已过期 17 天");
        assert_eq!(license.features_label(), "—");

        // 没设到期时间：长期有效。
        let forever = json!({ "license": { "valid": true, "state": "active" } });
        assert_eq!(parse_license(&forever).unwrap().expiry_label(), "长期有效");

        assert!(parse_license(&json!({ "ok": true })).is_err());
    }

    #[test]
    fn parses_context_response_with_active_org() {
        let root = json!({
            "ok": true,
            "active": "org_acme",
            "orgs": [
                { "id": "org_acme", "name": "acme-ai", "role": "owner" },
                { "id": "org_2", "name": "", "role": "member" }
            ]
        });
        let ctx = parse_context(&root).unwrap();
        assert_eq!(ctx.active, "org_acme");
        assert_eq!(ctx.orgs.len(), 2);
        assert_eq!(ctx.active_name().as_deref(), Some("acme-ai"));
        // 没给名字的组织退回 id。
        assert_eq!(ctx.orgs[1].display_name(), "org_2");

        // 个人空间：没有 active 组织。
        let personal = parse_context(&json!({ "ok": true, "active": "", "orgs": [] })).unwrap();
        assert!(personal.active_org().is_none());
        assert!(personal.active_name().is_none());

        // 已经是 active 的组织被移出了：不给名字，不报错。
        let removed = parse_context(&json!({ "ok": true, "active": "org_gone", "orgs": [] })).unwrap();
        assert!(removed.active_name().is_none());
    }

    #[test]
    fn parses_market_response_and_share_labels() {
        let root = json!({
            "apps": [
                {
                    "id": "app_1", "name": "客户跟进表", "description": "销售线索与回访记录",
                    "version": "1.4.0", "owner": "u_7", "share": "org", "status": "published",
                    "launches": 132, "org": "org_acme"
                },
                // 缺 id 的条目直接丢掉，不产生一个空应用。
                { "name": "坏条目" },
                { "id": "app_2", "name": "报销单", "share": "public", "owner": "official" }
            ]
        });
        let apps = parse_market(&root);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "客户跟进表");
        assert_eq!(apps[0].launches, 132);
        assert_eq!(apps[0].share_label(), "组织共享");
        assert_eq!(apps[1].share_label(), "公开");
        assert_eq!(apps[1].version, "");
        assert_eq!(apps[1].share_label(), "公开");

        // 没上架应用：空列表，不是错误。
        assert!(parse_market(&json!({ "ok": true })).is_empty());
    }

    #[test]
    fn formats_dates_without_a_date_library() {
        assert_eq!(format_date(0), "");
        assert_eq!(format_date(-5), "");
        assert_eq!(format_date(1_767_225_600), "2026-01-01");
        assert_eq!(format_date(1_798_675_200), "2026-12-31");
        assert_eq!(format_date(1_709_164_800), "2024-02-29");
    }
}
