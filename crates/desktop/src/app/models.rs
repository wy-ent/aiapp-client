//! 模型配置与凭据：模型列表、编辑器输入、密钥存取与连通性测试。
//!
//! 模型配置本身存在 `Prefs` 里，API key 走钥匙串 / 凭据文件（`crate::core::credentials`），
//! 这里负责两者之间的同步。

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::core::prefs::{self, ModelConfig, ReasoningEffort};
use super::shell::set_input;
use super::state::{App, ModelField, ModelProbe};

pub(crate) fn model_ready(config: &ModelConfig) -> bool {
    let base = config.base_url.trim();
    let local = base.contains("127.0.0.1")
        || base.contains("localhost")
        || base.contains("0.0.0.0");
    !config.model.trim().is_empty() && (config.has_key() || local)
}

/// True when an assistant reply is a failed model call (the text written by
/// `finish_agent_turn` for an `Err` result). Used to keep a retry button on
/// error replies even when the in-memory retry state is gone, e.g. after the
/// app restarts and reloads the conversation from disk.
pub(crate) fn is_model_error_text(text: &str) -> bool {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim_start)
        .is_some_and(|line| {
            line.starts_with("调用模型失败：") || line.starts_with("Model request failed:")
        })
}

impl App {
    /// 这条对话选中的模型配置（不管能不能调起来）：对话自己选的
    /// （`Conversation::model_id`，在输入框上方的模型下拉里选）→ 项目绑定的 →
    /// 全局当前模型。界面显示与上下文窗口大小都按它来。
    pub(crate) fn selected_model_for_conversation(&self, conversation_id: &str) -> Option<&ModelConfig> {
        if let Some(conv) = self.chat.conversation(conversation_id) {
            if let Some(id) = conv.model_id.as_deref() {
                if let Some(model) = self.prefs.models.iter().find(|m| m.id == id) {
                    return Some(model);
                }
            }
        }
        if let Some(key) = self.chat.find_conversation_project(conversation_id) {
            if let Some(project) = self.chat.projects.iter().find(|p| p.path == key) {
                let id = project.team.model_id.trim();
                if !id.is_empty() {
                    if let Some(model) = self.prefs.models.iter().find(|m| m.id == id) {
                        return Some(model);
                    }
                }
            }
        }
        self.prefs.active_model_config()
    }

    /// Model configuration used for a conversation: the conversation's own
    /// model choice (picked in the composer's model dropdown) → the project's
    /// model choice → the globally active model. `None` when the chosen model
    /// cannot actually be called.
    pub(crate) fn model_config_for_conversation(&self, conversation_id: &str) -> Option<ModelConfig> {
        let mut config = self.selected_model_for_conversation(conversation_id)?.clone();
        // 同一个配置（同一个地址）下可以开多个模型：这条对话选了哪个就用哪个；
        // 没选（或选的那个已经被关掉）就用这份配置的主模型。
        if let Some(name) = self.selected_model_name_for_conversation(conversation_id) {
            config.model = name;
        }
        Some(config).filter(model_ready)
    }

    /// 这条对话实际发请求用的模型名：对话自己选的（`Conversation::model_name`，
    /// 必须还在这份配置可选的模型里）→ 那份配置的主模型。连配置都没选出来时 `None`。
    pub(crate) fn selected_model_name_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Option<String> {
        let config = self.selected_model_for_conversation(conversation_id)?;
        if let Some(name) = self
            .chat
            .conversation(conversation_id)
            .and_then(|conv| conv.model_name.as_deref())
        {
            let name = name.trim();
            if !name.is_empty() && config.selectable_models().iter().any(|m| m == name) {
                return Some(name.to_string());
            }
        }
        let primary = config.model.trim();
        (!primary.is_empty()).then(|| primary.to_string())
    }

    /// 切换这条对话用的大模型（`Prefs::models` 里的配置 id + 这份配置下的模型名）：
    /// 按对话保存进 chat_store.json，重启后还在。正在跑的那一轮用的是出发时捕获的
    /// 配置，所以切换在发送下一条消息时才生效。`model_name` 为空表示用那份配置的
    /// 主模型；模型名不在这份配置可选的模型里就不认（避免存一个调不通的名字）。
    pub(crate) fn set_conversation_model(
        &mut self,
        conversation_id: &str,
        model_id: &str,
        model_name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.prefs.models.iter().find(|m| m.id == model_id) else {
            return;
        };
        let name = model_name.trim();
        let name = if name.is_empty() {
            ""
        } else if config.model_enabled(name) {
            name
        } else {
            return;
        };
        let now = chat::now_ms();
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let next_name = (!name.is_empty()).then(|| name.to_string());
        if conv.model_id.as_deref() == Some(model_id) && conv.model_name == next_name {
            return;
        }
        conv.model_id = Some(model_id.to_string());
        conv.model_name = next_name;
        conv.updated_at = now;
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 改这条对话当前模型的上下文窗口大小（写进该模型配置，prefs.json 持久化）。
    pub(crate) fn set_chat_model_context_size(
        &mut self,
        conversation_id: &str,
        size: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .selected_model_for_conversation(conversation_id)
            .map(|model| model.id.clone())
        else {
            return;
        };
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if model.context_size == size {
            return;
        }
        model.context_size = size;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 改这条对话当前模型的思考强度（写进该模型配置，prefs.json 持久化）。
    pub(crate) fn set_chat_model_reasoning_effort(
        &mut self,
        conversation_id: &str,
        effort: ReasoningEffort,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .selected_model_for_conversation(conversation_id)
            .map(|model| model.id.clone())
        else {
            return;
        };
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if model.reasoning_effort == effort {
            return;
        }
        model.reasoning_effort = effort;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn set_model_field(&mut self, field: ModelField, value: String, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let key_change = if field == ModelField::ApiKey {
            Some((selected.clone(), value.clone()))
        } else {
            None
        };
        {
            let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
                return;
            };
            let slot = match field {
                ModelField::Name => &mut model.name,
                ModelField::Provider => &mut model.provider,
                ModelField::BaseUrl => &mut model.base_url,
                ModelField::ApiKey => &mut model.api_key,
                ModelField::Model => &mut model.model,
            };
            if *slot == value {
                return;
            }
            *slot = value;
        }
        match field {
            ModelField::BaseUrl | ModelField::ApiKey => {
                self.settings_model_list.clear();
                self.settings_model_dropdown_open = false;
                self.settings_model_fetch_status = None;
                self.settings_model_test_status = None;
                self.reset_model_probes();
            }
            ModelField::Model => {
                self.settings_model_test_status = None;
            }
            _ => {}
        }
        // `api_key` is skipped when serializing, so prefs.json never holds the secret.
        let _ = prefs::save_prefs(&self.prefs);
        if let Some((model_id, value)) = key_change {
            self.persist_model_api_key(&model_id, &value, cx);
        }
        cx.notify();
    }

    /// Persist (or delete) one model's API key in the credential store.
    pub(crate) fn persist_model_api_key(&mut self, model_id: &str, value: &str, cx: &mut Context<Self>) {
        let secret = value.trim().to_string();
        if crate::core::credentials::is_file_backend() {
            let result = if secret.is_empty() {
                crate::core::credentials::delete_secret(model_id)
            } else {
                crate::core::credentials::write_secret(model_id, &secret)
            };
            self.settings_model_key_error = result.err();
            cx.notify();
            return;
        }
        // The system keychain is slow and may prompt; debounce while typing.
        self.settings_model_key_seq = self.settings_model_key_seq.wrapping_add(1);
        let seq = self.settings_model_key_seq;
        let model_id = model_id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let check_id = model_id.clone();
            let still_current = this
                .update(cx, |this, _| {
                    this.settings_model_key_seq == seq
                        && this.prefs.models.iter().any(|m| m.id == check_id)
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let id = model_id.clone();
            let secret = secret.clone();
            let result = cx
                .background_spawn(async move {
                    if secret.is_empty() {
                        crate::core::credentials::delete_secret(&id)
                    } else {
                        crate::core::credentials::write_secret(&id, &secret)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_key_seq == seq {
                    this.settings_model_key_error = result.err();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Load persisted API keys at startup.
    ///
    /// The credentials file is cheap to read and happens inline. The system
    /// keychain can show a permission prompt, so it is read on a background
    /// thread after the window is up instead of blocking the first frame.
    pub(crate) fn load_model_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks = crate::core::credentials::model_secret_tasks(&self.prefs.models);
        if tasks.is_empty() {
            return;
        }
        if crate::core::credentials::is_file_backend() {
            let results = crate::core::credentials::load_model_secrets(&tasks);
            let errors =
                crate::core::credentials::apply_model_secrets(&mut self.prefs.models, results);
            if !errors.is_empty() {
                self.settings_model_key_error = Some(errors.join("；"));
            }
            if let Some(model) = self
                .prefs
                .models
                .iter()
                .find(|m| m.id == self.settings_model_selected)
                .cloned()
            {
                self.sync_model_editor_inputs(&model, window, cx);
            }
            return;
        }
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move { crate::core::credentials::load_model_secrets(&tasks) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let errors =
                    crate::core::credentials::apply_model_secrets(&mut this.prefs.models, results);
                if !errors.is_empty() {
                    this.settings_model_key_error = Some(errors.join("；"));
                }
                let selected = this
                    .prefs
                    .models
                    .iter()
                    .find(|m| m.id == this.settings_model_selected)
                    .cloned();
                if let Some(model) = selected {
                    let inputs = [
                        (this.settings_model_name.clone(), model.name.clone()),
                        (this.settings_model_provider.clone(), model.provider.clone()),
                        (this.settings_model_base_url.clone(), model.base_url.clone()),
                        (this.settings_model_api_key.clone(), model.api_key.clone()),
                        (this.settings_model_model.clone(), model.model.clone()),
                    ];
                    let _ = window_handle.update(cx, |_view, window, cx| {
                        for (state, value) in inputs {
                            state.update(cx, |state, cx| {
                                state.set_value(value.clone(), window, cx)
                            });
                        }
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sync_model_editor_inputs(
        &self,
        model: &ModelConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_input(&self.settings_model_name, &model.name, window, cx);
        set_input(&self.settings_model_provider, &model.provider, window, cx);
        set_input(&self.settings_model_base_url, &model.base_url, window, cx);
        set_input(&self.settings_model_api_key, &model.api_key, window, cx);
        set_input(&self.settings_model_model, &model.model, window, cx);
    }

    pub(crate) fn select_model_config(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.prefs.models.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        self.settings_model_selected = model.id.clone();
        self.settings_model_list.clear();
        self.settings_model_dropdown_open = false;
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        self.reset_model_probes();
        self.settings_model_key_error = None;
        self.sync_model_editor_inputs(&model, window, cx);
        cx.notify();
    }

    pub(crate) fn add_model_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = chat::now_ms();
        let mut counter = 0u64;
        let id = loop {
            let candidate = format!("model-{now}-{counter}");
            if !self.prefs.models.iter().any(|m| m.id == candidate) {
                break candidate;
            }
            counter += 1;
        };
        let mut model = ModelConfig::default();
        model.id = id.clone();
        model.name = crate::trf!("模型 {}", "Model {}", self.prefs.models.len() + 1);
        self.prefs.models.push(model.clone());
        if self.prefs.active_model.is_none() {
            self.prefs.active_model = Some(id.clone());
        }
        let _ = prefs::save_prefs(&self.prefs);
        self.settings_model_selected = id;
        self.settings_model_list.clear();
        self.settings_model_dropdown_open = false;
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        self.reset_model_probes();
        self.settings_model_key_error = None;
        self.sync_model_editor_inputs(&model, window, cx);
        self.settings_model_name
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn delete_model_config(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Cancel a debounced key write that may still target this model.
        self.settings_model_key_seq = self.settings_model_key_seq.wrapping_add(1);
        let remove_secret = crate::core::credentials::delete_secret(id);
        self.prefs.remove_model(id);
        let _ = prefs::save_prefs(&self.prefs);
        self.settings_model_key_error = remove_secret.err();
        self.settings_model_list.clear();
        self.settings_model_dropdown_open = false;
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        self.reset_model_probes();
        match self.prefs.active_model_config().cloned() {
            Some(model) => {
                self.settings_model_selected = model.id.clone();
                self.sync_model_editor_inputs(&model, window, cx);
            }
            None => {
                self.settings_model_selected.clear();
                self.sync_model_editor_inputs(&ModelConfig::default(), window, cx);
            }
        }
        cx.notify();
    }

    /// 想开启「可用模型」里的一个模型：先拿它发一次最小请求，测通了才勾上
    /// （写进当前选中的那份配置的 `enabled_models`，prefs.json 持久化）；测不通
    /// 就只留一条「不可用 + 服务端报错」，勾不上。之前已经测通的直接勾上，不重复打请求。
    pub(crate) fn use_model(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter().find(|m| m.id == selected) else {
            return;
        };
        if model.model_enabled(name) {
            return;
        }
        if matches!(self.settings_model_probes.get(name), Some(ModelProbe::Passed)) {
            self.enable_probed_model(name, cx);
            return;
        }
        self.enqueue_model_probes(vec![name.to_string()], cx);
    }

    /// 取消勾选一个模型：不用测，直接从 `enabled_models` 里摘掉（默认模型改不了）。
    pub(crate) fn unuse_model(&mut self, name: &str, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if !model.set_model_enabled(name, false) {
            return;
        }
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 「可用模型」下拉底部的「全选」：列表里的模型逐个排队去测，测通的自动勾上
    /// （默认模型本来就开着，已经测通的也不再重复请求）。
    pub(crate) fn probe_all_models_for_use(&mut self, cx: &mut Context<Self>) {
        let names = self.settings_model_list.clone();
        self.enqueue_model_probes(names, cx);
    }

    /// 「可用模型」下拉底部的「清空」：把勾上的模型全点掉（默认模型改不了，留在那儿），
    /// 还在排队的探测也一并停掉，免得刚清空又被自动勾回来。
    pub(crate) fn disable_all_models(&mut self, cx: &mut Context<Self>) {
        self.stop_model_probes(cx);
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if model.enabled_models.is_empty() {
            return;
        }
        model.enabled_models.clear();
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 停止还没测完的那一批（正在飞的那个请求结果也丢掉），已测通的不动。
    pub(crate) fn stop_model_probes(&mut self, cx: &mut Context<Self>) {
        self.settings_model_probe_seq = self.settings_model_probe_seq.wrapping_add(1);
        self.settings_model_probe_queue.clear();
        self.settings_model_probe_active = None;
        self.settings_model_probe_progress = None;
        // 正在测的那个留在「测试中」会一直转圈，摘掉它。
        self.settings_model_probes
            .retain(|_, state| !matches!(state, ModelProbe::Testing));
        cx.notify();
    }

    /// 清掉整份探测状态（改地址 / 改 Key / 换配置后，旧的结论不再作数）。
    fn reset_model_probes(&mut self) {
        self.settings_model_probe_seq = self.settings_model_probe_seq.wrapping_add(1);
        self.settings_model_probes.clear();
        self.settings_model_probe_queue.clear();
        self.settings_model_probe_active = None;
        self.settings_model_probe_progress = None;
    }

    /// 把一批模型排进探测队列（已在队列里、正在测、已测通的跳过），然后开始测。
    fn enqueue_model_probes(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        let fresh: Vec<String> = names
            .into_iter()
            .filter(|name| {
                let known = matches!(
                    self.settings_model_probes.get(name),
                    Some(ModelProbe::Passed | ModelProbe::Testing)
                );
                !known
                    && self.settings_model_probe_active.as_deref() != Some(name.as_str())
                    && !self.settings_model_probe_queue.iter().any(|queued| queued == name)
            })
            .collect();
        if fresh.is_empty() {
            return;
        }
        match &mut self.settings_model_probe_progress {
            // 已经在测：接在这一批后面，总数跟着加。
            Some((_, total)) => *total += fresh.len(),
            None => self.settings_model_probe_progress = Some((0, fresh.len())),
        }
        self.settings_model_probe_queue.extend(fresh);
        self.pump_model_probe(cx);
        cx.notify();
    }

    /// 队列里取下一个来测（同时只测一个，失败了也接着测下一个）。
    fn pump_model_probe(&mut self, cx: &mut Context<Self>) {
        if self.settings_model_probe_active.is_some() {
            return;
        }
        let Some(name) = self.settings_model_probe_queue.pop_front() else {
            self.settings_model_probe_progress = None;
            cx.notify();
            return;
        };
        let base_url = self.settings_model_base_url.read(cx).value().to_string();
        let api_key = self.settings_model_api_key.read(cx).value().to_string();
        let target_id = self.settings_model_selected.clone();
        let seq = self.settings_model_probe_seq;
        self.settings_model_probe_active = Some(name.clone());
        self.settings_model_probes
            .insert(name.clone(), ModelProbe::Testing);
        let probe_name = name.clone();
        let task = cx.background_spawn(async move {
            crate::model::api::test_connection(&base_url, &api_key, &probe_name)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                // 换过配置 / 改过地址 / 手动停过：这个结果已经不作数了。
                if this.settings_model_selected != target_id
                    || this.settings_model_probe_seq != seq
                {
                    return;
                }
                this.finish_model_probe(name, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// 一个模型测完了：通过就勾上它，失败就留一条报错；接着测队列里的下一个。
    fn finish_model_probe(
        &mut self,
        name: String,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        self.settings_model_probe_active = None;
        if let Some((done, total)) = &mut self.settings_model_probe_progress {
            *done = (*done + 1).min(*total);
        }
        match result {
            Ok(msg) => {
                self.settings_model_probes
                    .insert(name.clone(), ModelProbe::Passed);
                self.enable_probed_model(&name, cx);
                self.settings_model_test_status = Some(Ok(msg));
            }
            Err(err) => {
                self.settings_model_probes
                    .insert(name.clone(), ModelProbe::Failed(err.clone()));
                self.settings_model_test_status = Some(Err(crate::trf!(
                    "「{name}」{err}",
                    "“{name}” {err}"
                )));
                cx.notify();
            }
        }
        self.pump_model_probe(cx);
    }

    /// 测通了的模型真正勾上（`enabled_models` 落盘）。
    fn enable_probed_model(&mut self, name: &str, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if !model.set_model_enabled(name, true) {
            return;
        }
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn set_active_model_config(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.prefs.models.iter().any(|m| m.id == id) {
            return;
        }
        self.prefs.active_model = Some(id.to_string());
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn set_model_context_size(&mut self, size: u64, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if model.context_size == size {
            return;
        }
        model.context_size = size;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn set_model_reasoning_effort(
        &mut self,
        effort: ReasoningEffort,
        cx: &mut Context<Self>,
    ) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if model.reasoning_effort == effort {
            return;
        }
        model.reasoning_effort = effort;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn toggle_model_vision(&mut self, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        model.vision = !model.vision;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn fetch_model_list(&mut self, cx: &mut Context<Self>) {
        if self.settings_model_fetching {
            return;
        }
        let base_url = self.settings_model_base_url.read(cx).value().to_string();
        let api_key = self.settings_model_api_key.read(cx).value().to_string();
        let target_id = self.settings_model_selected.clone();
        self.settings_model_fetching = true;
        self.settings_model_fetch_status = None;
        let task = cx.background_spawn(async move {
            crate::model::api::fetch_models(&base_url, &api_key)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_selected != target_id {
                    return;
                }
                this.settings_model_fetching = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        this.settings_model_list = models;
                        // 拿到了就直接把下拉展开：接下来就是勾选要用的那几个。
                        this.settings_model_dropdown_open = true;
                        this.settings_model_fetch_status = Some(Ok(crate::trf!(
                            "已获取 {count} 个模型，在下拉里勾选要用的（可多选）",
                            "Fetched {count} models, tick the ones to use in the dropdown (several allowed)"
                        )));
                    }
                    Err(err) => {
                        this.settings_model_list.clear();
                        this.settings_model_dropdown_open = false;
                        this.settings_model_fetch_status = Some(Err(err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn test_model_connection(&mut self, cx: &mut Context<Self>) {
        if self.settings_model_testing {
            return;
        }
        let base_url = self.settings_model_base_url.read(cx).value().to_string();
        let api_key = self.settings_model_api_key.read(cx).value().to_string();
        let model_name = self.settings_model_model.read(cx).value().to_string();
        let target_id = self.settings_model_selected.clone();
        self.settings_model_testing = true;
        self.settings_model_test_status = None;
        let task = cx.background_spawn(async move {
            crate::model::api::test_connection(&base_url, &api_key, &model_name)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_selected != target_id {
                    return;
                }
                this.settings_model_testing = false;
                this.settings_model_test_status = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
