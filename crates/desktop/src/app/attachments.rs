//! 对话附件：输入框里拖进来 / 「+」选进来的图片与文件。
//!
//! 加进来的那一刻就拷进附件目录（[`crate::chat::attachments`]），按对话 id 挂在输入框
//! 上（`App::chat_attachments`），发送时快照进消息（`AiMessage::attachments`）并清空
//! 输入框。文件夹不走这里：拖进来 / 选进来的文件夹是给这条对话选工作区（与左下角
//! 「选择工作区」同一条路，见 [`App::choose_conversation_workspace_folder`]）。
//!
//! 远端开发（SSH 工作区）的对话不一样：本机这份拷贝模型读不到（它的命令通道在远端
//! 主机上），所以加进来就在后台再传一份到远端的 `~/.aiapp/attachments/<id>/<name>`，
//! 把远端路径写进 `Attachment::remote_path`（提示词里给的就是它）；发送时还没传完的
//! 先把消息排队（[`DeferredSend`]），传完自动接着发。

use std::path::PathBuf;

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::state::App;
use crate::chat::{self, attachments as store, Attachment};
use crate::ui::i18n::tr;
use crate::workspace::target::{RemoteTarget, WorkspaceTarget};

/// 正被拖到输入框上方的那批路径的摘要：落点提示里写「2 张图片、1 个文件」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropSummary {
    pub images: usize,
    pub files: usize,
    pub dirs: usize,
}

/// 一份附件传到远端主机的进度（键是附件 id，见 `App::attachment_uploads`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentUpload {
    /// 正在传。
    Pending,
    /// 传失败了：给用户看的原因。
    Failed(String),
}

/// 远端附件还没传完就先按了发送：正文先排在这儿，传完接着发。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredSend {
    /// 这条消息要发给哪条对话。
    pub conversation_id: String,
    /// 发送时的正文（输入框那一刻已经清空了）。
    pub text: String,
}

/// 一批拖进来的路径按「图片 / 文件 / 文件夹」数一数；什么都没有就是 `None`。
pub(crate) fn drop_summary_of(paths: &[PathBuf]) -> Option<DropSummary> {
    let mut summary = DropSummary::default();
    for path in paths {
        if path.is_dir() {
            summary.dirs += 1;
        } else if path
            .file_name()
            .map(|name| store::is_image_name(&name.to_string_lossy()))
            .unwrap_or(false)
        {
            summary.images += 1;
        } else {
            summary.files += 1;
        }
    }
    if summary.images + summary.files + summary.dirs == 0 {
        None
    } else {
        Some(summary)
    }
}

impl App {
    /// 当前对话输入框里还没发出去的附件（没有就是空切片）。
    pub(crate) fn pending_attachments(&self) -> &[Attachment] {
        self.chat
            .active_conversation
            .as_deref()
            .and_then(|id| self.chat_attachments.get(id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 附件挂在哪条对话上：还没开对话就先把当前工作区的那一条开出来。
    fn attachment_owner(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        if self.active_conversation().is_none() {
            self.ensure_active_conversation(window, cx);
        }
        self.chat.active_conversation.clone()
    }

    /// 「+」→「选择图片…」/「选择文件…」：系统文件面板，选完都走
    /// [`App::add_chat_attachments`]。
    pub(crate) fn choose_chat_attachments_dialog(
        &mut self,
        images_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = if images_only {
            tr("选择图片", "Choose images")
        } else {
            tr("选择文件", "Choose files")
        };
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => this.add_chat_attachments(&paths, window, cx),
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.dev_notice = Some(crate::trf!(
                        "无法打开文件面板：{err}",
                        "Unable to open the file picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// 把一个或多个路径加进当前对话的输入框：
    ///
    /// * 文件夹 → 给这条对话选工作区（已经有项目的对话不能换，提示一句）；
    /// * 文件 → 拷进附件目录，挂在输入框的附件条上（同一个文件不重复加，最多
    ///   [`store::MAX_ATTACHMENT_COUNT`] 个）。
    ///
    /// 加不进来的（空文件、太大、读不到）合成一句提示挂在对话页上方，其余照常加。
    pub(crate) fn add_chat_attachments(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let mut notices: Vec<String> = Vec::new();
        // 先处理文件夹：它可能把对话挪进另一个项目（工作区换了，对话 id 不变，但
        // 归属变了），文件要挂到处理完之后的当前对话上。
        for dir in paths.iter().filter(|path| path.is_dir()) {
            let has_project = self
                .chat
                .project_index(&chat::canonical_key(dir))
                .is_some();
            let unbound = self
                .chat
                .active_conversation
                .as_deref()
                .map(|id| self.chat.conversation_is_unbound(id))
                .unwrap_or(true);
            if has_project || unbound {
                self.choose_conversation_workspace_folder(dir, window, cx);
            } else {
                notices.push(tr(
                    "这条对话已经在项目里，工作区由项目决定；要换文件夹请开一条新对话",
                    "This chat already belongs to a project, which decides its workspace; start a new chat to use another folder",
                )
                .to_string());
            }
        }
        let mut added = false;
        // 这次加进来的附件（远端开发的对话要把它们传到远端主机，见下）。
        let mut added_ids: Vec<String> = Vec::new();
        let mut owner_of_added: Option<String> = None;
        for path in paths.iter().filter(|path| !path.is_dir()) {
            let Some(owner) = self.attachment_owner(window, cx) else {
                break;
            };
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
            let list = self.chat_attachments.entry(owner.clone()).or_default();
            if list
                .iter()
                .any(|attachment| attachment.name == name && attachment.size == size)
            {
                continue;
            }
            if list.len() >= store::MAX_ATTACHMENT_COUNT {
                notices.push(crate::trf!(
                    "一条消息最多带 {} 个附件",
                    "At most {} attachments per message",
                    store::MAX_ATTACHMENT_COUNT
                ));
                break;
            }
            match store::import(path) {
                Ok(attachment) => {
                    added_ids.push(attachment.id.clone());
                    owner_of_added = Some(owner);
                    list.push(attachment);
                    added = true;
                }
                Err(err) => notices.push(err),
            }
        }
        // 远端开发（SSH 工作区）：本地附件远端读不到，加进来就在后台传一份到远端主机。
        if let Some(owner) = owner_of_added {
            if let Some(target) = self.conversation_remote_target(&owner) {
                for id in &added_ids {
                    self.start_attachment_upload(&owner, id, target.clone(), window, cx);
                }
            }
        }
        if added {
            self.chat_tray = None;
            // 附件条一变，草稿框的高度也要跟着重算。
            cx.notify();
        }
        if !notices.is_empty() {
            self.dev_notice = Some(notices.join("；"));
            cx.notify();
        }
    }

    /// 从输入框里取下一个附件（磁盘上那份拷贝一并删掉）。
    pub(crate) fn remove_chat_attachment(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(owner) = self.chat.active_conversation.clone() else {
            return;
        };
        let Some(list) = self.chat_attachments.get_mut(&owner) else {
            return;
        };
        let Some(index) = list.iter().position(|attachment| attachment.id == id) else {
            return;
        };
        let attachment = list.remove(index);
        if list.is_empty() {
            self.chat_attachments.remove(&owner);
        }
        self.attachment_uploads.remove(id);
        store::discard(&attachment);
        cx.notify();
    }

    /// 丢掉一条对话输入框里的附件（删对话 / 把对话挪走时用）：磁盘上那份拷贝也删掉。
    pub(crate) fn discard_chat_attachments(&mut self, conversation_id: &str) {
        if let Some(list) = self.chat_attachments.remove(conversation_id) {
            for attachment in list {
                self.attachment_uploads.remove(&attachment.id);
                store::discard(&attachment);
            }
        }
        // 排着队等附件传完再发的消息一起作废：附件都没了，发出去也没意义。
        if self
            .deferred_send
            .as_ref()
            .map(|deferred| deferred.conversation_id == conversation_id)
            .unwrap_or(false)
        {
            self.deferred_send = None;
        }
    }

    /// 这条对话所在的是不是远端主机（远端开发 / SSH 工作区）：是就给出那台主机的连接。
    fn conversation_remote_target(&self, conversation_id: &str) -> Option<RemoteTarget> {
        let key = self.conversation_prompt_root(conversation_id).1?;
        match self.target_for_project_key(&key)? {
            WorkspaceTarget::Remote(target) => Some(target),
            WorkspaceTarget::Local(_) => None,
        }
    }

    /// 一份附件传到远端的进度：在传 / 传失败；传完和本地对话都是 `None`。
    pub(crate) fn attachment_upload(&self, attachment_id: &str) -> Option<&AttachmentUpload> {
        self.attachment_uploads.get(attachment_id)
    }

    /// 这条对话输入框里还有附件正在往远端传。
    pub(crate) fn has_pending_attachment_upload(&self, conversation_id: &str) -> bool {
        self.chat_attachments
            .get(conversation_id)
            .map(|list| {
                list.iter().any(|attachment| {
                    matches!(
                        self.attachment_uploads.get(&attachment.id),
                        Some(AttachmentUpload::Pending)
                    )
                })
            })
            .unwrap_or(false)
    }

    /// 把输入框里的一份附件传到远端主机（远端开发的对话才有）：后台传，界面不卡。
    ///
    /// 传完把远端路径写回那份附件（模型之后按远端路径读文件，见
    /// [`crate::chat::attachments::prompt_note`]）；失败记下原因给附件条显示。
    fn start_attachment_upload(
        &mut self,
        conversation_id: &str,
        attachment_id: &str,
        target: RemoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(attachment) = self
            .chat_attachments
            .get(conversation_id)
            .and_then(|list| list.iter().find(|item| item.id == attachment_id))
            .cloned()
        else {
            return;
        };
        self.attachment_uploads
            .insert(attachment.id.clone(), AttachmentUpload::Pending);
        let source = attachment.absolute_path();
        let id = attachment.id.clone();
        let name = attachment.name.clone();
        let task = cx.background_spawn(async move {
            let bytes = std::fs::read(&source).map_err(|err| {
                crate::trf!(
                    "读不到附件「{name}」：{err}",
                    "Cannot read the attachment {name}: {err}"
                )
            })?;
            crate::remote::ssh::upload_remote_attachment(
                &target.host,
                target.password.as_deref(),
                &id,
                &name,
                &bytes,
            )
        });
        let conversation_id = conversation_id.to_string();
        let attachment_id = attachment.id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_attachment_upload(&conversation_id, &attachment_id, result, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// 一份附件的上传结果：成功把远端路径写回附件并接着发排队的消息，失败记下原因。
    fn finish_attachment_upload(
        &mut self,
        conversation_id: &str,
        attachment_id: &str,
        result: Result<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(queued) = self
            .deferred_send
            .as_ref()
            .filter(|deferred| deferred.conversation_id == conversation_id)
            .cloned()
        else {
            // 没有在等发送的消息：结果照样落到附件上 / 记下原因。
            self.apply_upload_result(conversation_id, attachment_id, result);
            cx.notify();
            return;
        };
        let reason = result.as_ref().err().cloned();
        self.apply_upload_result(conversation_id, attachment_id, result);
        match reason {
            None => {
                // 这条对话再没有在传的附件了：接着发排在队里的那条消息。
                if !self.has_pending_attachment_upload(conversation_id) {
                    self.deferred_send = None;
                    self.dev_notice = None;
                    if self.chat.active_conversation.as_deref() == Some(conversation_id) {
                        self.send_ai_message(&queued.text, window, cx);
                    } else {
                        // 用户已经切到别的对话去了：正文留成这条对话的草稿，
                        // 等他切回来自己按发送。
                        self.chat_drafts
                            .insert(conversation_id.to_string(), queued.text);
                        self.mark_drafts_dirty(cx);
                    }
                }
            }
            Some(reason) => {
                self.deferred_send = None;
                // 排着队的消息发不出去：正文放回输入框（输入框还空着才放），并说明原因。
                if self.chat.active_conversation.as_deref() == Some(conversation_id)
                    && !queued.text.is_empty()
                    && self.ws.ai_input.read(cx).value().trim().is_empty()
                {
                    let caret = super::draft_caret_position(&queued.text);
                    self.ws.ai_input.update(cx, |state, cx| {
                        state.set_value(queued.text.clone(), window, cx);
                        if let Some(caret) = caret {
                            state.set_cursor_position(caret, window, cx);
                        }
                    });
                } else if !queued.text.is_empty() {
                    self.chat_drafts
                        .insert(conversation_id.to_string(), queued.text);
                    self.mark_drafts_dirty(cx);
                }
                self.dev_notice = Some(crate::trf!(
                    "附件没能传到远端主机，消息没发出去：{reason}",
                    "The attachment did not reach the remote host, so the message was not sent: {reason}"
                ));
            }
        }
        cx.notify();
    }

    /// 把上传结果落到附件上：成功写回远端路径并清掉进度，失败把原因记进进度。
    fn apply_upload_result(
        &mut self,
        conversation_id: &str,
        attachment_id: &str,
        result: Result<String, String>,
    ) {
        match result {
            Ok(remote_path) => {
                self.attachment_uploads.remove(attachment_id);
                if let Some(attachment) = self
                    .chat_attachments
                    .get_mut(conversation_id)
                    .and_then(|list| list.iter_mut().find(|item| item.id == attachment_id))
                {
                    attachment.remote_path = Some(remote_path);
                }
            }
            Err(err) => {
                // 附件已经从输入框里拿掉了：不用再留进度。
                let still_there = self
                    .chat_attachments
                    .get(conversation_id)
                    .map(|list| list.iter().any(|item| item.id == attachment_id))
                    .unwrap_or(false);
                if still_there {
                    self.attachment_uploads.insert(
                        attachment_id.to_string(),
                        AttachmentUpload::Failed(err),
                    );
                } else {
                    self.attachment_uploads.remove(attachment_id);
                }
            }
        }
    }

    /// 远端开发的对话发送前要确认附件已经在远端：还没传的现在补传，并把这条消息
    /// 排队（`deferred_send`），传完自动发。返回 `true` 表示这次先不发。
    pub(crate) fn defer_until_attachments_uploaded(
        &mut self,
        conversation_id: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let attachments = self
            .chat_attachments
            .get(conversation_id)
            .cloned()
            .unwrap_or_default();
        if attachments.is_empty() {
            return false;
        }
        let Some(target) = self.conversation_remote_target(conversation_id) else {
            return false;
        };
        let unsynced: Vec<Attachment> = attachments
            .into_iter()
            .filter(|attachment| attachment.remote_path.is_none())
            .collect();
        if unsynced.is_empty() {
            return false;
        }
        for attachment in &unsynced {
            // 正在传的不再起一个：等它传完就会接着发。失败的这次重新传一遍。
            if matches!(
                self.attachment_uploads.get(&attachment.id),
                Some(AttachmentUpload::Pending)
            ) {
                continue;
            }
            self.start_attachment_upload(conversation_id, &attachment.id, target.clone(), window, cx);
        }
        self.deferred_send = Some(DeferredSend {
            conversation_id: conversation_id.to_string(),
            text: text.to_string(),
        });
        self.dev_notice = Some(
            tr(
                "正在把附件传到远端主机，传完自动发送…",
                "Uploading the attachments to the remote host; the message is sent as soon as they arrive…",
            )
            .to_string(),
        );
        cx.notify();
        true
    }

    /// 文件被拖进输入框（输入框上的 `on_drop`）：落点高亮收掉，路径走同一条路加进来。
    pub(crate) fn drop_paths_on_composer(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chat_drop = None;
        self.add_chat_attachments(paths, window, cx);
        cx.notify();
    }
}
