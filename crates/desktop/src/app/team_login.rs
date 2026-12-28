//! 团队登录模式：组织服务连通检测、登录 / 退出与账号授权状态。
//!
//! 组织地址写在 `prefs.json` 的 `team_org_url`（[`Prefs::team_org_url_effective`]）：
//! 没配就停在个人版，界面上不出现任何登录入口；配了就在启动时探一次连通性
//! （`GET /api/auth/providers`），通了才显示登录入口。登录成功后凭据库里存着会话
//! token（`core::credentials`），账号与授权信息来自 `/api/auth/me` 与 `/api/license`。
//!
//! 接口调用与响应解析见 [`crate::core::team`]；界面见 `crate::views::team`。
//!
//! [`Prefs::team_org_url_effective`]: crate::core::prefs::Prefs::team_org_url_effective

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::shell::set_input;
use super::state::{App, Modal};
use crate::core::credentials;
use crate::core::team::{
    self, TeamContext, TeamError, TeamLicense, TeamMarketApp, TeamUser,
};

/// 代码页设置里「团队版」那一项的导航下标（`views::settings::render` 的
/// `settings_selected`）；AI 页的设置走 `NormalSettingsTab::Team`。
pub(crate) const SETTINGS_TEAM: usize = 12;

/// 组织服务的连通状态（也是界面上「团队版」那一页的状态机）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TeamReach {
    /// 设置配置文件里没配组织地址 → 个人版，界面上不出现任何登录入口。
    Unconfigured,
    /// 正在检测（启动时 / 点「重新检测」）。
    Probing,
    /// 连上了：地址是组织服务，可以登录。
    Reachable,
    /// 连不上：地址不通 / 超时 / 不是组织服务（里面是给用户看的原因）。
    Unreachable(String),
}

/// 团队登录模式的界面状态（只活在内存里，下次启动重新探测与恢复会话）。
#[derive(Clone, Debug)]
pub(crate) struct TeamLoginState {
    pub reach: TeamReach,
    /// 登录中的账号（`/api/auth/me`）；`None` = 未登录。
    pub user: Option<TeamUser>,
    /// 组织服务的授权状态（`/api/license`，公开接口）；拿不到时是 `None`。
    pub license: Option<TeamLicense>,
    /// 正在登录 / 退出：按钮禁用，弹窗按钮显示「登录中…」。
    pub busy: bool,
    /// 登录弹窗里的错误（账号或密码错误、网络不通……）。
    pub login_error: Option<String>,
    /// 卡片上的一次性提示（会话失效、退出失败……）。
    pub notice: Option<String>,
    /// 探测 / 登录的序号：结果回来时对不上就丢掉（期间又点了一次 / 换了地址）。
    pub(super) seq: u64,
    /// 这个账号能切的空间（`/api/context`）；没登录 / 取不到时是 `None`。
    pub context: Option<TeamContext>,
    /// 团队市场（当前空间可见的应用）与它的同步状态。
    pub market: TeamMarket,
    /// 正在切空间（个人版 ↔ 团队版）：顶栏的切换器显示「切换中…」，不能重复点。
    pub switching: bool,
    /// 切换空间失败的原因（切完停在原来的版本，把原因说清楚）。
    pub switch_error: Option<String>,
    /// 同步团队市场的序号：切空间后上一次的结果回来要丢掉。
    pub(super) market_seq: u64,
}

/// 团队市场的一次同步状态。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum MarketSync {
    /// 还没同步过（刚登录 / 刚切到团队版）。
    #[default]
    Idle,
    /// 正在同步（首次进入、点「同步」）。
    Loading,
    /// 最近一次同步成功；下面 `apps` 是它的结果。
    Ready,
    /// 最近一次同步失败（原因给用户看），`apps` 里还是上次成功的结果。
    Failed(String),
}

/// 团队市场：同步状态 + 最近一次成功同步的结果。
#[derive(Clone, Debug, Default)]
pub(crate) struct TeamMarket {
    pub sync: MarketSync,
    /// 最近一次成功同步拿到的应用（当前空间可见的那些）。
    pub apps: Vec<TeamMarketApp>,
    /// 最近一次成功同步的时间（unix 毫秒）；没同步过是 `None`。
    pub synced_at: Option<u64>,
}

impl TeamMarket {
    /// 清掉（切空间 / 退出登录后：上一个空间的应用不能再显示）。
    fn clear(&mut self) {
        self.sync = MarketSync::Idle;
        self.apps.clear();
        self.synced_at = None;
    }
}

impl TeamLoginState {
    pub(crate) fn new() -> Self {
        Self {
            reach: TeamReach::Unconfigured,
            user: None,
            license: None,
            busy: false,
            login_error: None,
            notice: None,
            seq: 0,
            context: None,
            market: TeamMarket::default(),
            switching: false,
            switch_error: None,
            market_seq: 0,
        }
    }

    /// 已登录（有账号）。
    pub(crate) fn signed_in(&self) -> bool {
        self.user.is_some()
    }

    /// 组织服务连上了、还没登录：显示「登录」入口。
    pub(crate) fn can_login(&self) -> bool {
        self.reach == TeamReach::Reachable && self.user.is_none()
    }

    /// 当前账号所在的非个人空间（`ctx` 为空 = 个人空间）。
    pub(crate) fn team_space(&self) -> Option<&str> {
        let ctx = self.user.as_ref()?.ctx.trim();
        (!ctx.is_empty()).then_some(ctx)
    }

    /// 现在是不是团队版（已登录 + 当前空间是组织）。
    pub(crate) fn in_team_space(&self) -> bool {
        self.team_space().is_some()
    }

    /// 对话列表里项目名后面那枚团队 tag 的名字：团队版下是组织名，个人版 / 未登录是 `None`。
    pub(crate) fn team_tag(&self) -> Option<String> {
        let space = self.team_space()?;
        // 空间列表还没取回来（或这个组织被移出了）：退回 ctx 本身，别显示成空白。
        Some(
            self.context
                .as_ref()
                .and_then(TeamContext::active_name)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| space.to_string()),
        )
    }

    /// 当前登录账号的 id（显示范围的过滤要用）。
    pub(crate) fn viewer_id(&self) -> &str {
        self.user.as_ref().map(|user| user.id.as_str()).unwrap_or("")
    }
}

/// 一次连通检测的结果（后台线程算好，回主线程写入状态）。
struct ProbeResult {
    reach: TeamReach,
    user: Option<TeamUser>,
    license: Option<TeamLicense>,
    /// 空间列表（拿到账号之后才问得到）。
    context: Option<TeamContext>,
    /// 存着的 token 被服务端拒了（401）：本机那个凭据已经删掉，提示重新登录。
    session_expired: bool,
}

/// 一次登录的结果。
struct LoginResult {
    user: TeamUser,
    license: Option<TeamLicense>,
    context: Option<TeamContext>,
}

/// 一次切空间的结果。
struct SwitchResult {
    token: String,
    context: TeamContext,
}

impl App {
    /// 启动时调用：读 `prefs.json` 里的组织地址，没配就停在个人版；配了就探连通性。
    pub(crate) fn start_team_login(&mut self, cx: &mut Context<Self>) {
        self.team_login = TeamLoginState::new();
        if self.prefs.team_org_url_effective().is_none() {
            return;
        }
        self.probe_team_org(cx);
    }

    /// 检测组织服务连通性（启动时 / 设置里点「重新检测」）：通了之后顺手恢复会话
    /// （存着 token 就问一次 `/api/auth/me`）并读一次授权信息；连不上就退回个人版
    /// 的显示（设置里能看到原因与重试入口）。
    pub(crate) fn probe_team_org(&mut self, cx: &mut Context<Self>) {
        let Some(org) = self.prefs.team_org_url_effective() else {
            self.team_login.reach = TeamReach::Unconfigured;
            cx.notify();
            return;
        };
        if self.team_login.reach == TeamReach::Probing {
            return;
        }
        self.team_login.seq = self.team_login.seq.wrapping_add(1);
        let seq = self.team_login.seq;
        self.team_login.reach = TeamReach::Probing;
        self.team_login.notice = None;
        let task = cx.background_spawn(async move { probe_blocking(&org) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.team_login.seq != seq {
                    return;
                }
                this.team_login.reach = result.reach;
                this.team_login.license = result.license;
                let space_changed = this
                    .team_login
                    .user
                    .as_ref()
                    .map(|user| user.ctx.clone())
                    != result.user.as_ref().map(|user| user.ctx.clone());
                this.team_login.user = result.user;
                this.team_login.context = result.context;
                // 换了空间（或退出 / 重新登录）：上一个空间的团队市场作废，下次进市场重新同步。
                if space_changed {
                    this.team_login.market.clear();
                }
                if result.session_expired {
                    this.team_login.notice = Some(
                        crate::ui::i18n::tr(
                            "登录已失效，请重新登录",
                            "Your session has expired, please sign in again",
                        )
                        .to_string(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 切空间：`target` 为空串回个人版（个人空间），否则是组织 id（团队版）。
    ///
    /// 服务端会按新空间重新签发 token，本机存下新的那个；切换失败停在原来的版本，
    /// 把原因写在设置卡片上（`switch_error`）。
    pub(crate) fn switch_team_space(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.team_login.switching || self.team_login.busy {
            return;
        }
        let Some(org) = self.prefs.team_org_url_effective() else {
            return;
        };
        let Some(token) = credentials::read_team_token() else {
            return;
        };
        let target = target.trim().to_string();
        // 已经在那个空间了：什么都不用做。
        if self.team_login.team_space().unwrap_or("") == target {
            return;
        }
        self.team_login.switching = true;
        self.team_login.switch_error = None;
        let task_org = org.clone();
        let task_target = target.clone();
        let task = cx.background_spawn(async move {
            switch_blocking(&task_org, &token, &task_target)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.team_login.switching = false;
                match result {
                    Ok(switched) => {
                        // 存下新 token（它带着新空间的 `ctx`）；写失败就退回原样。
                        if let Err(err) = credentials::write_team_token(&switched.token) {
                            this.team_login.switch_error = Some(crate::trf!(
                                "切换失败：{reason}",
                                "Switch failed: {reason}",
                                reason = err
                            ));
                            cx.notify();
                            return;
                        }
                        if let Some(user) = this.team_login.user.as_mut() {
                            user.ctx = switched.context.active.clone();
                        }
                        this.team_login.context = Some(switched.context);
                        this.team_login.switch_error = None;
                        // 换了空间：团队市场按新空间重新同步。
                        this.team_login.market.clear();
                        if this.team_login.in_team_space() {
                            this.sync_team_market(cx);
                        }
                    }
                    Err(TeamError::Unauthorized) => {
                        let _ = credentials::delete_team_token();
                        this.team_login.user = None;
                        this.team_login.context = None;
                        this.team_login.market.clear();
                        this.team_login.notice = Some(
                            crate::ui::i18n::tr(
                                "登录已失效，请重新登录",
                                "Your session has expired, please sign in again",
                            )
                            .to_string(),
                        );
                    }
                    Err(err) => {
                        this.team_login.switch_error = Some(crate::trf!(
                            "切换失败：{reason}",
                            "Switch failed: {reason}",
                            reason = err.message()
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 同步团队市场（`GET /api/market`）：进「团队市场」标签页时自动同步一次，
    /// 标签页上的「同步」按钮也走这里。只在团队版（当前空间是组织）里有意义。
    pub(crate) fn sync_team_market(&mut self, cx: &mut Context<Self>) {
        if !self.team_login.in_team_space() || self.team_login.market.sync == MarketSync::Loading {
            return;
        }
        let Some(org) = self.prefs.team_org_url_effective() else {
            return;
        };
        let Some(token) = credentials::read_team_token() else {
            return;
        };
        self.team_login.market_seq = self.team_login.market_seq.wrapping_add(1);
        let seq = self.team_login.market_seq;
        self.team_login.market.sync = MarketSync::Loading;
        let task = cx.background_spawn(async move { team::market(&org, &token) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.team_login.market_seq != seq {
                    return;
                }
                match result {
                    Ok(apps) => {
                        this.team_login.market.apps = apps;
                        this.team_login.market.sync = MarketSync::Ready;
                        this.team_login.market.synced_at = Some(crate::chat::now_ms());
                    }
                    // 会话失效：列表按未登录处理，别再显示上一个空间的应用。
                    Err(TeamError::Unauthorized) => {
                        let _ = credentials::delete_team_token();
                        this.team_login.user = None;
                        this.team_login.context = None;
                        this.team_login.market.clear();
                        this.team_login.notice = Some(
                            crate::ui::i18n::tr(
                                "登录已失效，请重新登录",
                                "Your session has expired, please sign in again",
                            )
                            .to_string(),
                        );
                    }
                    // 其他失败：保留上次同步的结果（界面上灰显），把原因写在红条上。
                    Err(err) => {
                        this.team_login.market.sync = MarketSync::Failed(err.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 打开登录弹窗（顶栏的「登录」与设置里的「登录团队版」都走这里）。
    pub(crate) fn open_team_login_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.team_login.can_login() || self.team_login.busy {
            return;
        }
        self.team_login.login_error = None;
        set_input(&self.team_login_user, "", window, cx);
        set_input(&self.team_login_password, "", window, cx);
        self.modal = Modal::TeamLogin;
        self.team_login_user
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 收起登录弹窗（取消 / Esc；登录进行中不收，等结果回来自己关）。
    pub(crate) fn cancel_team_login(&mut self, cx: &mut Context<Self>) {
        if self.team_login.busy {
            return;
        }
        if self.modal == Modal::TeamLogin {
            self.modal = Modal::None;
        }
        self.team_login.login_error = None;
        cx.notify();
    }

    /// 提交登录表单：账号密码换 token → 存凭据库 → 读账号与授权信息。
    pub(crate) fn submit_team_login(&mut self, cx: &mut Context<Self>) {
        if self.team_login.busy || self.modal != Modal::TeamLogin {
            return;
        }
        let Some(org) = self.prefs.team_org_url_effective() else {
            return;
        };
        let username = self.team_login_user.read(cx).value().to_string();
        let password = self.team_login_password.read(cx).value().to_string();
        if username.trim().is_empty() {
            self.team_login.login_error =
                Some(crate::ui::i18n::tr("请输入账号", "Please enter your account").to_string());
            cx.notify();
            return;
        }
        if password.is_empty() {
            self.team_login.login_error =
                Some(crate::ui::i18n::tr("请输入密码", "Please enter your password").to_string());
            cx.notify();
            return;
        }
        self.team_login.busy = true;
        self.team_login.login_error = None;
        let task = cx.background_spawn(async move { login_blocking(&org, &username, &password) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.team_login.busy = false;
                match result {
                    Ok(login) => {
                        this.team_login.user = Some(login.user);
                        this.team_login.license = login.license;
                        this.team_login.context = login.context;
                        this.team_login.switch_error = None;
                        this.team_login.market.clear();
                        this.team_login.login_error = None;
                        this.team_login.notice = None;
                        if this.modal == Modal::TeamLogin {
                            this.modal = Modal::None;
                        }
                    }
                    // 登录失败：弹窗留着，把原因写在表单下面，改一下就能再试。
                    Err(err) => {
                        this.team_login.login_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 点「退出登录」：先弹确认框。
    pub(crate) fn open_team_logout_confirm(&mut self, cx: &mut Context<Self>) {
        if !self.team_login.signed_in() || self.team_login.busy {
            return;
        }
        self.modal = Modal::TeamLogoutConfirm;
        cx.notify();
    }

    /// 收起退出确认框（取消 / Esc）。
    pub(crate) fn cancel_team_logout(&mut self, cx: &mut Context<Self>) {
        if self.team_login.busy {
            return;
        }
        if self.modal == Modal::TeamLogoutConfirm {
            self.modal = Modal::None;
        }
        cx.notify();
    }

    /// 确认退出登录：通知服务端（best-effort）+ 删掉本机凭据库里的 token。
    ///
    /// 组织地址与授权信息留着——退出的是账号，不是团队登录模式：组织服务还连得上时
    /// 界面上仍然有「登录」入口。
    pub(crate) fn confirm_team_logout(&mut self, cx: &mut Context<Self>) {
        if self.team_login.busy {
            return;
        }
        let Some(org) = self.prefs.team_org_url_effective() else {
            return;
        };
        self.team_login.busy = true;
        self.team_login.notice = None;
        let task = cx.background_spawn(async move { logout_blocking(&org) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.team_login.busy = false;
                match result {
                    Ok(()) => {
                        this.team_login.user = None;
                        this.team_login.context = None;
                        this.team_login.market.clear();
                        this.team_login.switch_error = None;
                        this.team_login.login_error = None;
                        if this.modal == Modal::TeamLogoutConfirm {
                            this.modal = Modal::None;
                        }
                    }
                    // 本机凭据删不掉：账号还留着，把原因写在卡片上（退出登录可以再点）。
                    Err(err) => {
                        this.team_login.notice = Some(crate::trf!(
                            "退出登录失败：{err}",
                            "Sign-out failed: {err}"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// 连通检测 + 会话恢复（跑在后台线程上：读凭据库、发请求都可能慢）。
fn probe_blocking(org: &str) -> ProbeResult {
    if let Err(err) = team::probe(org) {
        return ProbeResult {
            reach: TeamReach::Unreachable(err),
            user: None,
            license: None,
            context: None,
            session_expired: false,
        };
    }
    // 授权信息是公开接口：登录前后都读一次（未登录时也能看到授权状态）。
    let license = team::license(org).ok();
    let mut session_expired = false;
    let mut user = None;
    let mut context = None;
    if let Some(token) = credentials::read_team_token() {
        match team::me(org, &token) {
            Ok(found) => {
                context = team::context(org, &token).ok();
                user = Some(found);
            }
            // 会话失效：本机那个 token 没用了，丢掉它，界面回到未登录态。
            Err(TeamError::Unauthorized) => {
                let _ = credentials::delete_team_token();
                session_expired = true;
            }
            // 其他失败（网络抖动 / 5xx）：token 留着，界面按未登录显示，下次启动再恢复。
            Err(_) => {}
        }
    }
    ProbeResult {
        reach: TeamReach::Reachable,
        user,
        license,
        context,
        session_expired,
    }
}

/// 登录：账号密码换 token → 存凭据库 → 读一次账号、授权与空间列表。
fn login_blocking(org: &str, username: &str, password: &str) -> Result<LoginResult, String> {
    let (token, login_user) = team::login(org, username, password)?;
    credentials::write_team_token(&token)?;
    // `/api/auth/me` 比登录响应多一个 `ctx`（当前空间）；它偶尔失败时退回登录响应
    // 里的账号——token 已经存下了，登录本身是成功的。
    let user = team::me(org, &token).unwrap_or(login_user);
    let license = team::license(org).ok();
    let context = team::context(org, &token).ok();
    Ok(LoginResult {
        user,
        license,
        context,
    })
}

/// 切空间：`org` 传 `""` 回个人空间。成功时换下来的新 token 由调用方写进凭据库。
fn switch_blocking(org: &str, token: &str, target: &str) -> Result<SwitchResult, TeamError> {
    let (token, context) = team::switch_context(org, token, target)?;
    Ok(SwitchResult { token, context })
}

/// 退出登录：通知服务端（失败不影响本地退出）+ 删掉本机凭据库里的 token。
fn logout_blocking(org: &str) -> Result<(), String> {
    if let Some(token) = credentials::read_team_token() {
        let _ = team::logout(org, &token);
    }
    credentials::delete_team_token()
}
