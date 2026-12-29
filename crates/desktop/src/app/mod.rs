//! 根应用状态与动作：普通模式与开发者工作台共用的状态与动作实现。
//!
//! 一个视图（`App`）拥有整个原生外壳，WebView 预览窗口按需作为独立 GPUI 窗口打开。
//! 实现按职责拆到同级子模块，每个子模块各写自己的 `impl App` 块；对外仍统一通过
//! `crate::app::*` 使用。
//!
//! 各子模块：
//! * `apps`：应用与插件：装 / 卸 / 启用 / 禁用 / 升级 / 改打开位置与列表刷新
//! * `attachments`：对话附件：拖进来 / 选进来的图片与文件挂到输入框，文件夹当工作区
//! * `capture`：项目能力沉淀：快照、落盘记账、撤销与项目详情页的「能力」tab 动作
//! * `chat`：会话与消息输入：列表、草稿、搜索、删除
//! * `confirm`：待批准写操作与需求确认
//! * `connectors`：连接器（外部服务）：去连接、连接 / 断开的动作
//! * `files`：打开文件：菜单 / 拖放 / 命令行 / 最近打开
//! * `git`：Git 与 AI 补丁
//! * `inspector`：dev 模式下拾取 aiapp 自己的界面元素（GPUI 侧，⌘⌥I）
//! * `items`：项目需求与待办（项目详情 tab、对话里勾选、AI 记入条目的记账与撤销）
//! * `lsp`：语言服务（LSP）：起停、文档同步、诊断上屏与一键安装
//! * `menu`：菜单栏（文件 / 编辑 / 视图 / 窗口 / 帮助）与菜单动作
//! * `models`：模型配置与凭据
//! * `onboarding`：初始引导：职业问卷与按职业挑的快捷内容
//! * `preview`：预览服务与内置浏览器面板
//! * `project`：项目详情页与项目级动作
//! * `prompt`：模型请求上下文与消息拼装
//! * `remote`：远程（SSH）：主机、连接、远端终端与端口转发
//! * `run`：快捷运行：运行目标的后台检测、运行 / 停止与自动打开预览
//! * `settings`：偏好设置：语言、主题、模式与各类开关
//! * `shell`：构造 / 渲染 / 退出等外壳与窗口动作
//! * `state`：`App` 与配套状态类型（界面路由、运行时状态、常量）
//! * `team`：团队协作与群聊
//! * `team_login`：团队登录模式：组织服务连通检测、登录 / 退出与账号授权状态
//! * `turn`：模型回合生命周期：启动、进度、收尾、自动重试
//! * `update`：版本与更新：检查更新、下载安装包与下载源 / 通道开关
//! * `workspace`：工作区、文件树、标签页、终端与打开目录弹窗

mod agents;
mod apps;
mod attachments;
mod capture;
mod chat;
mod confirm;
mod connectors;
mod files;
mod git;
mod inspector;
mod items;
mod lsp;
mod menu;
mod models;
mod onboarding;
mod preview;
mod project;
mod prompt;
mod remote;
mod run;
mod settings;
mod shell;
mod state;
mod team;
mod team_login;
mod turn;
mod update;
mod workspace;
#[cfg(test)]
mod tests;

// 出口保持不变：`crate::app::*` 仍能看到状态类型与全部自由函数。
pub(crate) use self::agents::*;
pub(crate) use self::apps::*;
pub(crate) use self::attachments::*;
pub(crate) use self::capture::*;
pub(crate) use self::chat::*;
pub(crate) use self::confirm::*;
pub(crate) use self::connectors::*;
pub(crate) use self::files::*;
pub(crate) use self::git::*;
pub(crate) use self::inspector::*;
pub(crate) use self::items::*;
pub(crate) use self::lsp::*;
pub(crate) use self::menu::*;
pub(crate) use self::models::*;
pub(crate) use self::onboarding::*;
pub(crate) use self::preview::*;
pub(crate) use self::project::*;
pub(crate) use self::prompt::*;
pub(crate) use self::remote::*;
pub(crate) use self::run::*;
pub(crate) use self::settings::*;
pub(crate) use self::shell::*;
pub(crate) use self::state::*;
pub(crate) use self::team::*;
pub(crate) use self::team_login::*;
pub(crate) use self::turn::*;
pub(crate) use self::update::*;
pub(crate) use self::workspace::*;
