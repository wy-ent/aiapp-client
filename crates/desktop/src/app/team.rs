//! 团队协作：项目成员、员工名单与群聊。
//!
//! 团队开关、成员挑选与建群都在这里，成员名单最终折成 agent 的 `Teammate` 列表交给
//! `turn` 使用。

use std::sync::atomic::AtomicBool;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation};
use crate::core::prefs::{ModelConfig, UiMode};
use crate::workspace::target::WorkspaceTarget;
use super::prompt::CONTEXT_ESTIMATE_CACHE;
use super::state::{Activity, AiMessage, App, ChatMode, DevTab, TeamGroupDraft};

/// Effective 团队协作 state of one conversation: AI 团队模式 runs the whole
/// team no matter what the chat picked, the other two interface modes only run
/// the members this chat named.
pub(crate) fn team_collab_effective(mode: UiMode, picked: usize) -> bool {
    mode.forces_team_collab() || picked > 0
}

/// One team member as the agent side wants it (owned strings, so the roster can
/// travel to the agent thread).
pub(crate) fn teammate_of(member: &chat::TeamMember) -> crate::agent::team::Teammate {
    crate::agent::team::Teammate {
        id: member.id.to_string(),
        name: member.name().to_string(),
        role: member.role().to_string(),
        desc: member.desc().to_string(),
    }
}

/// Every AI team member the project has enabled, in roster order.
pub(crate) fn team_roster_of(project: &chat::Project) -> Vec<crate::agent::team::Teammate> {
    project
        .team
        .active_members()
        .into_iter()
        .map(teammate_of)
        .collect()
}

/// Run one agent turn, optionally prefixed by a 团队协作 pass over `roster`.
///
/// The team phase is parallel and read-only (see [`crate::agent::team`]): every
/// member inspects the request in its own context, then their findings are
/// merged into the lead agent's user turn and the normal loop takes over with
/// the conversation's real permission / mode — writing files still goes through
/// the confirmation card, path locks and CAS checks.
///
/// `lead` 是这一轮协作的组长（[`collab_lead`]）：成员的汇报并入之后由它声明
/// 发言人，状态行的每一句进度都带上它的头像与名字（`姓名 · 角色`），不是一句
/// 没有署名的「正在调用模型（第 18 轮 · deepseek-chat）…」。没有协作成员时是 `None`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_turn_with_team(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    live: chat::LivePermission,
    mode: ChatMode,
    messages: Vec<serde_json::Value>,
    roster: &[crate::agent::team::Teammate],
    lead: Option<&crate::agent::team::Teammate>,
    chinese: bool,
    capture: crate::agent::capture::CaptureContext,
    allowed_tools: Option<Vec<String>>,
    cancel: &AtomicBool,
    progress: &crate::agent::ProgressSink,
) -> Result<crate::agent::AgentResult, String> {
    let tools = crate::agent::agent_tool_definitions_filtered(
        live.get(),
        mode,
        allowed_tools.as_deref(),
    );
    let mut messages =
        crate::agent::compact_messages_if_needed(config, messages, &tools, cancel, progress);
    // 成员的汇报既是给主 agent 的输入，也是这位员工在对话里说的话：作为员工消息
    // 交回去（`group_messages`），落进记录后聊天区就能看到「谁说了什么」和头像。
    let mut spoken: Vec<crate::agent::team::GroupMessage> = Vec::new();
    if !roster.is_empty() {
        let reports = crate::agent::team::run_members(
            scope, config, target, &messages, cancel, progress, roster, chinese,
        );
        crate::agent::team::merge_reports(&mut messages, &reports, chinese);
        spoken = reports
            .into_iter()
            .filter(|report| !report.failed() && !report.text.trim().is_empty())
            .map(|report| crate::agent::team::GroupMessage {
                member: report.member,
                text: report.text,
                plan: report.plan,
            })
            .collect();
    }
    // 成员调研完了，接下来由组长带着大家的结论落地执行：先声明一次发言人，之后
    // 这一轮的「正在调用模型（第 N 轮）…」「正在执行 …」都挂在组长名下，状态行
    // 带上组长的头像与名称（与员工群聊里组长接手时同一套口径）。
    if let Some(lead) = lead {
        progress(crate::agent::Progress::Speaking {
            id: lead.id.clone(),
            name: lead.label(),
            detail: String::new(),
        });
    }
    let mut result = crate::agent::run_with_live_permission_scoped(
        scope, config, target, live, mode, messages, capture, allowed_tools, cancel, progress,
    )?;
    result.group_messages = spoken;
    Ok(result)
}

/// 一轮开局「谁在说」（见 [`App::opening_speaker_of`]）：员工单聊是那位员工，
/// 员工群聊是组长（落地执行的那位）；有虚拟 AI 协作的对话（AI 团队模式、普通 /
/// 开发者模式的「拉群协作」）是这一轮协作成员里的组长，见 [`collab_lead`]；
/// 这一轮没有协作成员的普通对话没有固定发言人。
///
/// 员工被删掉 / 老数据里存着旧 id 时由 [`chat::resolve_member`] 兜底解析出姓名与
/// 角色，状态行照样带名字。`turn_roster` 是这一轮实际参与协作的员工
/// （[`App::team_roster_for_turn`]）：空表示这一轮没有协作，只有普通对话会这样。
pub(crate) fn opening_speaker(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    turn_roster: &[crate::agent::team::Teammate],
) -> Option<crate::agent::team::Teammate> {
    let id = match conv.kind() {
        chat::TeamChatKind::Agent => return collab_lead(conv, roster, turn_roster),
        chat::TeamChatKind::Direct { member } => member.clone(),
        chat::TeamChatKind::Group { .. } => conv.group_executor_id(roster)?,
    };
    chat::resolve_member(roster, &id).map(|member| teammate_of(&member))
}

/// 有虚拟 AI 协作的对话（AI 团队模式、普通 / 开发者模式里点名的「拉群协作」）
/// 里落地执行的那位「组长」：这一轮协作的成员里，用户在最新一条请求里 `@` 到的
/// 优先，否则排第一位的那位 —— 与员工群聊挑组长同一套规则
/// （[`chat::pick_group_executor`]）。
///
/// 这一轮没有协作成员（普通对话，或者项目里一个员工都没启用）时返回 `None`，
/// 状态行保持主 agent 的无名进度。
pub(crate) fn collab_lead(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    turn_roster: &[crate::agent::team::Teammate],
) -> Option<crate::agent::team::Teammate> {
    if turn_roster.is_empty() {
        return None;
    }
    let ids: Vec<String> = turn_roster
        .iter()
        .map(|member| member.id.clone())
        .collect();
    let request = conv
        .messages
        .iter()
        .rev()
        .find(|message| message.role == chat::Role::User)
        .map(|message| message.text.as_str())
        .unwrap_or_default();
    let id = chat::pick_group_executor(&ids, request, roster);
    if id.trim().is_empty() {
        return None;
    }
    // 协作名单里的那位（名字 / 角色以这一轮实际参与为准），名单里查不到再退回
    // 项目员工名单与内置名单。
    turn_roster
        .iter()
        .find(|member| member.id == id)
        .cloned()
        .or_else(|| chat::resolve_member(roster, &id).map(|member| teammate_of(&member)))
}

impl App {
    /// 某个项目的员工名单（员工是项目级的数据，每个项目可以有自己的员工）。
    pub(crate) fn roster_of_project(&self, project_path: &str) -> &[chat::TeamMember] {
        self.chat
            .project_index(project_path)
            .and_then(|index| self.chat.projects.get(index))
            .map(|project| project.team.members.as_slice())
            .unwrap_or(&[])
    }

    /// 某条对话所属项目的员工名单（没有项目就是空的）。
    pub(crate) fn roster_of_conversation(&self, conversation_id: &str) -> &[chat::TeamMember] {
        self.conversation_project(conversation_id)
            .map(|project| project.team.members.as_slice())
            .unwrap_or(&[])
    }

    /// 当前打开项目的员工名单（「AI 团队」页与建群弹窗都用它）。
    pub(crate) fn active_roster(&self) -> &[chat::TeamMember] {
        self.chat
            .project_index(&self.active_project)
            .and_then(|index| self.chat.projects.get(index))
            .map(|project| project.team.members.as_slice())
            .unwrap_or(&[])
    }

    /// 输入框 `@` 候选里列出的员工：这条对话里「点名谁有意义」——
    /// 员工单聊只有那位员工，员工群聊是群里那几位；普通对话（含 AI 团队模式、
    /// 拉群协作）是项目名单里的全员。
    ///
    /// 名单为空（还没打开项目 / 群里一个人都没解析出来）时退回内置默认员工，
    /// `@` 里总有人可选。结果只用于候选弹层，弹层收起即释放。
    pub(crate) fn mention_members(&self) -> Vec<chat::TeamMember> {
        let conv = self.active_conversation();
        let roster = match conv {
            Some(conv) => self.roster_of_conversation(&conv.id),
            None => self.active_roster(),
        };
        let picked: Vec<chat::TeamMember> = match conv.map(Conversation::kind) {
            Some(chat::TeamChatKind::Direct { member }) => chat::resolve_member(roster, member)
                .map(|member| vec![member.into_owned()])
                .unwrap_or_default(),
            Some(chat::TeamChatKind::Group { members }) => members
                .iter()
                .filter_map(|id| chat::resolve_member(roster, id).map(|member| member.into_owned()))
                .collect(),
            _ => Vec::new(),
        };
        if !picked.is_empty() {
            return picked;
        }
        if roster.is_empty() {
            chat::default_roster()
        } else {
            roster.to_vec()
        }
    }

    /// 这条对话里「发布计划的那位」是谁：员工单聊是那位员工，员工群聊是组长；
    /// 有虚拟 AI 协作的对话（AI 团队模式、拉群协作）是这一轮协作的组长
    /// （[`collab_lead`]）；没有协作成员的普通对话是主 agent（`None`）。计划面板
    /// 据此把计划挂在某位员工名下（头像 + 姓名）。
    pub(crate) fn plan_owner_of(&self, conversation_id: &str) -> Option<String> {
        let conv = self.chat.conversation(conversation_id)?;
        if conv.is_team_chat() {
            let roster = self.roster_of_conversation(conversation_id);
            return conv.team_lead(roster).map(|member| member.id.clone());
        }
        self.opening_speaker_of(conversation_id)
            .map(|speaker| speaker.id)
    }

    /// 这一轮开局「谁在说」：员工单聊是那位员工，员工群聊是组长（落地执行的那位，
    /// 见 [`Conversation::group_executor_id`]）；有虚拟 AI 协作的对话（AI 团队
    /// 模式、拉群协作）是这一轮协作成员里的组长（[`collab_lead`]）；这一轮没有
    /// 协作成员的普通对话没有固定发言人，返回 `None`。
    ///
    /// 状态行据此在每一句进度前带上「姓名 · 角色」，员工被改名 / 删掉、老数据里
    /// 存着旧 id 时也照样能解析出来（[`chat::resolve_member`] 兜底）。
    pub(crate) fn opening_speaker_of(
        &self,
        conversation_id: &str,
    ) -> Option<crate::agent::team::Teammate> {
        let conv = self.chat.conversation(conversation_id)?;
        let turn_roster = self.team_roster_for_turn(conversation_id);
        opening_speaker(
            conv,
            self.roster_of_conversation(conversation_id),
            &turn_roster,
        )
    }

    /// Roster to use for the next turn of a conversation.
    ///
    /// * AI 团队模式: the project's whole enabled team, on every turn — that is
    ///   what the mode is for;
    /// * 普通 / 开发者模式: only the one or two members the user picked for this
    ///   chat (see [`chat::MAX_CHAT_TEAM_MEMBERS`]), so a turn costs at most two
    ///   extra requests instead of one per member. No pick = the lead agent
    ///   works alone.
    pub(crate) fn team_roster_for_turn(&self, conversation_id: &str) -> Vec<crate::agent::team::Teammate> {
        let Some(project) = self.conversation_project(conversation_id) else {
            return Vec::new();
        };
        // 员工单聊 / 员工群聊：员工本身就是这条对话的参与者，不再叠加普通对话的
        // 「只读并行调研」阶段（群聊有自己的发言阶段，见 start_agent_turn）。
        if self
            .chat
            .conversation(conversation_id)
            .is_some_and(|conv| conv.is_team_chat())
        {
            return Vec::new();
        }
        if self.prefs.mode.forces_team_collab() {
            return team_roster_of(project);
        }
        let picked = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.team_pick())
            .unwrap_or_default();
        if picked.is_empty() {
            return Vec::new();
        }
        project
            .team
            .picked_members(&picked)
            .into_iter()
            .map(teammate_of)
            .collect()
    }

    /// Whether the next turn of a conversation runs any AI team member. AI 团队
    /// mode always does; the other modes need a member picked for this chat
    /// (`Conversation::team_members`).
    pub(crate) fn team_collab_on(&self, conversation_id: &str) -> bool {
        if self
            .chat
            .conversation(conversation_id)
            .is_some_and(|conv| conv.is_team_chat())
        {
            // 员工单聊 / 群聊本身就是团队会话：不再叠加「团队协作」阶段。
            return false;
        }
        let picked = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.team_pick().len())
            .unwrap_or(0);
        team_collab_effective(self.prefs.mode, picked)
    }

    /// AI team members enabled for the project that owns `conversation_id`,
    /// resolved to owned strings so the roster can travel to the agent thread.
    /// Empty when the conversation has no project or no member is enabled.
    pub(crate) fn team_roster(&self, conversation_id: &str) -> Vec<crate::agent::team::Teammate> {
        self.conversation_project(conversation_id)
            .map(team_roster_of)
            .unwrap_or_default()
    }

    /// Members picked for this chat (普通 / 开发者模式), intersected with the
    /// project's enabled team. Empty when nothing is picked.
    pub(crate) fn team_picked(&self, conversation_id: &str) -> Vec<crate::agent::team::Teammate> {
        let Some(project) = self.conversation_project(conversation_id) else {
            return Vec::new();
        };
        let picked = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.team_pick())
            .unwrap_or_default();
        project
            .team
            .picked_members(&picked)
            .into_iter()
            .map(teammate_of)
            .collect()
    }

    /// Whether 团队协作 is usable in a conversation: the project actually has
    /// team members enabled.
    pub(crate) fn team_collab_available(&self, conversation_id: &str) -> bool {
        if self
            .chat
            .conversation(conversation_id)
            .is_some_and(|conv| conv.is_team_chat())
        {
            return false;
        }
        !self.team_roster(conversation_id).is_empty()
    }

    /// AI team members enabled for the project that owns `conversation_id`.
    pub(crate) fn project_team_members(&self, conversation_id: &str) -> Vec<&chat::TeamMember> {
        self.conversation_project(conversation_id)
            .map(|project| project.team.active_members())
            .unwrap_or_default()
    }

    /// Notice for when the user tries to pick members while AI 团队模式 is on:
    /// there the whole roster runs and the pick has no effect.
    pub(crate) fn note_team_mode_locked(&mut self, cx: &mut Context<Self>) {
        self.dev_notice = Some(
            crate::ui::i18n::tr(
                "AI 团队模式下全员都会参与：切到「对话」即可按对话点名 1–2 个成员。",
                "In AI team mode the whole team takes part: switch to Chat to name one or two members per chat.",
            )
            .to_string(),
        );
        self.normal_notice = self.dev_notice.clone();
        cx.notify();
    }

    /// Pick / unpick one member for a conversation (普通 / 开发者模式). At most
    /// [`chat::MAX_CHAT_TEAM_MEMBERS`] members join, so a turn never costs more
    /// than a couple of extra requests. AI 团队模式 ignores the pick: the whole
    /// roster runs there, so the switch points at the mode menu instead.
    pub(crate) fn toggle_team_member(
        &mut self,
        conversation_id: &str,
        member_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.mode.forces_team_collab() {
            self.note_team_mode_locked(cx);
            return;
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let outcome = conv.toggle_team_member(member_id);
        conv.updated_at = chat::now_ms();
        self.dev_notice = Some(match outcome {
            chat::TeamPickOutcome::Picked => {
                let names: Vec<String> = self
                    .team_picked(conversation_id)
                    .into_iter()
                    .map(|member| member.name)
                    .collect();
                crate::trf!(
                    "已点名 {}：这条对话的每次请求会先由他们只读调研，再由主 agent 汇总落地。",
                    "Picked {}: every request in this chat is first looked into by them (read-only), then the lead agent merges and does the work.",
                    names.join(" + ")
                )
            }
            chat::TeamPickOutcome::Unpicked => {
                if self.team_picked(conversation_id).is_empty() {
                    crate::ui::i18n::tr(
                        "已关闭团队协作：这条对话由主 agent 单独完成。",
                        "Team collaboration off: the lead agent handles this chat alone.",
                    )
                    .to_string()
                } else {
                    crate::ui::i18n::tr("已取消该成员。", "Member unpicked.").to_string()
                }
            }
            chat::TeamPickOutcome::Full => crate::trf!(
                "这条对话最多点名 {} 个成员（省 token、少撞限流）：先取消一个再选。",
                "A chat can name at most {} members (saves tokens, avoids rate limits): unpick one first.",
                chat::MAX_CHAT_TEAM_MEMBERS
            ),
        });
        self.mark_chat_dirty(cx);
        CONTEXT_ESTIMATE_CACHE.with(|cache| {
            *cache.borrow_mut() = None;
        });
        cx.notify();
    }

    /// 打开建群弹窗（选员工）。`preselected` 是预先勾上的成员（比如从某位员工的
    /// 单聊里点「拉人协作」，就把这位员工带上）。
    ///
    /// 候选目前只来自 AI 员工名单（`roster_of_project`）；同一账号团队下通讯录里的
    /// 同事是后续要并进来的第二类协作成员（见 `docs/plans/ai-team-chat.md` 的「后续」）。
    pub(crate) fn open_group_modal(
        &mut self,
        project_path: &str,
        preselected: &[String],
        cx: &mut Context<Self>,
    ) {
        if self.chat.project_index(project_path).is_none() {
            return;
        }
        let mut selected: Vec<String> = Vec::new();
        for id in preselected {
            if chat::member_of(self.roster_of_project(project_path), id).is_some()
                && !selected.iter().any(|known| known == id)
            {
                selected.push(id.clone());
            }
        }
        self.team_group_modal = Some(TeamGroupDraft {
            project_path: project_path.to_string(),
            selected,
        });
        self.project_menu = None;
        cx.notify();
    }

    /// 建群弹窗里勾选 / 取消一位员工。
    pub(crate) fn toggle_group_draft_member(&mut self, member_id: &str, cx: &mut Context<Self>) {
        let Some(project_path) = self
            .team_group_modal
            .as_ref()
            .map(|draft| draft.project_path.clone())
        else {
            return;
        };
        // 只有这个项目员工名单里的员工能进群。
        let known = chat::member_of(self.roster_of_project(&project_path), member_id).is_some();
        let Some(draft) = self.team_group_modal.as_mut() else {
            return;
        };
        if let Some(index) = draft.selected.iter().position(|id| id == member_id) {
            draft.selected.remove(index);
        } else if known {
            draft.selected.push(member_id.to_string());
        }
        cx.notify();
    }

    /// 关掉建群弹窗（取消）。
    pub(crate) fn close_group_modal(&mut self, cx: &mut Context<Self>) {
        self.team_group_modal = None;
        cx.notify();
    }

    /// 按弹窗里勾选的成员建一个群聊并切过去。至少要有 2 位成员（1 位那是单聊）。
    pub(crate) fn confirm_group_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.team_group_modal.clone() else {
            return;
        };
        // 按项目员工名单的顺序排，群里发言顺序因此稳定可预期。
        let members: Vec<String> = self
            .roster_of_project(&draft.project_path)
            .iter()
            .filter(|member| draft.selected.iter().any(|id| id == &member.id))
            .map(|member| member.id.clone())
            .collect();
        if members.len() < 2 {
            self.dev_notice = Some(
                crate::ui::i18n::tr(
                    "协作至少要拉 2 位员工；只和一位聊请用「对话」。",
                    "A collaboration needs at least 2 employees; use Chat for a one-to-one talk.",
                )
                .to_string(),
            );
            self.normal_notice = self.dev_notice.clone();
            cx.notify();
            return;
        }
        self.team_group_modal = None;
        let path = draft.project_path.clone();
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(&path, window, cx) {
            return;
        }
        let Some(project_index) = self.chat.project_index(&path) else {
            return;
        };
        let (permission, mode) = self.project_chat_defaults(project_index);
        let now = chat::now_ms();
        let names: Vec<String> = members
            .iter()
            .filter_map(|id| chat::member_of(self.roster_of_project(&path), id))
            .map(|member| member.name.clone())
            .collect();
        let title = names.join("、");
        let title = title.as_str();
        let intro = crate::trf!(
            "已把 {} 拉进协作。发一句话，大家会依次发言（可以互相 @ 交办），最后由组长带着结论落地执行；@ 谁的姓名就由谁执行。",
            "{} joined this collaboration. Send a message: everyone speaks in turn (they can @ each other), then the lead carries out the work; @ someone's name to have them execute.",
            title
        );
        let welcome = vec![AiMessage::ai(intro)];
        let id = self.chat.create_conversation(
            project_index,
            title,
            permission,
            mode,
            welcome,
            now,
        );
        if let Some(conv) = self.chat.conversation_mut(&id) {
            conv.kind = chat::TeamChatKind::Group {
                members: members.clone(),
            };
        }
        self.chat.set_active_conversation(&id);
        self.chat_collapsed.remove(&path);
        self.active_project = path.clone();
        self.archive_chat_history(cx);
        self.sync_chat_draft(window, cx);
        self.chat_other_target = None;
        self.chat_tray = None;
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Chat;
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    /// 往群聊里加 / 踢一位成员（群聊会话才有意义；普通对话 / 单聊忽略）。
    pub(crate) fn toggle_group_member(
        &mut self,
        conversation_id: &str,
        member_id: &str,
        cx: &mut Context<Self>,
    ) {
        let roster = self.roster_of_conversation(conversation_id).to_vec();
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        if !conv.kind.is_group() {
            return;
        }
        if !conv.toggle_group_member(member_id, &roster) {
            self.dev_notice = Some(
                crate::ui::i18n::tr(
                    "协作里至少保留 1 位成员；要结束这次协作请直接删除它。",
                    "A collaboration keeps at least 1 member; delete the chat to end it.",
                )
                .to_string(),
            );
            self.normal_notice = self.dev_notice.clone();
            cx.notify();
            return;
        }
        conv.updated_at = chat::now_ms();
        let names: Vec<String> = self
            .chat
            .conversation(conversation_id)
            .map(|conv| {
                conv.team_members_of_kind(&roster)
                    .into_iter()
                    .map(|member| member.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        // 群聊的标题是模型生成的聊天名，拉人 / 移出成员不改标题（人数看「N 人」
        // 标记，成员名单看群信息面板）。
        self.dev_notice = Some(crate::trf!(
            "协作成员：{}",
            "Collaborators: {}",
            names.join("、")
        ));
        self.normal_notice = self.dev_notice.clone();
        self.mark_chat_dirty(cx);
        cx.notify();
    }
}
