//! 智能体档案：内置的通用助手 + 自定义档案（设置 → 智能体），以及对话里按对话选
//! 智能体的动作。
//!
//! 档案分两种运行方式（[`AgentKind`]）：
//! * **内置模型**：还是客户端自己的模型循环，只是换一份系统提示、一张工具白名单、
//!   默认模型 / 权限 / 技能；
//! * **外部 CLI**：每条消息交给本机的一个命令行智能体（Codex、Claude Code…）执行
//!   （见 [`crate::agent::cli`]）。
//!
//! 对话里选的智能体记在 `Conversation::agent_id`，切换只影响下一条消息。

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::shell::{set_input, set_textarea};
use super::state::App;
use crate::agent::cli;
use crate::chat;
use crate::chat::PermissionMode;
use crate::core::prefs::{self, AgentKind, AgentProfile, CliConfig};

/// 开发者设置里「智能体」那一项的导航下标（`views::settings::render` 的 `settings_selected`）。
pub(crate) const SETTINGS_AGENTS: usize = 10;

/// 智能体档案里可选的工具：工具名 + 列表里显示的一句中文说明。
pub(crate) const AGENT_TOOLS: [(&str, &str); 9] = [
    ("list_files", "列目录"),
    ("read_file", "读文件"),
    ("edit_file", "改文件"),
    ("write_file", "写文件"),
    ("run_command", "跑命令"),
    ("update_plan", "执行计划"),
    ("request_confirmation", "需求确认"),
    ("project_items", "记需求待办"),
    ("remember_project_capability", "沉淀能力"),
];

/// 内置的通用助手：不在 `prefs.agents` 里，永远存在，字段不可改。
pub(crate) fn builtin_agent() -> AgentProfile {
    AgentProfile {
        id: String::new(),
        name: crate::ui::i18n::tr("通用助手", "Assistant").to_string(),
        hue: prefs::AGENT_HUES[0],
        desc: crate::ui::i18n::tr(
            "使用对话里选的模型与权限，工具集跟随对话设置",
            "Uses the chat's model and permission; tools follow the chat settings",
        )
        .to_string(),
        kind: AgentKind::Model,
        ..AgentProfile::default()
    }
}

/// 对话里的智能体选择器 / 设置页列表里的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentChoice {
    /// `None` = 内置的通用助手。
    pub id: Option<String>,
    pub name: String,
    pub hue: u32,
    pub kind: AgentKind,
    pub desc: String,
    /// 列表里那一行的小字（`内置模型 · deepseek-chat` / `外部 CLI · codex`）。
    pub subtitle: String,
    /// 外部 CLI 能不能在本机找到（模型型是 `None`）。
    pub installed: Option<bool>,
}

impl App {
    /// 这条对话选的智能体档案（`None` = 内置通用助手，或存的 id 已被删掉）。
    pub(crate) fn conversation_agent(&self, conversation_id: &str) -> Option<AgentProfile> {
        let id = self.chat.conversation(conversation_id)?.agent_id.as_deref()?;
        self.prefs.agent(id).cloned()
    }

    /// 这条对话实际在用的档案：存的 id 已删 / 没选就是内置的通用助手。
    pub(crate) fn effective_agent(&self, conversation_id: &str) -> AgentProfile {
        self.conversation_agent(conversation_id)
            .unwrap_or_else(builtin_agent)
    }

    /// 这条对话的工具白名单：模型型档案显式列了工具时是 `Some(名单)`，否则 `None`
    /// （默认工具集，按权限 / 模式生成）。
    pub(crate) fn agent_allowed_tools(&self, conversation_id: &str) -> Option<Vec<String>> {
        let agent = self.conversation_agent(conversation_id)?;
        if agent.kind != AgentKind::Model || !agent.tools_explicit || agent.tools.is_empty() {
            return None;
        }
        Some(agent.tools.clone())
    }

    /// 切换这条对话的智能体（`""` / 空 = 内置的通用助手）：按对话存进
    /// chat_store.json，重启后还在。模型型档案的默认模型、默认权限、技能一并应用到
    /// 这条对话（对话里仍可临时改）；正在跑的那一轮用的是出发时捕获的配置，所以切换
    /// 在发送下一条消息时才生效。
    pub(crate) fn set_conversation_agent(
        &mut self,
        conversation_id: &str,
        agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        let agent_id = agent_id.trim().to_string();
        let agent = if agent_id.is_empty() {
            None
        } else {
            match self.prefs.agent(&agent_id).cloned() {
                Some(agent) => Some(agent),
                // 存的 id 查不到（已删掉）：什么都不改，别把对话留在一个不存在的档案上。
                None => return,
            }
        };
        // 要应用到对话上的默认值先算出来（之后才借 `self.chat` 的可变引用）。
        let mut model: Option<(String, Option<String>)> = None;
        let mut permission: Option<PermissionMode> = None;
        let mut skills: Option<Vec<String>> = None;
        if let Some(agent) = agent.as_ref() {
            if agent.kind == AgentKind::Model {
                if let Some(model_id) = agent.model_id.as_deref() {
                    if let Some(config) = self.prefs.models.iter().find(|m| m.id == model_id) {
                        let name = agent
                            .model_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty() && config.model_enabled(name))
                            .map(str::to_string);
                        model = Some((config.id.clone(), name));
                    }
                }
                permission = agent.permission;
                if agent.skills_explicit {
                    skills = Some(agent.skills.clone());
                }
            }
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        conv.agent_id = agent.map(|agent| agent.id);
        if let Some((model_id, model_name)) = model {
            conv.model_id = Some(model_id);
            conv.model_name = model_name;
        }
        if let Some(permission) = permission {
            conv.permission = permission;
        }
        if let Some(skills) = skills {
            conv.skills = skills;
            conv.skills_explicit = true;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 对话里的智能体选择器 / 设置页列表的全部选项：内置的通用助手排第一，后面是
    /// `prefs.agents` 里的档案（保持创建顺序）。
    pub(crate) fn agent_choices(&self) -> Vec<AgentChoice> {
        let mut out = Vec::new();
        let builtin = builtin_agent();
        out.push(AgentChoice {
            id: None,
            name: builtin.name.clone(),
            hue: builtin.hue,
            kind: AgentKind::Model,
            desc: builtin.desc.clone(),
            subtitle: crate::ui::i18n::tr("内置模型 · 跟随对话", "Built-in model · follows the chat")
                .to_string(),
            installed: None,
        });
        for agent in &self.prefs.agents {
            out.push(self.agent_choice_of(agent));
        }
        // 列表按「内置 → 自定义（内置模型）→ 外部 CLI」分组排：分组是一次遍历里
        // 靠相邻项换组切换的，这里排一下序保证同名分组的行挨在一起。
        out.sort_by_key(|choice| match (&choice.id, choice.kind) {
            (None, _) => 0u8,
            (Some(_), AgentKind::Model) => 1,
            (Some(_), AgentKind::Cli) => 2,
        });
        out
    }

    /// 一个档案在选择器里那一行：按它的运行方式拼出小字与安装状态。
    pub(crate) fn agent_choice_of(&self, agent: &AgentProfile) -> AgentChoice {
        let (subtitle, installed) = match agent.kind {
            AgentKind::Model => {
                let model = agent
                    .model_id
                    .as_deref()
                    .and_then(|id| self.prefs.models.iter().find(|m| m.id == id))
                    .map(|config| match agent.model_name.as_deref().map(str::trim) {
                        Some(name) if !name.is_empty() => format!("{} · {name}", config.name),
                        _ => config.model.clone(),
                    })
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| {
                        crate::ui::i18n::tr("跟随对话模型", "Follows the chat model").to_string()
                    });
                (
                    format!("{} · {model}", crate::ui::i18n::tr("自定义", "Custom")),
                    None,
                )
            }
            AgentKind::Cli => {
                let program = agent.program();
                let installed = cli::locate(program).is_some();
                let label = if program.is_empty() {
                    crate::ui::i18n::tr("未填可执行文件", "No executable").to_string()
                } else {
                    program.to_string()
                };
                (format!("外部 CLI · {label}"), Some(installed))
            }
        };
        AgentChoice {
            id: Some(agent.id.clone()),
            name: agent.name.clone(),
            hue: agent.hue,
            kind: agent.kind,
            desc: agent.desc.clone(),
            subtitle,
            installed,
        }
    }

    // ---------------------------------------------------------------------
    // 设置 → 智能体：选中 / 新建 / 复制 / 保存 / 删除
    // ---------------------------------------------------------------------

    /// 设置 → 智能体：选中一个档案（`None` = 内置的通用助手），把字段填进编辑器。
    pub(crate) fn select_agent_for_edit(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_agent_status = None;
        self.settings_agent_testing = false;
        let profile = id
            .filter(|id| !id.trim().is_empty())
            .and_then(|id| self.prefs.agent(id).cloned());
        match profile {
            Some(profile) => {
                self.settings_agent_selected = Some(profile.id.clone());
                self.settings_agent_new = false;
                self.load_agent_editor(&profile, window, cx);
            }
            // 内置的通用助手 / 已删掉的 id：编辑器显示内置说明，没有可改的字段。
            None => {
                self.settings_agent_selected = None;
                self.settings_agent_new = false;
            }
        }
        cx.notify();
    }

    /// 新建一个档案草稿（还没写进 `prefs`，点「保存」才落盘）。
    pub(crate) fn new_agent_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.prefs.fresh_agent_id();
        let profile = AgentProfile {
            id,
            ..AgentProfile::default()
        };
        self.settings_agent_selected = Some(profile.id.clone());
        self.settings_agent_new = true;
        self.settings_agent_status = None;
        self.settings_agent_testing = false;
        self.load_agent_editor(&profile, window, cx);
        cx.notify();
    }

    /// 把当前选中的档案复制一份（新 id、名字加「副本」），同样等「保存」才落盘。
    pub(crate) fn duplicate_agent_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.prefs.fresh_agent_id();
        let mut profile = self.settings_agent_draft.clone();
        profile.id = id;
        profile.name = format!(
            "{} {}",
            profile.name.trim(),
            crate::ui::i18n::tr("副本", "copy")
        );
        self.settings_agent_selected = Some(profile.id.clone());
        self.settings_agent_new = true;
        self.settings_agent_status = None;
        self.settings_agent_testing = false;
        self.load_agent_editor(&profile, window, cx);
        cx.notify();
    }

    /// 把编辑器里的字段写进 `prefs.agents` 并落盘。名字为空时把输入框写回「新智能体」。
    pub(crate) fn save_agent_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.settings_agent_selected.clone() else {
            return;
        };
        let profile = self.agent_profile_from_editor(&*cx);
        if profile.id != selected {
            return;
        }
        let mut profile = profile;
        if profile.name.trim().is_empty() {
            profile.name = crate::ui::i18n::tr("新智能体", "New agent").to_string();
            set_input(&self.settings_agent_name, &profile.name, window, cx);
        }
        let stored = AgentProfile {
            name: profile.name.trim().to_string(),
            desc: profile.desc.trim().to_string(),
            prompt: profile.prompt.trim().to_string(),
            cli: CliConfig {
                program: profile.cli.program.trim().to_string(),
                args: profile.cli.args.trim().to_string(),
                workdir: profile.cli.workdir.trim().to_string(),
                env: profile
                    .cli
                    .env
                    .iter()
                    .map(|entry| entry.trim().to_string())
                    .filter(|entry| entry.contains('=') && !entry.starts_with('='))
                    .collect(),
                timeout_secs: profile.cli.timeout_secs.max(1),
                remember_session: profile.cli.remember_session,
            },
            ..profile
        };
        self.prefs.upsert_agent(stored.clone());
        let _ = prefs::save_prefs(&self.prefs);
        self.settings_agent_new = false;
        self.settings_agent_draft = stored;
        cx.notify();
    }

    /// 删掉一个档案：从 `prefs` 里移除、落盘，并把所有指向它的对话回落到内置的
    /// 通用助手（对话本身与记录保留）。
    pub(crate) fn delete_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.prefs.remove_agent(id) {
            return;
        }
        let _ = prefs::save_prefs(&self.prefs);
        let mut touched = false;
        touched |= self.chat.drop_agent(id);
        if self.settings_agent_selected.as_deref() == Some(id) {
            self.settings_agent_selected = None;
            self.settings_agent_new = false;
        }
        self.settings_agent_status = None;
        if touched {
            self.mark_chat_dirty(cx);
        }
        cx.notify();
    }

    /// 切换编辑中的档案运行方式（内置模型 / 外部 CLI）。
    pub(crate) fn set_agent_kind(&mut self, kind: AgentKind, cx: &mut Context<Self>) {
        if self.settings_agent_draft.kind == kind {
            return;
        }
        self.settings_agent_draft.kind = kind;
        self.settings_agent_status = None;
        cx.notify();
    }

    /// 切换编辑中的档案标识色。
    pub(crate) fn set_agent_hue(&mut self, hue: u32, cx: &mut Context<Self>) {
        if self.settings_agent_draft.hue == hue {
            return;
        }
        self.settings_agent_draft.hue = hue;
        cx.notify();
    }

    /// 勾 / 取消编辑中的档案的一个可用工具。第一次勾选 / 取消时把当前可见的默认工具
    /// 作为白名单的起点（`tools_explicit = true`），之后按白名单来。
    pub(crate) fn toggle_agent_tool(&mut self, name: &str, cx: &mut Context<Self>) {
        let draft = &mut self.settings_agent_draft;
        if !draft.tools_explicit {
            draft.tools = AGENT_TOOLS.iter().map(|(tool, _)| tool.to_string()).collect();
            draft.tools_explicit = true;
        }
        if let Some(index) = draft.tools.iter().position(|tool| tool == name) {
            draft.tools.remove(index);
        } else {
            draft.tools.push(name.to_string());
        }
        // 勾回来的顺序按面板里的固定顺序排，存出来的名单稳定。
        let order: Vec<String> = AGENT_TOOLS
            .iter()
            .map(|(tool, _)| tool.to_string())
            .collect();
        draft.tools.sort_by_key(|tool| {
            order
                .iter()
                .position(|item| item == tool)
                .unwrap_or(order.len())
        });
        cx.notify();
    }

    /// 把编辑中的档案的可用工具恢复成默认工具集（清掉白名单）。
    pub(crate) fn reset_agent_tools(&mut self, cx: &mut Context<Self>) {
        self.settings_agent_draft.tools_explicit = false;
        self.settings_agent_draft.tools.clear();
        cx.notify();
    }

    /// 设定编辑中的档案的默认模型（点已选中的那一项 = 取消指定，跟随对话里的模型）。
    pub(crate) fn set_agent_model(
        &mut self,
        model_id: Option<&str>,
        model_name: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let draft = &mut self.settings_agent_draft;
        match model_id {
            Some(id) if !id.trim().is_empty() => {
                if draft.model_id.as_deref() == Some(id) && draft.model_name.as_deref() == model_name {
                    draft.model_id = None;
                    draft.model_name = None;
                } else {
                    draft.model_id = Some(id.to_string());
                    draft.model_name = model_name
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string);
                }
            }
            _ => {
                draft.model_id = None;
                draft.model_name = None;
            }
        }
        cx.notify();
    }

    /// 设定编辑中的档案的默认权限（`None` = 跟随对话里选的权限）。
    pub(crate) fn set_agent_permission(
        &mut self,
        permission: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        self.settings_agent_draft.permission = permission;
        cx.notify();
    }

    /// 勾 / 取消编辑中的档案挂的一个技能。和工具一样：第一次勾选时把白名单标为显式。
    pub(crate) fn toggle_agent_skill(&mut self, id: &str, cx: &mut Context<Self>) {
        let draft = &mut self.settings_agent_draft;
        draft.skills_explicit = true;
        if let Some(index) = draft.skills.iter().position(|skill| skill == id) {
            draft.skills.remove(index);
        } else {
            draft.skills.push(id.to_string());
        }
        cx.notify();
    }

    /// 开关编辑中的档案的「记住会话」（多轮续跑）。
    pub(crate) fn toggle_agent_remember_session(&mut self, cx: &mut Context<Self>) {
        self.settings_agent_draft.cli.remember_session =
            !self.settings_agent_draft.cli.remember_session;
        cx.notify();
    }

    /// 用编辑器里的输入框内容把档案拼出来（保存 / 检测 / 测试都用它）。
    fn agent_profile_from_editor(&self, cx: &Context<Self>) -> AgentProfile {
        let mut profile = self.settings_agent_draft.clone();
        profile.name = self.settings_agent_name.read(cx).value().to_string();
        profile.desc = self.settings_agent_desc.read(cx).value().to_string();
        profile.prompt = self.settings_agent_prompt.read(cx).value().to_string();
        profile.cli.program = self.settings_agent_program.read(cx).value().to_string();
        profile.cli.args = self.settings_agent_args.read(cx).value().to_string();
        profile.cli.workdir = self.settings_agent_workdir.read(cx).value().to_string();
        profile.cli.env = self
            .settings_agent_env
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        profile.cli.timeout_secs = self
            .settings_agent_timeout
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|secs| *secs > 0)
            .unwrap_or_else(|| {
                if self.settings_agent_draft.cli.timeout_secs == 0 {
                    cli::DEFAULT_TIMEOUT_SECS
                } else {
                    self.settings_agent_draft.cli.timeout_secs
                }
            });
        profile
    }

    /// 检测 / 测试外部 CLI（后台跑 `--version`，结果写进 `settings_agent_status`）。
    /// `test` 为 `true` 是「测试连接」，否则是「重新检测」——两者跑的是同一件事，
    /// 只是结果里的话术不同。
    pub(crate) fn check_agent_cli(&mut self, test: bool, cx: &mut Context<Self>) {
        if self.settings_agent_testing {
            return;
        }
        let program = self
            .settings_agent_program
            .read(cx)
            .value()
            .trim()
            .to_string();
        let selected = self.settings_agent_selected.clone();
        if program.is_empty() {
            self.settings_agent_status = Some((
                false,
                crate::ui::i18n::tr("请先填写可执行文件", "Fill in the executable first").to_string(),
            ));
            cx.notify();
            return;
        }
        self.settings_agent_testing = true;
        self.settings_agent_status = None;
        let program_for_task = program.clone();
        let task = cx.background_spawn(async move { cli::detect(&program_for_task) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_agent_selected != selected {
                    return;
                }
                this.settings_agent_testing = false;
                this.settings_agent_status = Some(match result {
                    Some(found) => {
                        let version = if found.version.is_empty() {
                            crate::ui::i18n::tr("版本未知", "version unknown").to_string()
                        } else {
                            found.version.clone()
                        };
                        let text = if test {
                            crate::trf!(
                                "测试通过：{version}（{}）",
                                "Test passed: {version} ({})",
                                found.path.display()
                            )
                        } else {
                            crate::trf!(
                                "已检测到 {version} · {}",
                                "Found {version} · {}",
                                found.path.display()
                            )
                        };
                        (true, text)
                    }
                    None => (
                        false,
                        crate::trf!(
                            "没找到这个可执行文件：{program}。检查拼写，或填绝对路径",
                            "Executable not found: {program}. Check the spelling or use an absolute path"
                        ),
                    ),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 外部 CLI 智能体的一轮：把（最近的对话记录 + 当前请求）交给本机命令行进程，
    /// 输出流式显示在对话里。标题按第一行兜底（外部 CLI 不生成标题）。
    pub(crate) fn dispatch_cli_turn(
        &mut self,
        conversation_id: String,
        agent: AgentProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        let prompt = self.cli_prompt_for(&conversation_id, &agent);
        let target = self.ws.target();
        let first_text = self
            .chat
            .conversation(&conversation_id)
            .and_then(super::chat::last_user_text)
            .unwrap_or_default();
        let (permission, mode) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            if conv.title_is_placeholder() {
                conv.title = chat::title_from_text(&first_text);
            }
            conv.updated_at = now;
            (conv.permission, conv.mode)
        };
        // `launch_agent_turn` 的 `config` 只用于确认卡片续跑（外部 CLI 不走那一步）：
        // 没有配置好的模型时用默认值兜底，不让「没配模型」挡住外部 CLI 智能体。
        let config = self
            .model_config_for_conversation(&conversation_id)
            .unwrap_or_default();
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.mark_chat_dirty(cx);
        let root = target.local_path().map(|path| path.to_path_buf());
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            permission,
            mode,
            None,
            move |cancel, progress| {
                crate::agent::cli::run(&agent, root.as_deref(), &prompt, cancel, progress)
            },
            window,
            cx,
        );
    }

    /// 外部 CLI 一轮的提示词：附加说明（写在前面）→ 最近几轮记录（「记住会话」时）→
    /// 当前请求（用户勾选的需求 / 待办附在后面）。
    fn cli_prompt_for(&self, conversation_id: &str, agent: &AgentProfile) -> String {
        let Some(conv) = self.chat.conversation(conversation_id) else {
            return String::new();
        };
        let mut out = String::new();
        let extra = agent.prompt.trim();
        if !extra.is_empty() {
            out.push_str(extra);
            out.push_str("\n\n");
        }
        let last_user = conv
            .messages
            .iter()
            .rposition(|msg| msg.role == chat::Role::User);
        if agent.cli.remember_session {
            let mut lines: Vec<String> = Vec::new();
            for (index, msg) in conv.messages.iter().enumerate() {
                if Some(index) == last_user {
                    continue;
                }
                let text = msg.text.trim();
                if text.is_empty() {
                    continue;
                }
                let who = match msg.role {
                    chat::Role::User => crate::ui::i18n::tr("用户", "user"),
                    chat::Role::Ai => crate::ui::i18n::tr("助手", "assistant"),
                };
                let clipped: String = text.chars().take(1200).collect();
                lines.push(format!("{who}: {clipped}"));
            }
            let keep = 8.min(lines.len());
            let lines = &lines[lines.len() - keep..];
            if !lines.is_empty() {
                out.push_str(crate::ui::i18n::tr(
                    "对话记录（之前的几轮）：\n",
                    "Conversation so far (earlier turns):\n",
                ));
                out.push_str(&lines.join("\n"));
                out.push_str("\n\n");
            }
        }
        out.push_str(crate::ui::i18n::tr("当前请求：\n", "Current request:\n"));
        if let Some(msg) = last_user.and_then(|index| conv.messages.get(index)) {
            out.push_str(msg.text.trim());
            out.push_str(&super::prompt::items_note(&msg.items));
        }
        out
    }

    /// 把编辑器里的字段填进输入框，并把结构化字段存成草稿。
    fn load_agent_editor(
        &mut self,
        profile: &AgentProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_input(&self.settings_agent_name, &profile.name, window, cx);
        set_input(&self.settings_agent_desc, &profile.desc, window, cx);
        set_textarea(&self.settings_agent_prompt, &profile.prompt, window, cx);
        set_input(&self.settings_agent_program, profile.program(), window, cx);
        set_input(&self.settings_agent_args, &profile.cli.args, window, cx);
        set_input(&self.settings_agent_workdir, &profile.cli.workdir, window, cx);
        set_textarea(
            &self.settings_agent_env,
            &profile.cli.env.join("\n"),
            window,
            cx,
        );
        set_input(
            &self.settings_agent_timeout,
            &profile.cli.timeout_secs.max(1).to_string(),
            window,
            cx,
        );
        self.settings_agent_draft = profile.clone();
    }
}
