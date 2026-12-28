//! 连接器（外部服务）的动作：从对话里「去连接」跳到设置 → 连接器，在那里连上 / 断开。
//!
//! 连接器只放外部服务（企业微信、飞书、钉钉、GitLab、GitHub、Jira）。连上之后对话里
//! 那一行才出现开关，挂上了才写进系统提示；断开时顺手把所有对话上的它摘掉。

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::state::{App, DevTab, NormalNav, NormalSettingsTab, Screen};
use crate::chat;
use crate::core::prefs;

/// 开发者设置里「连接器」那一项的导航下标（`views::settings::render` 的 `settings_selected`）。
pub(crate) const SETTINGS_CONNECTORS: usize = 9;

impl App {
    /// 打开设置里的「连接器」分区；`draft` 是要顺手展开连接表单的连接器 id。
    pub(crate) fn open_connector_settings(
        &mut self,
        draft: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 开发者界面走开发者设置页，普通 / AI 团队界面走普通设置页：两边都有「连接器」。
        match self.screen {
            Screen::Developer => {
                self.dev_tab = DevTab::Settings;
                self.settings_selected = SETTINGS_CONNECTORS;
            }
            Screen::Normal | Screen::ModeSelect => {
                self.normal_nav = NormalNav::Settings;
                self.normal_settings_tab = NormalSettingsTab::Connectors;
            }
        }
        match draft {
            Some(id) => self.start_connector_draft(id, window, cx),
            None => cx.notify(),
        }
    }

    /// 展开一个连接器的连接表单：填回已经连上的目标，清空凭据框，占位符按这个连接器来。
    pub(crate) fn start_connector_draft(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connector) = chat::connector(id) else {
            return;
        };
        let target = self
            .prefs
            .connector_link(connector.id)
            .map(|link| link.target.clone())
            .unwrap_or_default();
        let target_hint = connector.target_hint().to_string();
        let secret_hint = connector.secret_hint().to_string();
        self.settings_connector_draft = Some(connector.id.to_string());
        self.settings_connector_error = None;
        self.settings_connector_target.update(cx, |state, cx| {
            state.set_placeholder(target_hint, window, cx);
            state.set_value(target.clone(), window, cx);
        });
        self.settings_connector_secret.update(cx, |state, cx| {
            state.set_placeholder(secret_hint, window, cx);
            state.set_value(String::new(), window, cx);
        });
        self.settings_connector_target
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 收起连接表单（取消 / 连接成功后）。
    pub(crate) fn cancel_connector_draft(&mut self, cx: &mut Context<Self>) {
        self.settings_connector_draft = None;
        self.settings_connector_error = None;
        cx.notify();
    }

    /// 提交连接表单：写凭据、记目标、落盘。缺字段或凭据写不进去就把错误留在表单下面。
    pub(crate) fn submit_connector_draft(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.settings_connector_draft.clone() else {
            return;
        };
        let target = self.settings_connector_target.read(cx).value().to_string();
        let secret = self.settings_connector_secret.read(cx).value().to_string();
        match self.prefs.connect_connector(&id, &target, &secret) {
            Ok(()) => {
                let _ = prefs::save_prefs(&self.prefs);
                self.settings_connector_draft = None;
                self.settings_connector_error = None;
            }
            Err(error) => {
                self.settings_connector_error = Some(error);
            }
        }
        cx.notify();
    }

    /// 断开一个外部服务：删凭据与连接记录，同时把它从所有对话上摘掉。
    pub(crate) fn disconnect_connector(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_connector_error = self.prefs.disconnect_connector(id).err();
        let _ = prefs::save_prefs(&self.prefs);
        let unlinked = self.chat.drop_connector(id);
        if self.settings_connector_draft.as_deref() == Some(id) {
            self.settings_connector_draft = None;
        }
        if unlinked {
            self.mark_chat_dirty(cx);
        }
        cx.notify();
    }
}
