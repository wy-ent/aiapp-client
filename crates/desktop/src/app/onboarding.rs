//! 初始引导（第一次打开客户端的两步问卷）的动作：选职业、勾选快捷内容、
//! 上一步 / 下一步、跳过与完成。
//!
//! 状态是 [`OnboardingState`]（草稿）与 `prefs.onboarding_done` / `profession` /
//! `onboarding_picks`（落地结果）。界面在 `views/onboarding.rs`，推荐内容与落地
//! 规则在 `core/onboarding.rs`。

use gpui_kit::prelude::*;

use super::state::{App, OnboardingState, OnboardingStep};
use crate::core::onboarding::{self, Profession};

impl App {
    /// 现在要不要盖引导：只在主界面（AI 页 / 代码页）上盖，模式选择页不盖；
    /// `prefs.onboarding_done` 置上之后就不再出现。
    pub(crate) fn onboarding_visible(&self) -> bool {
        !self.prefs.onboarding_done && !matches!(self.screen, crate::app::Screen::ModeSelect)
    }

    /// 第一步：选中一个职业。换了职业就把勾选重置成新职业的默认勾选。
    pub(crate) fn onboarding_select_profession(
        &mut self,
        prof: Profession,
        cx: &mut Context<Self>,
    ) {
        if self.onboarding.profession == Some(prof) {
            return;
        }
        self.onboarding.profession = Some(prof);
        self.onboarding.picks = onboarding::default_picks(prof);
        cx.notify();
    }

    /// 第二步：勾上 / 取消一项推荐内容。
    pub(crate) fn onboarding_toggle_pick(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.onboarding.picks.iter().position(|item| item == key) {
            Some(index) => {
                self.onboarding.picks.remove(index);
            }
            None => self.onboarding.picks.push(key.to_string()),
        }
        cx.notify();
    }

    /// 「下一步」：没选职业之前不进第二步。
    pub(crate) fn onboarding_next(&mut self, cx: &mut Context<Self>) {
        if self.onboarding.profession.is_none() {
            return;
        }
        self.onboarding.step = OnboardingStep::Picks;
        cx.notify();
    }

    /// 「上一步」：回第一步改职业（勾选留着，换职业时才会重来）。
    pub(crate) fn onboarding_back(&mut self, cx: &mut Context<Self>) {
        self.onboarding.step = OnboardingStep::Profession;
        cx.notify();
    }

    /// 「跳过引导」：不落地任何勾选，只置上完成标记（职业留空 = 跳过的用户）。
    pub(crate) fn onboarding_skip(&mut self, cx: &mut Context<Self>) {
        self.prefs.onboarding_done = true;
        self.prefs.profession = None;
        self.prefs.onboarding_picks.clear();
        self.onboarding = OnboardingState::default();
        let _ = crate::core::prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 「完成」：职业与勾选写进 prefs，勾上的客户端开关打开，勾上的技能挂到当前
    /// 这条对话上，然后关掉引导。
    pub(crate) fn onboarding_finish(&mut self, cx: &mut Context<Self>) {
        let Some(prof) = self.onboarding.profession else {
            // 没选职业就点完成（正常点不到，按钮是关着的）：按跳过处理。
            self.onboarding_skip(cx);
            return;
        };
        self.prefs.profession = Some(prof);
        self.prefs.onboarding_picks = self.onboarding.picks.clone();
        self.prefs.onboarding_done = true;
        let picks = self.onboarding.picks.clone();
        onboarding::apply_tools(&mut self.prefs, &picks);
        let conversation_id = self
            .chat
            .active_conversation
            .clone()
            .unwrap_or_default();
        if !conversation_id.is_empty() {
            self.seed_onboarding_skills(&conversation_id, cx);
        }
        self.onboarding = OnboardingState::default();
        let _ = crate::core::prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 把引导里勾的内置技能挂到这条对话上（技能下拉里能看到这几项勾着）。
    /// 之后新建的对话也会带上它们：这是用户自己挑的常用技能。
    pub(crate) fn seed_onboarding_skills(
        &mut self,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) {
        let ids = onboarding::picked_skill_ids(&self.prefs.onboarding_picks);
        if ids.is_empty() {
            return;
        }
        let now = crate::chat::now_ms();
        let mut changed = false;
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            if !conv.skills_explicit || conv.skills.is_empty() {
                conv.skills = ids;
                conv.skills_explicit = true;
                conv.updated_at = now;
                changed = true;
            }
        }
        if changed {
            self.mark_chat_dirty(cx);
        }
    }
}
