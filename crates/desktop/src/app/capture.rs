//! 项目能力沉淀在 App 侧的动作：快照、落盘记账、撤销 / 忽略 / 重试，以及项目详情页
//! 「能力」tab 的开关与删除。
//!
//! agent 线程（后台）只做校验与写 `SKILL.md`；规则 / 记忆条目落在 `chat_store.json`
//! 里，必须由主线程这边写（[`App::mark_chat_dirty`] 去抖落盘）。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::agent::capture::{self, CaptureContext, SkillStore};
use crate::chat::{
    self, CapabilityEntry, CapabilityKind, CaptureNotice, CaptureStatus,
};
use crate::skill;
use super::state::App;

impl App {
    /// 项目技能包写到哪里：本地项目是它的根目录，远程项目是远端主机上的同一个路径
    /// （SSH）。主机配置没了（用户删了主机）就是 `None` —— 技能只能走建议条。
    pub(crate) fn skill_store_for_project(&self, project_key: &str) -> Option<SkillStore> {
        // 还没绑定项目的对话挂在保留的伪 key 上：那不是目录，不能往里写技能包。
        if chat::is_unbound_key(project_key) {
            return None;
        }
        let remote = self
            .chat
            .project(project_key)
            .and_then(|project| project.remote.clone());
        if let Some(remote) = remote {
            return self.remote_skill_store(&remote.host_name, &remote.dir);
        }
        // 聊天记录里没有这条项目（只有项目 key）：`ssh://host/dir` 从 key 拆主机与目录。
        if skill::is_remote_project_key(project_key) {
            let (host_name, dir) = super::remote::split_remote_project_key(project_key)?;
            return self.remote_skill_store(&host_name, &dir);
        }
        Some(SkillStore::Local(std::path::PathBuf::from(project_key)))
    }

    /// 远程主机的技能落盘去处：主机配置找不到就是 `None`。
    fn remote_skill_store(&self, host_name: &str, dir: &str) -> Option<SkillStore> {
        self.remote_target_for(host_name, dir)
            .and_then(|target| target.remote().cloned())
            .map(SkillStore::Remote)
    }

    /// 这一轮可用的项目快照：项目根、自动沉淀开关、已有的规则 / 记忆 / 技能包
    /// （去重靠它们）。远程项目的技能包读 SSH 扫描缓存（还没扫过就是空的，写之前
    /// 会再扫一次）。
    pub(crate) fn capture_context_for(&self, conversation_id: &str) -> CaptureContext {
        let Some(project) = self.conversation_project(conversation_id) else {
            return CaptureContext::off();
        };
        let remote = project.remote.is_some() || project.path.starts_with("ssh://");
        let mut existing: Vec<(CapabilityKind, String)> = Vec::new();
        for entry in &project.capabilities.rules {
            existing.push((
                CapabilityKind::Rule,
                chat::normalize_capture_text(&entry.text),
            ));
        }
        for entry in &project.capabilities.notes {
            existing.push((
                CapabilityKind::Memory,
                chat::normalize_capture_text(&entry.text),
            ));
        }
        // 手写项目记忆的每一行也参与记忆去重：同一条不要既写在文本框里又沉淀一遍。
        for line in project.memory.lines() {
            let line = line.trim().trim_start_matches(['-', '*', '·']).trim();
            if !line.is_empty() {
                existing.push((CapabilityKind::Memory, chat::normalize_capture_text(line)));
            }
        }
        let existing_skills = skill::project_skills_for(&project.path)
            .skills
            .into_iter()
            .map(|skill| (skill.id, chat::normalize_capture_text(&skill.instruction)))
            .collect();
        CaptureContext {
            project_key: Some(project.path.clone()),
            skill_store: self.skill_store_for_project(&project.path),
            remote,
            auto: project.capabilities.auto,
            conversation_id: conversation_id.to_string(),
            conversation_title: self
                .chat
                .conversation(conversation_id)
                .map(|conv| conv.title.clone())
                .unwrap_or_default(),
            existing,
            existing_skills,
            employees: project
                .team
                .roster()
                .iter()
                .map(|member| (member.id.clone(), member.name().to_string()))
                .collect(),
        }
    }

    /// 一轮结束后结算这一轮沉淀的提示条：`AutoApplied` 的规则 / 记忆写进项目
    /// （`target_id` 在这里补上），已经存在的条目改记为 `Applied` 并指向原条目。
    /// 返回要挂到那条回复上的提示条。
    pub(crate) fn commit_captures(
        &mut self,
        conversation_id: &str,
        notices: &[CaptureNotice],
        cx: &mut Context<Self>,
    ) -> Vec<CaptureNotice> {
        if notices.is_empty() {
            return Vec::new();
        }
        let project_key = self.chat.find_conversation_project(conversation_id);
        let title = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.title.clone())
            .unwrap_or_default();
        let now = chat::now_ms();
        let mut dirty = false;
        let mut out: Vec<CaptureNotice> = Vec::with_capacity(notices.len());
        for notice in notices {
            let mut notice = notice.clone();
            let writes_entry = notice.status == CaptureStatus::AutoApplied
                && matches!(notice.kind, CapabilityKind::Rule | CapabilityKind::Memory);
            if writes_entry {
                let project = project_key
                    .as_deref()
                    .and_then(|key| self.chat.project_mut(key));
                match project {
                    Some(project) => {
                        let needle = chat::normalize_capture_text(&notice.text);
                        let existing = project
                            .capabilities
                            .entries(notice.kind)
                            .iter()
                            .find(|entry| chat::normalize_capture_text(&entry.text) == needle)
                            .map(|entry| entry.id.clone());
                        match existing {
                            Some(id) => {
                                // 已经在了（比如手写项目记忆里本来就有）：不重复写。
                                notice.target_id = id;
                                notice.status = CaptureStatus::Applied;
                            }
                            None => {
                                notice.target_id = project.capabilities.push(
                                    notice.kind,
                                    &notice.text,
                                    conversation_id,
                                    &title,
                                    true,
                                    now,
                                );
                                dirty = true;
                            }
                        }
                    }
                    None => {
                        // 项目在上一轮跑的时候被删了：如实说没存上。
                        notice.status = CaptureStatus::Failed;
                        notice.reason = crate::ui::i18n::tr(
                            "这个项目已经不存在了",
                            "This project no longer exists",
                        )
                        .to_string();
                    }
                }
            }
            out.push(notice);
        }
        if dirty {
            self.mark_chat_dirty(cx);
        }
        out
    }

    /// 把提示条挂到这条回复上（`message_index == None` 就挂到最后一条）。
    pub(crate) fn attach_captures(
        &mut self,
        conversation_id: &str,
        message_index: Option<usize>,
        notices: &[CaptureNotice],
    ) {
        if notices.is_empty() {
            return;
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let index = message_index.unwrap_or_else(|| conv.messages.len().saturating_sub(1));
        let Some(msg) = conv.messages.get_mut(index) else {
            return;
        };
        // 续跑（权限确认 / 需求确认之后再跑一段）会把新提示条接在已有提示条后面。
        for notice in notices {
            if !msg.captures.iter().any(|existing| existing.id == notice.id) {
                msg.captures.push(notice.clone());
            }
        }
    }

    /// 用户点建议条上的一个类别（也可能改选别的类别）：落盘，条换成「已存为…」。
    pub(crate) fn apply_capture(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        kind: CapabilityKind,
        cx: &mut Context<Self>,
    ) {
        let Some(notice) = self.capture_notice(conversation_id, message_index, notice_id) else {
            return;
        };
        let text = notice.text.clone();
        let title = notice.title.clone();
        let Some(project_key) = self.chat.find_conversation_project(conversation_id) else {
            self.set_capture_status(
                conversation_id,
                message_index,
                notice_id,
                CaptureStatus::Failed,
                "",
                crate::ui::i18n::tr(
                    "这条对话还不属于任何项目，没法沉淀",
                    "This chat does not belong to a project, so nothing can be captured",
                ),
            );
            cx.notify();
            return;
        };
        // 落盘：技能写文件（本地目录或远端主机），规则 / 记忆写条目。
        let outcome: Result<String, String> = match kind {
            CapabilityKind::Skill => match self.skill_store_for_project(&project_key) {
                Some(store) => capture::apply_skill(&store, &title, &text),
                None => Err(crate::ui::i18n::tr(
                    "这个项目的技能文件没处可写（远程主机配置不见了）",
                    "There is nowhere to write this project's skill file (its remote host is gone)",
                )
                .to_string()),
            },
            CapabilityKind::Rule | CapabilityKind::Memory => {
                let conv_title = self
                    .chat
                    .conversation(conversation_id)
                    .map(|conv| conv.title.clone())
                    .unwrap_or_default();
                let now = chat::now_ms();
                match self.chat.project_mut(&project_key) {
                    Some(project) => {
                        let needle = chat::normalize_capture_text(&text);
                        let existing = project
                            .capabilities
                            .entries(kind)
                            .iter()
                            .find(|entry| chat::normalize_capture_text(&entry.text) == needle)
                            .map(|entry| entry.id.clone());
                        Ok(match existing {
                            Some(id) => id,
                            None => project.capabilities.push(
                                kind,
                                &text,
                                conversation_id,
                                &conv_title,
                                false,
                                now,
                            ),
                        })
                    }
                    None => Err(crate::ui::i18n::tr(
                        "这个项目已经不存在了",
                        "This project no longer exists",
                    )
                    .to_string()),
                }
            }
        };
        match outcome {
            Ok(id) => {
                self.set_capture_target(
                    conversation_id,
                    message_index,
                    notice_id,
                    kind,
                    CaptureStatus::Applied,
                    &id,
                    "",
                );
                self.mark_chat_dirty(cx);
            }
            Err(err) => {
                self.set_capture_status(
                    conversation_id,
                    message_index,
                    notice_id,
                    CaptureStatus::Failed,
                    "",
                    &crate::trf!("没能沉淀：{err}", "Could not save: {err}"),
                );
            }
        }
        cx.notify();
    }

    /// 撤销一条已经落盘的沉淀：删掉条目 / 技能包，提示条收成一行灰字。
    pub(crate) fn undo_capture(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(notice) = self.capture_notice(conversation_id, message_index, notice_id) else {
            return;
        };
        let kind = notice.kind;
        let target = notice.target_id.clone();
        match kind {
            CapabilityKind::Skill => {
                let project_key = self.chat.find_conversation_project(conversation_id);
                if let Some(project_key) = project_key {
                    if let Err(err) = self.remove_project_skill_package(&project_key, &target) {
                        self.set_capture_status(
                            conversation_id,
                            message_index,
                            notice_id,
                            CaptureStatus::Failed,
                            &target,
                            &crate::trf!("删除技能包失败：{err}", "Could not delete the skill: {err}"),
                        );
                        cx.notify();
                        return;
                    }
                }
            }
            CapabilityKind::Rule | CapabilityKind::Memory => {
                if let Some(project_key) = self.chat.find_conversation_project(conversation_id) {
                    if let Some(project) = self.chat.project_mut(&project_key) {
                        project.capabilities.remove(kind, &target);
                    }
                }
            }
        }
        self.set_capture_status(
            conversation_id,
            message_index,
            notice_id,
            CaptureStatus::Undone,
            &target,
            "",
        );
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 忽略一条建议：不再提示（同一条下一轮也不会再提醒，因为模型不会再发一次
    /// 一样的——真要再发，去重会把它当成同一条）。
    pub(crate) fn dismiss_capture(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.set_capture_status(
            conversation_id,
            message_index,
            notice_id,
            CaptureStatus::Dismissed,
            "",
            "",
        );
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 撤销之后再存一次 / 失败后重试：按提示条自己的类别重走一遍落盘。
    pub(crate) fn retry_capture(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(notice) = self.capture_notice(conversation_id, message_index, notice_id) else {
            return;
        };
        let kind = notice.kind;
        self.apply_capture(conversation_id, message_index, notice_id, kind, cx);
    }

    /// 展开 / 收起提示条下方那块正文预览（同时只有一块展开）。
    pub(crate) fn toggle_capture_expanded(&mut self, notice_id: &str, cx: &mut Context<Self>) {
        if self.capture_expanded.as_deref() == Some(notice_id) {
            self.capture_expanded = None;
        } else {
            self.capture_expanded = Some(notice_id.to_string());
        }
        cx.notify();
    }

    /// 项目级「自动沉淀」开关（项目详情 → 能力）。
    pub(crate) fn set_project_capture_auto(
        &mut self,
        path: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            project.capabilities.auto = on;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 项目详情 → 能力：删掉一条规则 / 记忆，或者删掉一个项目技能包。
    /// （聊天里那条提示条不跟着改：它是当时的记录，用户要撤销请在提示条上撤销。）
    pub(crate) fn remove_project_capability(
        &mut self,
        path: &str,
        kind: CapabilityKind,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let mut notice: Option<String> = None;
        match kind {
            CapabilityKind::Skill => match self.remove_project_skill_package(path, id) {
                Ok(()) => {
                    notice = Some(
                        crate::ui::i18n::tr("已删除这个项目技能", "Deleted the project skill")
                            .to_string(),
                    );
                }
                Err(err) => {
                    notice = Some(crate::trf!(
                        "删除技能包失败：{err}",
                        "Could not delete the skill: {err}"
                    ));
                }
            },
            CapabilityKind::Rule | CapabilityKind::Memory => {
                if let Some(project) = self.chat.project_mut(path) {
                    project.capabilities.remove(kind, id);
                }
                notice = Some(
                    crate::ui::i18n::tr("已删除这条沉淀", "Removed the captured item").to_string(),
                );
            }
        }
        if let Some(text) = notice {
            self.dev_notice = Some(text.clone());
            self.normal_notice = Some(text);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 删掉项目自己的一个技能包（本地目录或远端主机）。
    fn remove_project_skill_package(&self, project_key: &str, id: &str) -> Result<(), String> {
        match self.skill_store_for_project(project_key) {
            Some(SkillStore::Local(root)) => skill::remove_project_skill(&root, id),
            Some(SkillStore::Remote(target)) => skill::remove_remote_project_skill(&target, id),
            None => Err(crate::ui::i18n::tr(
                "找不到这个项目的技能目录（远程主机配置不见了）",
                "This project's skill folder is unreachable (its remote host is gone)",
            )
            .to_string()),
        }
    }

    /// 提示条当前的内容（找不到就是 `None`）。
    fn capture_notice(
        &self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
    ) -> Option<CaptureNotice> {
        self.chat
            .conversation(conversation_id)?
            .messages
            .get(message_index)?
            .captures
            .iter()
            .find(|notice| notice.id == notice_id)
            .cloned()
    }

    fn set_capture_status(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        status: CaptureStatus,
        target_id: &str,
        reason: &str,
    ) {
        let Some(msg) = self
            .chat
            .conversation_mut(conversation_id)
            .and_then(|conv| conv.messages.get_mut(message_index))
        else {
            return;
        };
        let Some(notice) = msg
            .captures
            .iter_mut()
            .find(|notice| notice.id == notice_id)
        else {
            return;
        };
        notice.status = status;
        if !target_id.is_empty() {
            notice.target_id = target_id.to_string();
        }
        notice.reason = reason.to_string();
    }

    fn set_capture_target(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        kind: CapabilityKind,
        status: CaptureStatus,
        target_id: &str,
        reason: &str,
    ) {
        let Some(msg) = self
            .chat
            .conversation_mut(conversation_id)
            .and_then(|conv| conv.messages.get_mut(message_index))
        else {
            return;
        };
        let Some(notice) = msg
            .captures
            .iter_mut()
            .find(|notice| notice.id == notice_id)
        else {
            return;
        };
        // 用户可能改选了别的类别（建议条上四个按钮任选一个）。
        notice.kind = kind;
        notice.status = status;
        notice.target_id = target_id.to_string();
        notice.reason = reason.to_string();
    }
}

/// 一条规则 / 记忆条目的来源说明（`来自 · 对话标题 · 12-24`）。
pub(crate) fn entry_source_label(entry: &CapabilityEntry) -> String {
    let title = if entry.conversation_title.trim().is_empty() {
        crate::ui::i18n::tr("对话", "Chat").to_string()
    } else {
        short_title(&entry.conversation_title, 16)
    };
    if entry.created_at == 0 {
        title
    } else {
        let when = chat::format_relative(entry.created_at, chat::now_ms());
        if when.is_empty() {
            title
        } else {
            format!("{title} · {when}")
        }
    }
}

/// 超长标题按字符截断（`…`）。
fn short_title(title: &str, limit: usize) -> String {
    let title = title.trim();
    if title.chars().count() <= limit {
        title.to_string()
    } else {
        let mut out: String = title.chars().take(limit).collect();
        out.push('…');
        out
    }
}

/// 这个项目的技能包（`.aiapp/skills/`）：项目详情页「能力」tab 与去重都用它。
/// 远程项目读 SSH 扫描缓存（远端工作区刷新 / 打开项目详情时扫）。
pub(crate) fn project_skill_packages(path: &str) -> Vec<skill::Skill> {
    skill::project_skills_for(path).skills
}
