//! 状态定义：`App` 结构体及其配套的枚举、结构体与常量。
//!
//! 这里是整个桌面端的状态模型 —— 界面路由（`Screen` / `DevTab`…）、
//! 会话与回合的运行时状态、工作区 / Git / 远程的状态快照。所有动作实现都在同级的
//! 其他子模块里，每个子模块各写自己的 `impl App` 块。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::input::{EditorState, InputState, TextareaState};
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, ChatStore, Conversation};
pub(crate) use crate::chat::{
    AiMessage, ChatMode, PatchItem, PermissionMode, RequirementConfirmation, RiskSpan, Role,
    ToolKind, ToolTrace,
};
use crate::workspace::git::{self, DiffStats, GitCommit, GitStatus};
use crate::core::prefs::{
    self, AuthMethod, HostConfig, LaunchOptions, ModelConfig, Prefs, ThemeMode, UiMode,
};
use crate::preview::{self, BrowserPanel};
use crate::remote::ssh::{self, ForwardProcess, RemoteEntry, TestReport};
use crate::run::RunTarget;
use crate::workspace::target::{RemoteTarget, WorkspaceTarget};
use crate::workspace::{self, TreeNode};
use super::run::RunHandle;
use super::team_login::TeamLoginState;
use super::turn::{LiveView, RetryState};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Screen {
    ModeSelect,
    Normal,
    Developer,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Modal {
    None,
    ConfirmDeveloper,
    /// 团队版登录弹窗（账号 / 密码）。
    TeamLogin,
    /// 退出团队版登录的确认弹窗。
    TeamLogoutConfirm,
}

/// 切换模式 / 页面时的一次过渡（旧页面退场 + 新页面进场，中间一张模式徽标卡）：
/// 点下去那一刻种下，遮罩按 `started` 算出的进度播，[`crate::app::App::VIEW_TRANSITION_MS`]
/// 毫秒后自己消失。
///
/// 切到哪一页不在这里定了算：`pending` 里记着这次切换的目标，旧页面退场播完
/// （[`crate::views::mode_switch::SWAP_AT`]）才真正落定，见
/// [`crate::app::App::flush_view_transition`]。
#[derive(Clone, Debug)]
pub(crate) struct ViewTransition {
    pub icon: gpui_kit::assets::IconName,
    pub title: String,
    pub detail: String,
    pub started: Instant,
    /// 切回上一页（代码页 → AI 页）时扫光反向：从左往右去，回来是从右往左。
    pub reverse: bool,
    /// 还没落定的那次切换；`None` = 已经切过去了，现在播的是新页面进场。
    pub pending: Option<UiMode>,
}

/// 建群弹窗的草稿：把哪些员工拉进一个群聊。弹窗关掉（创建 / 取消）就丢。
#[derive(Clone, Debug)]
pub(crate) struct TeamGroupDraft {
    /// 群聊建在哪个项目里（项目路径）。
    pub project_path: String,
    /// 已勾选的员工 id。
    pub selected: Vec<String>,
}

/// 添加 / 编辑员工的弹窗草稿。`member_id` 是 `None` 表示新增一位员工，`Some`
/// 表示改这个项目里已有的那位（姓名 / 角色 / 职责）。输入框的内容放在
/// `App::team_member_*_input` 里。
#[derive(Clone, Debug)]
pub(crate) struct TeamMemberDraft {
    /// 改的是哪个项目的员工名单。
    pub project_path: String,
    /// 改哪位员工；`None` = 新增。
    pub member_id: Option<String>,
}

/// 初始引导（第一次打开客户端的两步问卷）走到哪一步。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum OnboardingStep {
    /// 第一步：选职业。
    #[default]
    Profession,
    /// 第二步：按职业挑快捷内容。
    Picks,
}

/// 初始引导的草稿：这一步选的职业与勾选。走完（或跳过）之后按它写进 `prefs`，
/// 草稿本身清掉。见 `crate::app::onboarding`。
#[derive(Clone, Debug, Default)]
pub(crate) struct OnboardingState {
    pub step: OnboardingStep,
    /// 第一步选的职业；`None` = 还没选（「下一步」在选之前不可点）。
    pub profession: Option<crate::core::onboarding::Profession>,
    /// 第二步勾上的条目 key（`skill:…` / `tpl:…` / `tool:…`）。
    pub picks: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NormalNav {
    Generate,
    /// 应用：我的应用与市场合在这一页，页内两个标签页（[`AppsTab`]）。
    Apps,
    Team,
    Settings,
    Help,
}

/// 「应用」页里的三个标签页：我的应用 / 应用 / 插件。
///
/// 「应用」与「插件」都是市场，只是按 `kind` 分开：各自的卡片、分类与数量各算一套；
/// 已装的条目留在自己的页签里，分类里选「已安装」看。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AppsTab {
    /// 已经装上或自己做的（本地注册表）。
    Mine,
    /// 市场里的应用（`kind = app`）。
    Apps,
    /// 市场里的插件（`kind = plugin`），含已经装上的。
    Plugins,
}

impl AppsTab {
    /// 这一页关注的 `kind`；「我的应用」两种都看，返回 `None`。
    pub(crate) fn kind(self) -> Option<crate::apps::AppKind> {
        match self {
            AppsTab::Mine => None,
            AppsTab::Apps => Some(crate::apps::AppKind::App),
            AppsTab::Plugins => Some(crate::apps::AppKind::Plugin),
        }
    }
}

/// 市场页里的分类筛选：全部 / 已安装 / 某一类。
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum MarketFilter {
    #[default]
    All,
    /// 只看已经装上的。
    Installed,
    /// 某个分类（条目里的 `category`）。
    Category(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NormalSettingsTab {
    About,
    Api,
    Appearance,
    Backup,
    Update,
    Help,
    /// 连接器（外部服务）：企业微信 / 飞书 / 钉钉 / GitLab / GitHub / Jira。
    Connectors,
    /// 智能体：内置的通用助手 + 自定义档案 / 外部 CLI（AI 页的设置里的入口）。
    Agents,
    /// 团队版：组织服务连通状态、登录 / 退出与账号授权详情。
    Team,
    /// 调试：调试模式开关（与代码页设置里的「调试」同一张卡片）。
    Debug,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DevTab {
    Workbench,
    Git,
    Remote,
    Settings,
    /// Project detail page (AI team / memory / files / artifacts), opened from
    /// the sidebar project menu ("项目详情" / "查看产物").
    Project,
}

/// 右侧停靠面板的页签：预览（内置浏览器）/ 终端 / 文件浏览 / Git，以及打开的应用。
/// 它们共用同一列，宽度由用户拖（`prefs.browser_width`）。
///
/// 不是 `Copy`：`App(String)` 里挂着打开的是哪个应用（`apps::AppEntry::id`）。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum RightDockTab {
    /// 预览（`app.browser`）；预览被搬到独立窗口或关掉时这一页签也收起。
    Preview,
    /// 终端：与代码工作台底部那只是个同一个面板（同一份 `ws.term_sessions`）。
    Terminal,
    /// 文件浏览：与侧栏「文件」页同一棵工作区文件树。
    Files,
    /// 源代码管理：提交框 + 更改列表，点一条更改在面板里切成差异视图
    /// （`views::git_panel::side_panel`）。
    Git,
    /// 打开着的应用 / 插件：界面在 `app.app_view` 里（它自己的 WebView）。
    App(String),
}

/// 打开着的应用界面：应用 id + 它自己的 WebView。
///
/// 与预览面板一样「关闭即释放」：换页签或收起面板就丢掉（[`App::set_right_dock`]），
/// 再点是重新加载一次 —— `gpui-webview` 的视图绑在窗口上，留着不画会留在最上层。
pub(crate) struct AppView {
    pub id: String,
    pub webview: Entity<gpui_webview::WebView>,
}

/// Sections of the project detail page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ProjectTab {
    Team,
    Memory,
    /// 项目需求与待办：需求卡（状态 / 优先级）+ 待办行，AI 与用户都能建。
    Items,
    /// 项目能力沉淀：技能包 / 规则 / 记忆三类条目 + 「自动沉淀」开关。
    Capabilities,
    Files,
    Artifacts,
}

/// 「需求与待办」tab 的筛选：全部 / 只看需求 / 只看待办。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ItemFilter {
    #[default]
    All,
    Requirements,
    Todos,
}

/// 输入框「需求与待办」下拉的显示范围：只看这条对话记下的条目，还是看整个项目的
/// （含在项目详情里建的）。默认「本对话」，每次展开都回到这个默认值。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ItemTrayScope {
    #[default]
    Conversation,
    Project,
}

/// 新建需求弹窗的草稿：`None` 表示弹窗没开。标题与描述在
/// `App::item_title_input` / `App::item_detail_input` 里。
#[derive(Clone, Debug)]
pub(crate) struct ItemModalDraft {
    /// 新建到哪个项目（项目 key）。
    pub project_path: String,
    /// 弹窗里选中的优先级。
    pub priority: crate::chat::ItemPriority,
}

/// 输入框上方「需求与待办」弹窗里正在进行的行内动作：改一条（编辑表单）或删一条
/// （行内红框确认条）。同一时刻只做一件事 —— 点编辑会撤掉待确认的删除，反之亦然。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemTrayAction {
    /// 正在行内修改这一条：标题 / 描述在 `App::item_tray_title_input` /
    /// `App::item_tray_detail_input` 里，优先级在 `App::item_tray_priority`。
    Edit {
        kind: crate::chat::ItemKind,
        id: String,
    },
    /// 正在确认删除这一条：点「确认删除」才真的删。
    ConfirmDelete {
        kind: crate::chat::ItemKind,
        id: String,
    },
}

/// State of the project detail page.
#[derive(Clone, Debug)]
pub(crate) struct ProjectDetail {
    /// Project key (local canonical path or `ssh://<host>/<dir>`).
    pub path: String,
    pub tab: ProjectTab,
    /// Entries of this project's artifacts directory: `(relative path, is_dir)`.
    pub artifacts: Vec<(String, bool)>,
    pub artifacts_error: Option<String>,
    /// Whether the artifacts directory was already scanned.
    pub artifacts_loaded: bool,
    /// Config files found in the project root: `(rel, present, size)`.
    pub config_files: Vec<(String, bool, u64)>,
}

/// 「打开子项目」弹窗里的一个仓库候选：总项目的工作区里扫出来的一个仓库。
#[derive(Clone, Debug)]
pub(crate) struct SubprojectCandidate {
    /// 仓库的绝对路径，也用作项目 key。
    pub path: String,
    /// 相对总项目工作目录的路径（列表里显示的名字，如 `aiapp-client`）。
    pub rel: String,
    /// 当前分支；读不到就是空。
    pub branch: String,
    /// 这个仓库里已有的对话条数（重新打开已关闭的子项目时还能看到）。
    pub conversations: usize,
    /// 已经是这个总项目下的子项目（侧栏正显示着）。
    pub opened: bool,
}

/// 可运行目标的检测状态：按项目 key 缓存，同一项目只扫一次。
#[derive(Clone, Debug, Default)]
pub(crate) enum RunTargetsState {
    /// 还没扫过（刚启动 / 刚换工作区）。
    #[default]
    Idle,
    /// 正在后台扫这个项目。
    Scanning {
        project: String,
    },
    /// 扫完了：`targets` 已排序并按上限截断，`total` 是截断前检测到的总数。
    Ready {
        project: String,
        targets: Vec<RunTarget>,
        total: usize,
    },
}

impl RunTargetsState {
    /// 这份结果属于哪个项目（`Idle` 没有）。
    pub(crate) fn project(&self) -> Option<&str> {
        match self {
            RunTargetsState::Idle => None,
            RunTargetsState::Scanning { project } | RunTargetsState::Ready { project, .. } => {
                Some(project)
            }
        }
    }

    pub(crate) fn targets(&self) -> &[RunTarget] {
        match self {
            RunTargetsState::Ready { targets, .. } => targets,
            _ => &[],
        }
    }

    pub(crate) fn total(&self) -> usize {
        match self {
            RunTargetsState::Ready { total, .. } => *total,
            _ => 0,
        }
    }

    pub(crate) fn is_scanning(&self) -> bool {
        matches!(self, RunTargetsState::Scanning { .. })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TermTab {
    Terminal,
    Output,
    Problems,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LineKind {
    Normal,
    Dim,
    Prompt,
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Debug)]
pub(crate) struct TermLine {
    pub text: String,
    pub kind: LineKind,
}

impl TermLine {
    pub(crate) fn new(text: impl Into<String>, kind: LineKind) -> Self {
        Self {
            text: text.into(),
            kind,
        }
    }
}

/// 终端面板里能同时开几个终端（「＋」新建，到上限后「＋」置灰）。
pub(crate) const MAX_TERM_SESSIONS: usize = 6;
/// 单个终端的回滚上限（超出从头部丢，长跑的会话不会把内存吃满）。
pub(crate) const MAX_TERM_LINES: usize = 400;

/// 终端面板里一个标签的正文从哪来。
///
/// * `Shell`：普通终端，正文是它自己的回滚内容（`TermSession::lines`）。
/// * `Run`：某个运行目标的输出，正文直接读 `App::runs` 里那次会话的实时日志
///   （`App::run_terminal_lines`），没有输入框 —— 命令由「运行」按钮管，不在这里敲。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum TermKind {
    Shell,
    Run { target_id: String },
}

impl TermKind {
    /// 这是运行目标的输出标签吗（关掉不跑命令、不聚焦输入框）。
    pub(crate) fn is_run(&self) -> bool {
        matches!(self, TermKind::Run { .. })
    }

    /// 运行目标的 id（普通终端返回 `None`）。
    pub(crate) fn run_target(&self) -> Option<&str> {
        match self {
            TermKind::Run { target_id } => Some(target_id),
            TermKind::Shell => None,
        }
    }
}

/// 终端面板里的一个终端会话：自己的回滚内容和自己的输入框（「＋」新建的终端互不清屏）。
///
/// 规模与释放：每个会话最多 `MAX_TERM_LINES` 行；同时最多 `MAX_TERM_SESSIONS` 个，
/// 关掉终端 / 切换工作区时连同它那份 Enter 订阅（`_enter`）一起丢掉。
///
/// 运行目标的输出标签（[`TermKind::Run`）没有自己的回滚内容（`lines` 空着）：
/// 日志留在 `App::runs` 的会话里，标签只是它的一个视图，所以关掉标签不会停掉进程。
pub(crate) struct TermSession {
    pub kind: TermKind,
    pub lines: Vec<TermLine>,
    pub input: Entity<InputState>,
    /// 回车跑命令的订阅：跟着会话走，终端关掉就一起释放。
    pub _enter: Subscription,
}

impl TermSession {
    /// 普通终端：`lines` 是它的回滚内容。
    pub(crate) fn new(
        lines: Vec<TermLine>,
        input: Entity<InputState>,
        enter: Subscription,
    ) -> Self {
        Self {
            kind: TermKind::Shell,
            lines,
            input,
            _enter: enter,
        }
    }

    /// 运行目标的输出标签：正文读那次会话的日志，`lines` 留空。
    pub(crate) fn run(target_id: String, input: Entity<InputState>, enter: Subscription) -> Self {
        Self {
            kind: TermKind::Run { target_id },
            lines: Vec::new(),
            input,
            _enter: enter,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChatTray {
    Permission,
    Mode,
    /// 「协作」下拉（输入框里那一格）：这条对话点名哪几位团队成员，以及这条对话由哪个
    /// 智能体落地执行（内置通用助手 / 自定义档案 / 外部 CLI）。
    Team,
    /// 需求与待办下拉：勾选这个项目的需求 / 待办，随下一条消息带给模型。
    Items,
    /// 技能下拉：列出全局技能库（`~/.aiapp/skills/`）里的技能与内置规则，
    /// 点一下勾上、再点取消（能力只在开新对话时选，不在这里切换）。
    Skill,
    /// 连接器下拉：每个连接器一行开关，可同时开多个。
    Connector,
    /// 大模型下拉：选这条对话用的模型配置（腾讯云 / 中转站…），并调它的上下文大小
    /// 与思考强度。
    Model,
    /// 输入框左下角「+」的下拉：选图片 / 选文件 / 选文件夹（文件夹就是给这条对话
    /// 选工作区，见 `App::choose_conversation_workspace_dialog`）。
    Attach,
}

/// 外部 CLI 智能体的模型清单状态（对话里的模型下拉用）：第一次展开下拉时后台去取，
/// 取到就存下来。
#[derive(Clone, Debug)]
pub enum CliModelsState {
    /// 正在取（`codex debug models` 这类命令）。
    Loading,
    /// 取到了（可能为空列表——CLI 报了个空目录）。
    Ready(Vec<crate::agent::cli::CliModel>),
    /// 没取到：文案说明原因（没安装 / 不提供清单 / 命令没输出…）。
    Failed(String),
}

/// 对话页右侧「文件预览」面板的查看方式（变更列表里点中的那个文件）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PreviewMode {
    /// 这条对话对这个文件的改动（对话动手之前 → 现在），只看它自己的改动。
    Changes,
    /// 文件当前的内容：只读、带语法高亮。
    File,
    /// 文件相对 git 的差异（统一视图）。
    Diff,
}

impl Default for PreviewMode {
    /// 点开变更列表里的文件，默认先看「这条对话改了什么」。
    fn default() -> Self {
        PreviewMode::Changes
    }
}

/// 对话页右侧「文件预览」面板的状态。
///
/// 同一时刻只有这一个预览面板、一个文件：点另一个文件就把内容换掉，常驻内存
/// 上限就是一个文件的内容（`workspace::read_text_file` 已经挡掉了 1 MB 以上和
/// 二进制文件）。
pub(crate) struct FilePreview {
    pub mode: PreviewMode,
    /// 只读的语法高亮查看器（与代码工作台同一个编辑器组件）。
    pub editor: Entity<EditorState>,
    /// 编辑器里当前装的是哪个文件、内容指纹是什么：同一份内容不再灌第二遍，
    /// 免得重新解析一遍高亮，也丢掉用户当前的选区 / 滚动位置。
    pub loaded: Option<(String, u64)>,
    /// 编辑器当前的语法高亮语言（同 `WorkspaceState::editor_language`）。
    pub language: String,
    /// 文件读不出来时的提示（过大 / 二进制 / 远程工作区）。
    pub notice: Option<String>,
    /// 「更改」视图的差异文本：只有这条对话对这个文件动过的部分（按
    /// [`FilePreview::changes_for`] 缓存，换文件 / 换对话才重算）。
    pub changes_diff: String,
    /// [`FilePreview::changes_diff`] 是按哪条对话、哪个文件算出来的。
    pub changes_for: Option<(String, String)>,
    /// 算「更改」时拿不到这条对话的记录（远程工作区 / 没有检查点），只好退回
    /// 文件相对 git 的完整差异：面板上给一句说明，别让人以为那就是对话的改动。
    pub changes_fallback: bool,
    /// [`FilePreview::changes_diff`] 的版本号：每次重算自增，差异行的解析缓存靠它
    /// 判断要不要重新解析（不逐帧扫整份文本比对）。
    pub changes_rev: u64,
    /// 「更改」视图的差异渲染状态：解析好的行 + 虚拟列表（`views::git_panel::DiffView`）。
    /// 常驻规模上限就是「这个文件这一份差异」，换文件 / 换对话时被新的一份覆盖。
    pub diff_view: crate::views::git_panel::DiffView,
}

/// 输入框候选弹层的类型：`@` 员工 + 文件 / 文件夹，或者 `/` 技能引用。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PickerKind {
    File,
    Skill,
}

/// 输入框候选弹层（`@` 员工与文件钻取、`/` 技能引用共用一个弹层，只是数据源不同）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatPicker {
    pub kind: PickerKind,
    /// 触发本次候选的 `@` / `/` 在输入文本里的字符下标（插入候选时替换这一段）。
    pub trigger: usize,
    /// 触发符后面已经敲的查询串。
    pub query: String,
    /// 文件浏览：当前所在目录（相对工作区根，按 `/` 分段；空 = 根）。
    pub cwd: Vec<String>,
    /// `@` 候选里同时列出的员工（虚拟员工点名），排在文件前面。
    /// 与 `entries` 共用 `index`：下标 < `members.len()` 落在这份名单上。
    pub members: Vec<crate::chat::TeamMember>,
    /// 文件候选：当前这一层 / 搜索命中的相对路径（目录带尾部 `/`）。技能候选不用它。
    pub entries: Vec<String>,
    /// 技能候选（按本项目 → 内置规则 → 本机分组排好）。文件候选不用它。
    pub skills: Vec<crate::skill::Skill>,
    /// 解析失败 / 找不到的技能（候选层底部示警）。
    pub problems: Vec<String>,
    /// 键盘 / 鼠标高亮的候选下标（`@` 候选按「员工 → 文件」连成一份来数）。
    pub index: usize,
}

impl ChatPicker {
    /// 候选条数（`@` 是员工 + 文件，`/` 是技能）。
    pub(crate) fn len(&self) -> usize {
        match self.kind {
            PickerKind::File => self.members.len() + self.entries.len(),
            PickerKind::Skill => self.skills.len(),
        }
    }

    /// 是否是文件浏览模式（`@` 后面还没敲字符）。
    pub(crate) fn browsing(&self) -> bool {
        self.kind == PickerKind::File && self.query.is_empty()
    }

    /// 当前高亮的员工候选（`@` 候选里员工排在文件前面）。
    pub(crate) fn highlighted_member(&self) -> Option<&crate::chat::TeamMember> {
        if self.kind != PickerKind::File {
            return None;
        }
        self.members.get(self.index)
    }

    /// 当前高亮的文件候选（相对路径；目录带尾部 `/`）。
    pub(crate) fn highlighted(&self) -> Option<&str> {
        let offset = if self.kind == PickerKind::File {
            self.members.len()
        } else {
            0
        };
        self.entries
            .get(self.index.checked_sub(offset)?)
            .map(String::as_str)
    }

    /// 当前高亮的技能候选。
    pub(crate) fn highlighted_skill(&self) -> Option<&crate::skill::Skill> {
        self.skills.get(self.index)
    }
}

/// Editable text field of a model configuration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ModelField {
    Name,
    Provider,
    BaseUrl,
    ApiKey,
    Model,
}

/// 「可用模型」下拉里逐个模型的连通性探测结果：选了哪个就测哪个，测通了才让勾。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModelProbe {
    /// 正在向服务端发一次最小请求。
    Testing,
    /// 测通了，可以勾上。
    Passed,
    /// 没测通（服务端拒绝 / 超时），带着服务端给的报错原文。
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OtherTarget {
    pub conversation_id: String,
    pub message_index: usize,
}

/// 权限确认卡片上展开的二级菜单：允许那一侧还是拒绝那一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermissionMenu {
    Allow,
    Deny,
}

/// 当前展开的二级菜单属于哪张卡片（回复下标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenPermissionMenu {
    pub message_index: usize,
    pub menu: PermissionMenu,
}

/// Latest user message opened for inline editing in the transcript. Sending the
/// edit rewrites the message, counts another attempt and restarts the turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatEditTarget {
    pub conversation_id: String,
    pub message_index: usize,
}

/// A write request from the model waiting for the user's approval (Ask mode).
#[derive(Clone, Debug)]
pub(crate) struct PendingWrites {
    pub conversation_id: String,
    pub message_index: usize,
    pub config: ModelConfig,
    pub target: WorkspaceTarget,
    pub permission: PermissionMode,
    pub mode: ChatMode,
    pub pending: crate::agent::PendingWrite,
}

/// A requirement confirmation requested by the model waiting for the user's answer.
#[derive(Clone, Debug)]
pub(crate) struct PendingQuestion {
    pub conversation_id: String,
    pub message_index: usize,
    pub config: ModelConfig,
    pub target: WorkspaceTarget,
    pub permission: PermissionMode,
    pub mode: ChatMode,
    pub pending: crate::agent::PendingQuestion,
}

#[derive(Clone, Debug)]
pub(crate) struct OpenTab {
    pub rel: String,
    pub content: String,
    pub saved: String,
    /// 工作区之外的文件（菜单打开 / 拖进窗口 / 最近打开）：这时 `rel` 里存的是**绝对
    /// 路径**，读写不走工作区根、Git 状态与文件树也对不上它。
    pub external: bool,
}

impl OpenTab {
    pub(crate) fn dirty(&self) -> bool {
        self.content != self.saved
    }

    /// 标签上显示的名字：工作区里的标签显示相对路径（`src/app/state.rs`），工作区外的
    /// 只有文件名（绝对路径太长），完整路径在状态栏里给。
    pub(crate) fn label(&self) -> String {
        if self.external {
            file_name_of(&self.rel)
        } else {
            self.rel.clone()
        }
    }
}

/// 路径最后一段（`/a/b/报价单.md` → `报价单.md`）；没有分隔符就原样返回。
pub(crate) fn file_name_of(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RemoteScreen {
    New,
    Connected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RemoteMainTab {
    Terminal,
    File,
}

pub(crate) struct WorkspaceState {
    pub root: PathBuf,
    /// Present when the active workspace lives on a remote host over SSH.
    pub remote: Option<RemoteTarget>,
    pub title: String,
    pub folder_name: String,
    pub expanded: HashSet<String>,
    pub tree: Vec<TreeNode>,
    /// 文件树被条目上限 / 深度上限砍过（见 `workspace::TreeScan`）：树底给一行说明，
    /// 别让「有的文件不显示」变成一个无声的谜。
    pub tree_truncated: bool,
    /// Last explorer listing error (remote hosts): shown instead of pretending
    /// the directory is empty.
    pub tree_error: Option<String>,
    pub statuses: HashMap<String, char>,
    pub tabs: Vec<OpenTab>,
    pub active_tab: usize,
    pub editor: Entity<EditorState>,
    /// Syntax-highlighting language the editor currently holds (see
    /// `ui::highlight`). Empty until the first file is opened; it is kept so a
    /// repaint with the same language never reparses the file.
    pub editor_language: String,
    pub term_tab: TermTab,
    /// 终端页的多个终端会话（始终至少一个，上限 `MAX_TERM_SESSIONS`）。
    pub term_sessions: Vec<TermSession>,
    /// 当前显示的终端下标（始终落在 `term_sessions` 里）。
    pub term_active: usize,
    pub output_lines: Vec<TermLine>,
    pub problems: Vec<String>,
    pub ai_input: Entity<TextareaState>,
}

impl WorkspaceState {
    /// Unified workspace target: local directory or remote host+dir.
    pub(crate) fn target(&self) -> WorkspaceTarget {
        match &self.remote {
            Some(remote) => WorkspaceTarget::Remote(remote.clone()),
            None => WorkspaceTarget::Local(self.root.clone()),
        }
    }

    /// 当前终端（下标越界时退到最后一个：会话数只会由 `TermSession` 的增删改，
    /// 这里只读不写，保证视图层拿到的一定是一个真实存在的会话）。
    fn current_term(&self) -> &TermSession {
        let index = self
            .term_active
            .min(self.term_sessions.len().saturating_sub(1));
        &self.term_sessions[index]
    }

    fn current_term_mut(&mut self) -> &mut TermSession {
        let index = self
            .term_active
            .min(self.term_sessions.len().saturating_sub(1));
        &mut self.term_sessions[index]
    }

    /// 当前终端的回滚内容（只读，终端面板用它画）。
    pub(crate) fn term_lines(&self) -> &[TermLine] {
        &self.current_term().lines
    }

    /// 当前终端的输入框实体（回车订阅、聚焦与界面里的 `Input` 都用它）。
    pub(crate) fn term_input(&self) -> Entity<InputState> {
        self.current_term().input.clone()
    }

    /// 当前终端追加一行：超过 `MAX_TERM_LINES` 从头部丢掉旧行。
    pub(crate) fn push_term_line(&mut self, line: TermLine) {
        let lines = &mut self.current_term_mut().lines;
        lines.push(line);
        if lines.len() > MAX_TERM_LINES {
            let overflow = lines.len() - MAX_TERM_LINES;
            lines.drain(0..overflow);
        }
    }

    /// 清空当前终端（`clear` / `cls`）。
    pub(crate) fn clear_term_lines(&mut self) {
        self.current_term_mut().lines.clear();
    }

    /// 当前终端标签的来源（普通终端还是某个运行目标的输出）。
    pub(crate) fn term_kind(&self) -> TermKind {
        self.current_term().kind.clone()
    }

    /// 某个运行目标的输出标签在第几个（没开过就是 `None`）。
    pub(crate) fn run_term_index(&self, target_id: &str) -> Option<usize> {
        self.term_sessions
            .iter()
            .position(|session| session.kind.run_target() == Some(target_id))
    }

    /// 往终端里写命令 / 回滚内容之前先把当前下标挪到普通终端上：运行输出标签没有
    /// 自己的回滚内容（正文读会话日志），写进去就丢了。已经是普通终端时不动。
    pub(crate) fn focus_shell_term(&mut self) {
        if !self.term_kind().is_run() {
            return;
        }
        if let Some(index) = self
            .term_sessions
            .iter()
            .position(|session| !session.kind.is_run())
        {
            self.term_active = index;
        }
    }

    /// 去掉某个运行目标的输出标签（会话被名额回收时用）。只剩这一个标签时不动，
    /// 返回 `false`：终端面板始终至少留一个标签。
    pub(crate) fn remove_run_term(&mut self, target_id: &str) -> bool {
        let Some(index) = self.run_term_index(target_id) else {
            return false;
        };
        if self.term_sessions.len() <= 1 {
            return false;
        }
        self.term_active = self.term_active_after_close(index);
        self.term_sessions.remove(index);
        true
    }

    /// 换工作区：终端回到单个终端，内容换成 `lines`，其余会话连同订阅一起丢掉。
    ///
    /// 留下来的第一个标签一定是普通终端（运行输出标签只往末尾追加，而且旧会话的
    /// 日志随 `stop_all_runs` 一起没了），这里把它写明确。
    pub(crate) fn reset_terminal(&mut self, lines: Vec<TermLine>) {
        let Some(first) = self.term_sessions.first_mut() else {
            return;
        };
        first.kind = TermKind::Shell;
        first.lines = lines;
        self.term_sessions.truncate(1);
        self.term_active = 0;
    }

    /// 关掉第 `closed` 个终端之后应当激活的下标：关掉当前终端就接手后一个
    /// （最后一个则退到前一个），关掉它前面的那个整体前移一位。
    pub(crate) fn term_active_after_close(&self, closed: usize) -> usize {
        term_active_after_close(self.term_active, self.term_sessions.len(), closed)
    }
}

/// 关掉第 `closed` 个终端后应当激活的下标（纯函数，便于单测）。
///
/// `len` 是关掉之前的会话数：关掉只剩一个时回到 0；关掉当前终端时接手它的后一个
/// （已经到末尾就退一格）；关掉当前终端前面的那个则整体前移一位。
pub(crate) fn term_active_after_close(active: usize, len: usize, closed: usize) -> usize {
    let remaining = len.saturating_sub(1);
    if remaining == 0 {
        return 0;
    }
    if closed < active {
        active - 1
    } else {
        active.min(remaining - 1)
    }
}

pub(crate) struct GitState {
    pub status: GitStatus,
    /// 工作区下的每个仓库各自的状态（Git 面板的仓库列表，与 `discover_repos` 同序）。
    pub repos: Vec<GitRepo>,
    /// 每个仓库自己的一份提交框状态（提交信息草稿 / 折叠 / 自动暂存 / 最近一次结果），
    /// 以仓库相对路径（`rel`，根目录就是仓库时是空串）为键。
    pub repo_ui: HashMap<String, RepoUi>,
    pub commits: Vec<GitCommit>,
    /// Selected file of the change list; `None` = nothing picked yet.
    pub selected: Option<(String, bool)>,
    /// 右侧面板「Git」页签停在某个文件的差异视图上（点「更改」回到更改列表）。
    /// 只影响侧板：源代码管理整页里选中文件照旧在右边显示差异。
    pub dock_diff: bool,
    pub diff_text: String,
    /// [`GitState::diff_text`] 的版本号：每次换文本自增（见 [`GitState::set_diff_text`]），
    /// 差异行的解析缓存靠它判断要不要重新解析。
    pub diff_rev: u64,
    /// 整份差异的渲染状态：解析好的行 + 虚拟列表（`views::git_panel::DiffView`）。
    /// 只有这一份（选中的那个文件的差异），换文件时被新的一份覆盖。
    pub diff_view: crate::views::git_panel::DiffView,
    pub diff_stats: DiffStats,
    pub version: String,
    pub remote: Option<String>,
}

/// Git 面板仓库列表里的一行：仓库 + 它自己的当前状态。
pub(crate) struct GitRepo {
    pub rel: String,
    pub name: String,
    pub status: GitStatus,
}

/// 每个仓库在 Git 面板里的操作界面状态（一个仓库一块提交框 + 更改列表）。
///
/// `message` 是该仓库自己的提交信息输入框；`collapsed` 是 `None` 时按「有没有
/// 更改」决定（没有更改的仓库默认折叠成一行）。
pub(crate) struct RepoUi {
    pub message: Entity<TextareaState>,
    pub message_ai: bool,
    /// 提交框里那条「只有一个文件改动时自动填的」信息（见
    /// [`crate::app::git::auto_commit_message`]）。记着它才知道框里的字是自动填的、
    /// 还是用户自己打的：自动填的可以跟着改动数收回或改写，手写的不动。
    pub message_auto: Option<String>,
    /// 正在向模型要提交信息（`regenerate_commit_message` 的后台请求还没回来）：
    /// 面板据此把生成按钮显示成「生成中…」并挡住重复点击。
    pub message_pending: bool,
    /// 正在跑一个 Git 动作（提交 / 同步 / 拉取 / 推送 / 暂存…，都在后台线程上跑）：
    /// 面板据此把按钮换成转圈图标并挡住重复点击（转圈图标自己会重绘，见
    /// `ui::Spinner`）。
    pub busy: bool,
    /// True until the user ticks a file checkbox by hand. While true a commit
    /// with an empty staged list stages the whole worktree first (the
    /// "edit code → click commit" path). Any manual check / uncheck turns it
    /// off, so an explicit selection — including an empty one — is respected.
    pub auto_stage: bool,
    pub collapsed: Option<bool>,
    pub result: Option<Result<String, String>>,
    /// 「提交」被敏感信息检查拦下时记下那次尝试的 push 标记，面板据此给出
    /// 「仍要提交（跳过敏感信息检查）」。
    pub secret_blocked: Option<bool>,
}

impl GitState {
    /// 换掉整份差异文本：同时让版本号自增，差异行的解析缓存（[`GitState::diff_view`]）
    /// 下一帧就会重新解析这一份。
    pub(crate) fn set_diff_text(&mut self, text: String) {
        self.diff_text = text;
        self.diff_rev = self.diff_rev.wrapping_add(1);
    }

    /// 清掉整份差异文本（没有选中文件 / 远程工作区）：同样让缓存作废。
    pub(crate) fn clear_diff_text(&mut self) {
        self.diff_text.clear();
        self.diff_rev = self.diff_rev.wrapping_add(1);
    }
}

pub(crate) struct RemoteState {
    pub view: RemoteScreen,
    /// Selected host name in the host list; `None` means "新建连接".
    pub selected_host: Option<String>,
    pub filter: String,
    pub filter_input: Entity<InputState>,
    pub auth: AuthMethod,
    pub test_report: Option<TestReport>,
    pub test_error: Option<String>,
    pub testing: bool,
    pub session_host: Option<HostConfig>,
    pub session_report: Option<TestReport>,
    pub entries: Vec<RemoteEntry>,
    pub entries_error: Option<String>,
    pub remote_tab: RemoteMainTab,
    pub selected_file: Option<String>,
    pub file_content: Option<String>,
    pub term_lines: Vec<TermLine>,
    pub term_input: Entity<InputState>,
    pub forwards: Vec<ForwardProcess>,
    pub forward_note: Option<String>,
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    /// SSH port, kept in its own field next to the address.
    pub port: Entity<InputState>,
    pub user: Entity<InputState>,
    pub dir: Entity<InputState>,
    pub key_path: Entity<InputState>,
    pub password: Entity<InputState>,
    pub last_result: Option<Result<String, String>>,
}

pub(crate) struct App {
    pub prefs: Prefs,
    pub launch: LaunchOptions,
    pub screen: Screen,
    pub modal: Modal,
    /// 团队登录模式：组织服务连通状态、登录的账号与授权信息（见
    /// `crate::app::team_login`）。
    pub team_login: TeamLoginState,
    /// 登录弹窗里的账号 / 密码输入框（密码框按掩码显示）。
    pub team_login_user: Entity<InputState>,
    pub team_login_password: Entity<InputState>,

    /// Focus handle for the mode-switch confirm dialog (default: stay normal).
    pub dialog_focus: FocusHandle,
    /// Focus handle of the close-confirmation dialog ("还有对话正在执行").
    pub quit_confirm_focus: FocusHandle,
    pub normal_nav: NormalNav,
    /// 「应用」页当前停在哪个标签页（我的应用 / 市场）。
    pub normal_apps_tab: AppsTab,
    /// 应用与插件的安装状态（`~/.aiapp/apps_state.json` 的内存副本）。
    pub apps_state: crate::apps::AppsState,
    /// 扫到的应用清单 + 安装状态，界面按它渲染（`App::refresh_apps` 刷新）。
    pub apps_list: Vec<crate::apps::AppEntry>,
    /// 「我的应用」卡片上「⋯ 更多」菜单展开着的那张卡片（卡片 id）；`None` = 都收起。
    pub apps_menu: Option<String>,
    /// 市场索引里的公开条目（CNB / GitHub 抓回来的那份，带缓存）。
    pub market_items: Vec<crate::core::market::MarketItem>,
    /// 公开索引最近一次抓到的时间（unix 毫秒）；没抓过是 `None`。
    pub market_fetched_at: Option<u64>,
    /// 正在抓公开索引（避免重复抓）。
    pub market_loading: bool,
    /// 市场页的「来源」下拉展开着。
    pub market_source_open: bool,
    /// 市场页当前的分类筛选（全部 / 已安装 / 某一类）。
    pub market_filter: MarketFilter,
    /// AI 页顶栏的版本切换菜单（团队版 ▾ / 个人版 ▾）是否展开。
    pub team_menu_open: bool,
    pub normal_settings_tab: NormalSettingsTab,
    pub normal_search: Entity<InputState>,
    pub normal_prompt: Entity<InputState>,
    pub normal_notice: Option<String>,

    /// 初始引导：两步问卷的草稿（只在 `prefs.onboarding_done == false` 时显示）。
    pub onboarding: OnboardingState,

    pub dev_tab: DevTab,
    /// Previewable documents found in the workspace (PDF / Excel / CSV…).
    pub browser_docs: Vec<String>,
    /// Files of the project's artifacts folder, as `/`-separated paths relative
    /// to that folder (nested repository folders keep their prefix).
    pub browser_artifacts: Vec<String>,
    /// Whether the browser panel lists were scanned at least once.
    pub browser_lists_loaded: bool,
    /// 最近一次列回来的远端产物清单：`(项目 key, 工作区相对路径)`。远程工作区的产物
    /// 目录在工作区里面（见 `remote::artifacts`），清单是后台 SSH 列回来的；
    /// `browser_artifacts` 从这一份填，换对话时先拿同项目的旧清单顶着。
    pub remote_artifacts: Option<(String, Vec<String>)>,
    /// 正在列远端产物清单的项目 key：`spawn_remote_artifacts_list` 的并发闸门 ——
    /// 切项目、每轮收尾、连点「刷新」不会同时堆起几个 SSH。列完清空。
    pub remote_artifacts_listing: Option<String>,
    /// Drag widths of the split layouts: developer sidebar, normal sidebar, the
    /// workbench's AI chat panel, the code page's chat list column, the docked
    /// browser column and the chat page's file preview panel. Kept alive here so
    /// a drag result survives repaints and mode switches; it is also written back
    /// to `prefs` when the drag ends.
    pub dev_split: Entity<ResizableState>,
    pub normal_split: Entity<ResizableState>,
    pub workbench_split: Entity<ResizableState>,
    /// 代码页右侧对话区里「对话列表」那一栏（列表 | 对话）的宽度。
    pub ide_chat_split: Entity<ResizableState>,
    pub browser_split: Entity<ResizableState>,
    pub preview_split: Entity<ResizableState>,
    pub more_menu_open: bool,
    /// 右侧对话区里「对话列表」那一栏是否展开（收起后对话栏占满右侧整块）。
    pub ide_chat_list_open: bool,
    /// 右侧对话列是否显示；顶栏「对话」按钮开关它。
    pub ide_chat_col_open: bool,
    /// 底部状态栏的分支下拉菜单（切换分支）是否展开。
    pub branch_menu_open: bool,
    /// 提交框右侧「▼」下拉（拉取 / 推送 / 常用）在哪个仓库那一块展开着
    /// （值是仓库相对路径）。`None` = 都收起。
    pub git_menu_open: Option<String>,
    /// 分支下拉菜单里的本地分支名（打开菜单时读一次）。
    pub git_branches: Vec<String>,
    /// 切换模式 / 页面时的过渡遮罩：`Some` 表示正在显示，见
    /// [`App::start_view_transition`]。
    pub view_transition: Option<ViewTransition>,
    /// 过渡遮罩的重绘 ticker 是否在跑。
    pub(super) transition_ticking: bool,
    /// 对话页头右上角的下拉菜单（终端 / 文件浏览）。
    pub chat_more_menu_open: bool,
    /// 未绑定项目的对话「选择工作区」下拉菜单展开着（入口在输入框左下角）。
    pub chat_bind_menu_open: bool,
    /// 右侧停靠面板当前显示的页签；`None` = 面板收起。预览停靠在面板里时是
    /// `Some(Preview)`：关掉预览、把预览搬到独立窗都会把它一起清掉。
    pub right_dock: Option<RightDockTab>,
    /// 上次显示在右侧停靠面板里的页签：面板收起后再点「功能面板」按钮回到这一页。
    /// 面板收起时不清它，只有换页签（[`App::set_right_dock`]）才更新。
    pub right_dock_last: RightDockTab,
    pub dev_notice: Option<String>,

    /// Project-grouped conversation records for developer mode.
    pub chat: ChatStore,
    /// Canonical working directory key of the active project.
    pub active_project: String,
    /// Project detail page state; `Some` while the detail page is shown
    /// (`dev_tab == DevTab::Project`).
    pub project_detail: Option<ProjectDetail>,
    /// Project whose sidebar "more" menu is expanded.
    pub project_menu: Option<String>,
    /// 在 ⋮ 菜单里展开了「自定义颜色」输入框的项目 key（`None` = 没展开）。
    pub project_color_editing: Option<String>,
    /// 自定义颜色的输入框（`#RRGGBB`，回车应用）。
    pub project_color_input: Entity<InputState>,
    /// 自定义颜色输入无效时的提示（换项目 / 关菜单 / 成功后清掉）。
    pub project_color_error: Option<String>,
    /// Project waiting for the delete confirmation dialog.
    pub project_delete_confirm: Option<String>,
    /// 「打开子项目」弹窗：正在给哪个总项目挑仓库（`None` = 弹窗没开）。
    pub open_subproject_for: Option<String>,
    /// 弹窗里列出的仓库候选：打开弹窗时扫一次总项目的工作区。
    pub subproject_candidates: Vec<SubprojectCandidate>,
    /// 弹窗正在等远程仓库的扫描结果（SSH 还没回来，弹窗先标「扫描中」）。
    pub subproject_loading: bool,
    /// 远程仓库扫描失败的原因（弹窗里显示，下次打开 / 重扫时清掉）。
    pub subproject_error: Option<String>,
    /// 弹窗扫描的序号：关掉弹窗 / 换总项目 / 又开一次后，旧结果作废。
    pub subproject_scan_seq: u64,
    /// 多仓库工作区的仓库候选缓存：`项目 key -> 仓库列表`。侧栏每帧都要画
    /// 「打开子项目」入口，现扫盘太贵，只在切项目 / 开关子项目 / 删项目时刷新。
    /// 远程项目的候选是后台 SSH 扫回来的（扫完才写进来）。
    pub repo_candidates: HashMap<String, Vec<git::RepoEntry>>,
    /// 正在后台 SSH 扫仓库候选的远程项目 key：扫的过程中再切项目不重复连。
    pub repo_candidates_scanning: HashSet<String>,
    /// 建群弹窗的草稿（选哪些员工）：`None` 表示没打开。
    pub team_group_modal: Option<TeamGroupDraft>,
    /// 「需求与待办」tab 的筛选。
    pub item_filter: ItemFilter,
    /// 新建需求的弹窗草稿：`None` 表示没打开。
    pub item_modal: Option<ItemModalDraft>,
    /// 新建需求弹窗里的标题 / 描述输入框。
    pub item_title_input: Entity<InputState>,
    pub item_detail_input: Entity<InputState>,
    /// 「需求与待办」tab 底部行内添加待办的输入框（回车保存）。
    pub item_todo_input: Entity<InputState>,
    /// 输入框「需求与待办」弹窗里的行内动作（编辑表单 / 删除确认条）：`None` = 普通行。
    pub item_tray_action: Option<ItemTrayAction>,
    /// 行内编辑时选中的优先级（只有需求用得上；待办的编辑只改文本）。
    pub item_tray_priority: crate::chat::ItemPriority,
    /// 行内编辑的标题输入框（需求标题 / 待办文本共用，回车保存）。
    pub item_tray_title_input: Entity<InputState>,
    /// 行内编辑的描述输入框（只有需求用；回车保存、Shift+Enter 换行）。
    pub item_tray_detail_input: Entity<TextareaState>,
    /// 本轮展开弹窗期间刚改成「已实现」的需求 id：仍留在列表里置底显示，
    /// 收起 / 重新展开后不再列出（过滤时只放行这些已实现条目）。
    pub item_tray_show_done: Vec<String>,
    /// 输入框「需求与待办」下拉的显示范围：本对话（默认）/ 本项目。
    pub item_tray_scope: ItemTrayScope,
    /// 对话里记入项目的提示条 id 序号（`itn_<seq>`，跨消息唯一）。
    pub(super) item_notice_seq: u64,
    /// 添加 / 编辑员工的弹窗草稿：`None` 表示没打开。
    pub team_member_modal: Option<TeamMemberDraft>,
    /// 添加 / 编辑员工弹窗里的三个输入框（姓名 / 角色 / 职责）。
    pub team_member_name: Entity<InputState>,
    pub team_member_role: Entity<InputState>,
    pub team_member_desc: Entity<InputState>,
    /// Editor of the project memory text (project detail page).
    pub project_memory_input: Entity<TextareaState>,
    /// Editor of the global memory text (settings → 全局记忆).
    pub global_memory_input: Entity<TextareaState>,
    /// Projects whose conversation group is collapsed in the chat list.
    pub chat_collapsed: HashSet<String>,
    /// Projects whose conversation group shows every chat. Groups without this
    /// flag stop at [`chat::CONVERSATION_PREVIEW_LIMIT`] and get a "更多" row.
    pub chat_expanded: HashSet<String>,
    /// 项目名称菜单里展开了「已归档」区的项目 key：默认收起，展开后在菜单里列出
    /// 这个项目已归档的对话。菜单收起 / 换项目时清掉（见 `toggle_project_menu`）。
    pub project_menu_archived: HashSet<String>,
    /// Expanded selector tray in the composer (permission / chat mode).
    pub chat_tray: Option<ChatTray>,
    /// 外部 CLI 智能体的模型清单：按可执行文件（`AgentProfile::program()`）缓存，
    /// 第一次在对话里展开模型下拉时后台去取（见 [`App::ensure_cli_models`]）。
    pub cli_models: HashMap<String, CliModelsState>,
    /// 输入框 `@` 提及的候选弹层（`@文件或文件夹`）：`None` 表示没有在敲提及。
    pub chat_picker: Option<ChatPicker>,
    /// 右侧「聊天信息 / 角色详情」面板是否展开（员工单聊显示这位员工的角色、
    /// 技能与能力，群聊显示群成员）。
    pub chat_info_open: bool,
    /// Inline "其他" input for requirement confirmations cards.
    pub chat_other_input: Entity<InputState>,
    pub chat_other_target: Option<OtherTarget>,
    /// 权限确认卡片上展开着的二级菜单（「始终允许」/「拒绝」那一侧）；没有就是收起。
    pub confirm_menu: Option<OpenPermissionMenu>,
    /// User message currently being edited inline in the transcript.
    pub chat_edit: Option<ChatEditTarget>,
    /// Textarea of the inline message editor.
    pub chat_edit_input: Entity<TextareaState>,
    /// Unsent composer text per conversation. Switching chats swaps the
    /// composer to the draft of the chat being opened, so a half-written
    /// message never shows up in another conversation. In-memory only.
    pub chat_drafts: HashMap<String, String>,
    /// 输入框里还没发出去的附件（图片 / 文件），按对话 id 存：与草稿一样，切到别的
    /// 对话不会把附件带过去。文件本身已经拷在 `~/.config/aiapp/attachments/` 里，
    /// 从输入框里取下来时由 [`App::remove_chat_attachment`] 删掉那份拷贝。
    pub chat_attachments: HashMap<String, Vec<chat::Attachment>>,
    /// 正有一批路径被拖到输入框上方：整块输入框画成落点（虚线主色边框 + 松开提示），
    /// 里面是这次拖的东西的摘要（几张图片 / 几个文件 / 几个文件夹）。松手或拖出窗口
    /// 就清掉。
    pub chat_drop: Option<crate::app::DropSummary>,
    /// 正在往远端主机传的附件（键是附件 id）：远端开发（SSH 工作区）的对话里，
    /// 本地附件要先传上远端模型才读得到（见 [`App::start_attachment_upload`]）。
    /// 传完就把远端路径写回 `chat_attachments` 里那条附件并从这儿拿掉。
    pub attachment_uploads: HashMap<String, crate::app::AttachmentUpload>,
    /// 远端附件还没传完就先按了发送：正文先排在这里，传完自动接着发
    ///（见 [`App::send_ai_message`]）。
    pub deferred_send: Option<crate::app::DeferredSend>,
    /// Conversation the composer text currently belongs to.
    pub chat_draft_owner: Option<String>,
    /// Sidebar search box: searches message content across conversations.
    pub chat_search_input: Entity<InputState>,
    /// Current sidebar search query (mirrors the input value).
    pub chat_search_query: String,
    /// Limit the sidebar search to the active project only.
    pub chat_search_project_only: bool,
    /// Cached hits of the sidebar search for the current query and scope.
    pub chat_search_hits: Vec<chat::ChatSearchHit>,
    /// In-chat find bar of the developer chat page.
    pub chat_find_open: bool,
    pub chat_find_input: Entity<InputState>,
    pub chat_find_query: String,
    /// Index of the focused match of the in-chat find bar.
    pub chat_find_index: usize,
    /// 展开正文预览的那条沉淀提示条（`CaptureNotice.id`）：同时只展开一条，
    /// 收起即释放（只留一个字符串，不是常驻列表）。
    pub capture_expanded: Option<String>,
    /// Ordinal of the quick-jump rail entry under the pointer, whose user
    /// message is highlighted in the jump card next to the rail.
    pub chat_jump_hover: Option<usize>,
    /// Whether the jump card itself is under the pointer. The card is clickable,
    /// so it has to stay open while the pointer is on it instead of closing the
    /// moment the pointer leaves the 18px rail entry.
    pub chat_jump_card_hover: bool,
    /// Conversation waiting for the delete confirmation dialog.
    pub conversation_delete_confirm: Option<String>,
    /// A window close was requested while a chat turn was still executing, so
    /// the "还有对话正在执行" confirmation dialog is on screen.
    pub quit_confirm: bool,
    /// Conversations currently waiting for a model reply.
    pub chat_responding: HashSet<String>,
    /// Current human-readable progress status per responding conversation.
    pub chat_status: HashMap<String, String>,
    /// Live per-round timeline (thinking + tool calls + streamed text).
    pub chat_live: HashMap<String, LiveView>,
    /// Latest context estimate reported by the running agent turn.
    pub chat_context_live: HashMap<String, chat::ContextFootprint>,
    /// Whether the stats panel of the active conversation is open.
    pub chat_stats_open: bool,
    /// 输入框上边缘把手的拖动状态：最近一次拖动时的指针 y（px），每帧按位移量改输入框
    /// 的最小行数；`Some` 且 GPUI 已经结束拖拽（松手）时把行数写回 prefs。
    pub composer_drag_y: Option<f32>,
    /// Cancellation flags for in-flight model turns per conversation.
    pub(super) chat_cancel: HashMap<String, Arc<AtomicBool>>,
    /// Turn generation per conversation; stale background results are ignored.
    pub(super) chat_turn: HashMap<String, u64>,
    pub(super) chat_turn_seq: u64,
    /// Live permission handles per conversation. A running agent loop reads the
    /// handle before every tool call, so switching the mode in the UI applies
    /// to the turn that is already in flight.
    pub(super) chat_permission: HashMap<String, chat::LivePermission>,
    /// Message index that the in-flight turn updates in place. Set when a
    /// confirmation continues an existing reply, so the continuation is merged
    /// into that message instead of showing up as a new reply.
    pub(super) chat_turn_message: HashMap<String, usize>,
    /// 这一轮作答的智能体快照（轮开始时这条对话在用的档案）：收尾时写进回复的
    /// `AiMessage::agent`，中途换智能体也不会把正在跑的这一轮挂到新智能体名下。
    /// 轮次结束就删（见 `launch_agent_turn` / `interrupt_conversation`）。
    pub(super) chat_turn_agent: HashMap<String, chat::AgentStamp>,
    /// 一轮开始时项目产物目录里 HTML 预览页的快照，按对话 id 存、轮次结束就删：
    /// 收尾时拿它对比，看这一轮新写出（或更新过）哪张设计稿预览页，自动打开给用户看。
    pub(super) chat_preview_slots: HashMap<String, Vec<crate::preview::drafts::PreviewSlot>>,
    /// Failed turns waiting for an automatic retry countdown or a manual retry.
    pub chat_retry: HashMap<String, RetryState>,
    pub(super) retry_timer_seq: u64,
    /// Whether the conversation store has changes that are not on disk yet
    /// (see [`App::mark_chat_dirty`]).
    pub(super) chat_save_dirty: bool,
    /// Whether a debounce timer is already waiting to flush the store.
    pub(super) chat_save_timer_active: bool,
    /// Reusable buffer for the debounced store save: the store is serialised
    /// into it on the UI thread (which is where the data lives) and the buffer
    /// is then written out on a background thread and handed back. One buffer
    /// of ~17MB instead of a fresh deep clone of the store (~25MB of small
    /// allocations) per save. Empty between saves, so it costs nothing on disk.
    pub(super) chat_save_buf: Vec<u8>,
    /// 输入框草稿（`drafts.json`）有改动还没落盘，见 [`App::mark_drafts_dirty`]。
    pub(super) drafts_dirty: bool,
    /// 草稿写盘的去抖计时器是否在跑。
    pub(super) drafts_save_active: bool,
    /// 主窗口位置 / 尺寸的待落盘改动（窗口停稳后由 `commit_window_bounds` 记进内存里的
    /// prefs，还没写回 `prefs.json`）。
    pub(super) window_bounds_dirty: bool,
    /// 主窗口位置 / 尺寸「停稳后再记」的去抖计时器是否在跑。
    pub(super) window_bounds_save_active: bool,
    /// Pending model write requests waiting for approval, keyed by
    /// conversation id so two conversations asking at once both keep their card.
    pub pending_writes: HashMap<String, PendingWrites>,
    /// Pending model-requested requirement confirmations waiting for an answer,
    /// keyed by conversation id.
    pub pending_question: HashMap<String, PendingQuestion>,
    /// Generation counter for background workspace refreshes (remote targets
    /// gather everything over SSH off the UI thread; only the newest snapshot
    /// is applied).
    pub(super) ws_refresh_seq: u64,

    /// 顶栏「运行」下拉是否展开（开发者模式与普通模式共用同一个面板）。
    pub run_menu_open: bool,
    /// 顶栏右上角「外观」下拉是否展开（普通模式与代码页共用同一个菜单，任何页面都能切）。
    pub theme_menu_open: bool,
    /// 外观菜单里鼠标停着的那一行：界面先按它显示（预览），不写进 `prefs`；鼠标
    /// 移开或菜单收起就撤掉，只有点下去才落盘。
    pub theme_preview: Option<ThemeMode>,
    /// 系统菜单栏（macOS 顶部菜单栏）要不要重推一次：最近打开、外观、语言一变就置上，
    /// 下一次渲染把新的菜单推给平台（`App::sync_menu_bar`）。
    pub menus_dirty: bool,
    /// 运行面板左上角 Cargo 配置下拉（dev / release）是否展开；只在面板里用一次，
    /// 关面板 / 换工作区都会收起，不落盘（选中的配置本身在 `prefs.run_cargo_profile`）。
    pub run_profile_menu_open: bool,
    /// 可运行目标：按项目缓存，首次进入该项目对话时后台扫一次，换工作区作废。
    pub run_targets: RunTargetsState,
    /// 运行会话：目标 id → 会话句柄。规模上限 `run::MAX_RUN_SESSIONS`（8 个），
    /// 切工作区 / 退出应用时整体清空并停掉进程。
    pub runs: HashMap<String, RunHandle>,
    /// 展开了行内日志的目标 id（同时只展开一个，避免面板被多个日志撑高）。
    pub run_expanded_log: Option<String>,
    /// 目标检测的代数令牌：重扫 / 换工作区后旧的后台结果按它丢弃。
    pub(super) run_scan_seq: u64,
    /// 运行刷新 ticker 是否在跑（有会话活着时才起，全部退出后自己停）。
    pub(super) run_tick_active: bool,
    /// 上次目标检测的失败原因（远程工作区 SSH 扫不动时给面板一句提示）。
    pub run_scan_error: Option<String>,
    /// 远程工作区的端口转发（自动识别到的远端端口 + 手动输入的端口）。
    /// 换工作区 / 退出应用时整体丢掉（`ForwardProcess::drop` 杀掉 ssh -L）。
    pub run_forwards: Vec<ForwardProcess>,
    /// 手动添加转发的输入框（填远端端口，回车提交）。
    pub run_forward_input: Entity<InputState>,
    /// 端口转发的最近一条提示（成功 / 失败原因）。
    pub run_forward_note: Option<String>,
    /// 正在建立转发的远端端口（避免同端口重复起 ssh）。
    pub run_forward_pending: HashSet<u16>,
    /// 远端地址已认出、正等着转发建好再打开的远端端口。
    pub(super) run_pending_open: Option<u16>,

    /// "Open working directory" modal state.
    pub open_dir_open: bool,
    pub open_dir_input: Entity<InputState>,
    pub open_dir_error: Option<String>,
    /// When true the modal opens a remote directory (SSH) instead of local.
    pub open_dir_remote: bool,
    /// Selected saved host name for the remote open flow.
    pub open_dir_host: Option<String>,
    /// Remote directory browser state inside the open-dir modal.
    pub open_dir_browse_entries: Vec<(String, bool)>,
    pub open_dir_browse_dir: String,
    pub open_dir_browse_loading: bool,
    pub open_dir_browse_error: Option<String>,
    pub(super) open_dir_browse_seq: u64,
    /// 弹窗这次是给「未绑定项目的对话」挑远程工作区（不是打开远程工作目录）：
    /// 提交后把当前对话归入那个远端目录对应的远程项目，见
    /// `App::choose_conversation_workspace_remote_dialog`。
    pub open_dir_for_conversation: bool,

    pub ws: WorkspaceState,
    /// 语言服务（LSP）：按 server 分开的运行状态、已打开的文档、诊断与一键安装。
    pub lsp: crate::lsp::service::LanguageService,
    /// 语言服务 ticker 是否在跑（启动中 / 就绪 / 安装在跑时才起）。
    pub(super) lsp_tick_active: bool,
    /// 语言服务详情面板是否展开（点状态栏的「语言服务」或那个状态图标开合）。
    pub lsp_panel_open: bool,
    /// 一键安装卡片是否展开（开始安装时自动展开）。
    pub lsp_install_open: bool,
    /// 版本与更新：检查更新 / 下载安装包的运行时状态（设置 › 关于 › 版本与更新）。
    pub update: crate::app::update::UpdateState,
    pub git: GitState,
    /// 对话页右侧的「文件预览」面板（变更列表里点开的那个文件）。
    pub preview: FilePreview,
    pub remote: RemoteState,

    pub preview_server: Option<preview::StaticServer>,
    pub preview_url: Option<String>,
    /// The docked browser panel (preview / documents / web). `None` while the
    /// right-hand dock is closed; dropping the entity releases its WebView.
    pub browser: Option<Entity<BrowserPanel>>,
    /// 打开着的应用界面（右侧面板的「应用页签」）：应用 id + 它自己的 WebView。
    /// 与 `browser` 一样「关闭即释放」，换页签或收起面板就没这一份。
    pub app_view: Option<AppView>,
    /// 独立预览窗口（附着 ↔ 独立切换的另一半）。与 `browser` 互斥：切换是「搬走」
    /// 而不是「两边各留一份」，所以 `browser` 与 `preview_window` 至多一个非空。
    pub preview_window: Option<preview::DetachedPreview>,
    /// 独立预览窗正在开（`open_window` 是异步的）：期间不重复开第二个。
    pub preview_opening: bool,
    /// 主窗的窗口句柄：独立预览窗的「返回对话」要把它带回前台。
    pub main_window: Option<AnyWindowHandle>,
    /// 独立窗要求附着回主窗：创建停靠面板要主窗的 `Window`，所以先记下标签快照，
    /// 在主窗渲染时（`render` 拿得到 `&mut Window`）重建。
    pub preview_dock_pending: Option<preview::PanelSnapshot>,
    /// 「选择元素」选中的元素（`preview::PickedElement`）：写成一行塞进对话输入框要
    /// 主窗的 `Window`，而停靠 / 独立窗的事件回调里都拿不到它，所以先记在这里，
    /// 由主窗渲染消费（`flush_picked_element`）。
    pub picked_element_pending: Option<preview::PickedElement>,
    /// dev 模式下用 ⌘⌥I 拾取的 aiapp 自己的界面元素（`app::AppElement`）：同样要
    /// 主窗的 `Window` 才能写进输入框，所以也先记在这里，由主窗渲染
    /// （`flush_picked_app_element`）消费。
    pub app_element_pending: Option<crate::app::AppElement>,
    /// 独立预览窗的最新尺寸：用户关窗那一刻由窗口回填，宿主写回 `prefs`。
    pub preview_window_size: Rc<Cell<(f32, f32)>>,
    /// 消息内「产物引用」的渲染缓存：键 = 正文内容键（`preview::links::content_key`），
    /// 值 = 这条正文里命中的产物条目（`browser_artifacts` 的相对路径）。渲染每帧都会
    /// 查一次，命中就省掉一遍整段正文的扫描。规模上限 `preview::links::MEMO_CAP`
    /// （256 条，超限整表清空）；产物清单重扫（`refresh_browser_lists`）与切工作区时
    /// 一并清空，所以释放时机明确、不会留下指向旧清单的条目。
    pub artifact_link_memo: RefCell<HashMap<u64, Vec<String>>>,

    pub settings_selected: usize,
    pub settings_author_name: Entity<InputState>,
    pub settings_author_email: Entity<InputState>,
    pub settings_branch: Entity<InputState>,

    /// Model provider settings (editable list + editor).
    pub settings_model_selected: String,
    pub settings_model_name: Entity<InputState>,
    pub settings_model_provider: Entity<InputState>,
    pub settings_model_base_url: Entity<InputState>,
    pub settings_model_api_key: Entity<InputState>,
    pub settings_model_model: Entity<InputState>,
    pub settings_model_list: Vec<String>,
    /// 「可用模型」下拉是否展开着：获取到模型列表后那些模型收进一个下拉里多选，
    /// 不再平铺成一大片标签。
    pub settings_model_dropdown_open: bool,
    pub settings_model_fetching: bool,
    pub settings_model_fetch_status: Option<Result<String, String>>,
    pub settings_model_testing: bool,
    pub settings_model_test_status: Option<Result<String, String>>,
    /// 「可用模型」里每个模型的探测结果（键是模型名）：正在测 / 测通了 / 没测通。
    /// 勾选前先测一次，只有 `Passed` 才会被勾上；改地址、改 Key、换配置时整表清空。
    pub settings_model_probes: HashMap<String, ModelProbe>,
    /// 排队等测的模型（点一个是 1 个，「全选」是一队，逐个测）。
    pub settings_model_probe_queue: VecDeque<String>,
    /// 正在向服务端发请求的这个模型名（`None` = 当前没有在测）。
    pub settings_model_probe_active: Option<String>,
    /// 这一批探测的进度：`(已测完, 总数)`；`None` = 没有在测。
    pub settings_model_probe_progress: Option<(usize, usize)>,
    /// 探测批次号：清空探测状态时自增，用来丢掉还在路上的旧结果。
    pub(super) settings_model_probe_seq: u64,
    /// Last API-key storage error (keychain / credentials file); never contains the key.
    pub settings_model_key_error: Option<String>,
    /// Generation counter used to debounce keychain writes while typing.
    pub(super) settings_model_key_seq: u64,

    /// 设置 → 连接器：正在填连接表单的连接器 id（`None` = 没在填）。
    pub settings_connector_draft: Option<String>,
    pub settings_connector_target: Entity<InputState>,
    pub settings_connector_secret: Entity<InputState>,
    /// 连接表单的报错（缺字段 / 凭据写不进去），不含凭据本身。
    pub settings_connector_error: Option<String>,

    /// 设置 → 智能体：当前选中的档案 id（`None` = 内置的通用助手）。
    pub settings_agent_selected: Option<String>,
    /// 设置 → 智能体：正在编辑的是一个还没保存过的新档案（保存 = 新建）。
    pub settings_agent_new: bool,
    /// 设置 → 智能体：正在编辑的档案快照（结构化字段；文字字段在下面这几个输入框里）。
    pub settings_agent_draft: crate::core::prefs::AgentProfile,
    pub settings_agent_name: Entity<InputState>,
    pub settings_agent_desc: Entity<InputState>,
    pub settings_agent_prompt: Entity<TextareaState>,
    pub settings_agent_program: Entity<InputState>,
    pub settings_agent_args: Entity<InputState>,
    pub settings_agent_workdir: Entity<InputState>,
    pub settings_agent_env: Entity<TextareaState>,
    pub settings_agent_timeout: Entity<InputState>,
    /// 设置 → 智能体：外部 CLI 的检测 / 测试结果（成功与否 + 一句说明）。
    pub settings_agent_status: Option<(bool, String)>,
    pub settings_agent_testing: bool,
    /// 设置 → 智能体：编辑器顶部的一句提示（如「已从预设添加」）。
    pub settings_agent_notice: Option<String>,

    pub _subscriptions: Vec<Subscription>,
}

/// 哪个可拖动分栏的宽度要写回 `prefs`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitWidth {
    /// 开发者模式左侧栏（聊天列表 / 文件树 / Git）。
    DevSidebar,
    /// 普通模式左侧导航栏。
    NormalSidebar,
    /// 工作台右侧的 AI 对话面板。
    AiPanel,
    /// 开发者模式内容区右侧的浏览器（预览）面板。
    Browser,
    /// 对话页右侧的「文件预览」面板。
    Preview,
}
