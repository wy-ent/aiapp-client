# 对话界面：流式输出 / 自动滚动 / 可收起预览 / 多行输入

已完成（可直接编译的完整文件）：

| 文件 | 改动 |
| --- | --- |
| `crates/desktop/src/model_api.rs` | 新增 `chat_completion_stream`（SSE，`curl -N` + 逐行解析 `data:`），`ChatReply` 增加 `reasoning` 字段，`<think>…</think>` 与 `reasoning_content` 自动分离到 `reasoning` |
| `crates/desktop/src/agent.rs` | `Progress` 新增 `ContentDelta` / `ReasoningDelta`，`AgentResult` 新增 `reasoning`；`run_loop` 改为流式请求，失败自动回退到非流式 |
| `crates/desktop/src/chat.rs` | `AiMessage` 新增 `thinking: String`（`#[serde(default)]`），新增 `AiMessage::ai_with_thinking` |
| `crates/desktop/src/chat_live.rs` | **新文件**：流式缓冲、面板展开/收起状态、每个对话的滚动句柄、可收起的思考/工具面板、多行输入框 |
| `crates/desktop/src/main.rs` | 注册 `mod chat_live;` |

下面两个文件内容超出单次读取上限（约 32k 字符），无法整体重写，按下面的补丁手工修改即可。

---

## 1. `crates/desktop/src/app.rs`

### 1.1 `WorkspaceState.ai_input` 改为多行输入

```rust
// 原来
pub ai_input: Entity<InputState>,
// 改为
pub ai_input: Entity<TextareaState>,
```

（文件顶部已 `use gpui_kit::component::input::{…, TextareaState};`，无需改 import。）

### 1.2 `App::new` 里创建输入框

```rust
// 原来
let ai_input =
    cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("描述需求或修改内容…", "Describe your request or changes…")));
// 改为
let ai_input = cx.new(|cx| TextareaState::new(window, cx).default_value(""));
```

订阅部分保持不变（`InputEvent::PressEnter { .. }` → 读取 `value()` → `set_value(String::new(), …)` → `send_ai_message`）。
`Textarea` 中普通 Enter 只是换行，`⌘/Ctrl + Enter` 才会发出 `PressEnter`；界面上也有「发送」按钮兜底。

### 1.3 进度回调（`send_ai_message` 里的 `Progress` 分支）

在现有的 `match event { … }` 中增加两个分支，刷新方式沿用现有 `ToolDone` 分支的写法（后台线程 → 更新状态 → `cx.notify()`）：

```rust
agent::Progress::CallingModel { .. } => {
    // 新一轮开始，清空上一轮流式缓冲
    crate::chat_live::reset_live(&conv_id);
    // …保留原有逻辑（写入 chat_status 等）
}
agent::Progress::ContentDelta { text } => {
    crate::chat_live::push_content(&conv_id, &text);
    // …沿用原有刷新方式
}
agent::Progress::ReasoningDelta { text } => {
    crate::chat_live::push_reasoning(&conv_id, &text);
    // …沿用原有刷新方式
}
```

> 若原来的 `match` 是穷尽匹配（没有 `_ => {}`），编译器会提示这两个新分支，照上面补即可。

### 1.4 回合结束时把思考内容写进消息

拿到 `AgentResult` 后、构造 AI 消息的位置：

```rust
// 原来大致是
AiMessage::ai(result.text)
// 改为（result.reasoning 为空时等价于原来的行为）
AiMessage::ai_with_thinking(result.text, result.reasoning)
```

`pending_writes` 续跑的那条路径同理。收尾时记得：

```rust
crate::chat_live::clear_live(&conv_id);
```

---

## 2. `crates/desktop/src/views/chat.rs`

### 2.1 用整段替换 `render_messages`（从 `pub fn render_messages(` 到它对应的 `}`）

```rust
pub fn render_messages(
    app: &mut App,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let messages: Vec<AiMessage> = app
        .active_conversation()
        .map(|conv| conv.messages.clone())
        .unwrap_or_default();
    let applied_idx = messages
        .iter()
        .rposition(|m| m.role == Role::Ai && m.applied && !m.patches.is_empty());
    let prompt_idx = messages.iter().rposition(|m| m.commit_prompt);
    let other_target = app.chat_other_target.clone();
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    let other_input = app.chat_other_input.clone();
    let responding = app.chat_responding.contains(&conv_id);
    let scroll = crate::chat_live::scroll_handle(&conv_id);

    let mut chat = v_flex()
        .id(if compact {
            "ai-chat"
        } else {
            "chat-page-messages"
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(if compact { 12. } else { 24. }))
        .py(px(if compact { 10. } else { 16. }))
        .gap(px(if compact { 10. } else { 14. }));

    if messages.is_empty() {
        chat = chat.child(
            v_flex()
                .w_full()
                .py(px(24.))
                .items_center()
                .gap(px(6.))
                .child(ui::icon(IconName::Sparkles, 22., theme::INK_4))
                .child(ui::t(
                    crate::i18n::tr("描述你的需求，我会先给出需求确认。", "Describe your request and I will confirm the requirements first."),
                    12.,
                    theme::INK_3,
                )),
        );
    }

    for (index, msg) in messages.into_iter().enumerate() {
        match msg.role {
            Role::User => {
                chat = chat.child(
                    v_flex()
                        .w_full()
                        .items_end()
                        .gap(px(2.))
                        .child(
                            h_flex().w_full().justify_end().child(
                                div()
                                    .max_w(px(if compact { 232. } else { 560. }))
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(10.))
                                    .bg(c(theme::BRAND))
                                    .text_size(px(12.))
                                    .line_height(relative(1.45))
                                    .text_color(c(theme::SURFACE))
                                    .child(SelectableText::new(
                                        (
                                            if compact {
                                                "compact-user-msg"
                                            } else {
                                                "chat-user-msg"
                                            },
                                            index,
                                        ),
                                        msg.text.clone(),
                                    )),
                            ),
                        )
                        .child(copy_button(
                            (
                                if compact {
                                    "compact-copy-user"
                                } else {
                                    "chat-copy-user"
                                },
                                index,
                            ),
                            msg.text,
                            cx,
                        )),
                );
            }
            Role::Ai => {
                // 预览面板（思考 + 工具调用）在上，最终输出在下。
                let mut body = v_flex()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(if compact { 224. } else { 760. }))
                    .gap(px(6.));

                if !msg.thinking.trim().is_empty() {
                    body = body.child(crate::chat_live::render_thinking_panel(
                        format!("{conv_id}:{index}:think"),
                        msg.thinking.clone(),
                        false,
                        cx,
                    ));
                }

                if !msg.tool_trace.is_empty() {
                    body = body.child(crate::chat_live::render_tool_panels(
                        &msg.tool_trace,
                        &format!("{conv_id}:{index}:tool"),
                        false,
                        cx,
                    ));
                }

                body = body
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(1.5))
                            .text_color(c(theme::INK_2))
                            .child(SelectableText::new(
                                (
                                    if compact {
                                        "compact-ai-msg"
                                    } else {
                                        "chat-ai-msg"
                                    },
                                    index,
                                ),
                                msg.text.clone(),
                            )),
                    )
                    .child(copy_button(
                        (
                            if compact {
                                "compact-copy-ai"
                            } else {
                                "chat-copy-ai"
                            },
                            index,
                        ),
                        msg.text,
                        cx,
                    ));

                if !msg.patches.is_empty() {
                    let mut patch_card = v_flex()
                        .w_full()
                        .rounded(px(8.))
                        .bg(c(theme::SURFACE_SOFT))
                        .border_1()
                        .border_color(c(theme::LINE_SOFT))
                        .p(px(8.))
                        .gap(px(4.));
                    for patch in &msg.patches {
                        patch_card = patch_card.child(
                            h_flex()
                                .w_full()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .child(ui::mono(
                                            patch.rel.clone(),
                                            11.,
                                            theme::INK_2,
                                        )),
                                )
                                .child(ui::t(
                                    format!("+{}", patch.added),
                                    11.,
                                    theme::GREEN_INK,
                                ))
                                .child(ui::t(
                                    format!("−{}", patch.removed),
                                    11.,
                                    theme::RED_INK,
                                )),
                        );
                    }
                    body = body.child(patch_card);

                    if applied_idx == Some(index) {
                        body = body.child(
                            h_flex()
                                .gap(px(12.))
                                .items_center()
                                .child(
                                    div()
                                        .id("ai-view-changes")
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .font_weight(ui::ui_medium())
                                        .text_color(c(theme::BRAND_600))
                                        .hover(|s| s.text_color(c(theme::BRAND)))
                                        .child(crate::i18n::tr("查看变更", "View changes"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.view_ai_changes(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("ai-revert-changes")
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(c(theme::INK_3))
                                        .hover(|s| s.text_color(c(theme::RED_INK)))
                                        .child(crate::i18n::tr("撤销", "Revert"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.revert_ai_changes(window, cx);
                                        })),
                                ),
                        );
                    }
                }

                if msg.commit_prompt && prompt_idx == Some(index) {
                    body = body.child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(1.45))
                            .text_color(c(theme::INK))
                            .font_weight(ui::ui_medium())
                            .child(crate::i18n::tr("需要我把这次修改提交到 Git 吗？", "Should I commit these changes to Git?")),
                    );
                    body = body.child(
                        h_flex()
                            .gap(px(4.))
                            .items_center()
                            .child(
                                ui::btn_soft("ai-commit-push", crate::i18n::tr("提交并推送", "Commit & push"))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .child(ui::icon(IconName::GitMerge, 11., theme::BRAND_600))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_commit_and_push(true, window, cx);
                                    })),
                            )
                            .child(
                                ui::btn_ghost("ai-skip-commit", crate::i18n::tr("先不提交", "Not now"))
                                    .h(px(28.))
                                    .px(px(8.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai_skip_commit(cx);
                                    })),
                            ),
                    );
                }

                if let Some(conf) = msg.confirmation.as_ref() {
                    let other_open = other_target.as_ref().is_some_and(|target| {
                        target.conversation_id == conv_id
                            && target.message_index == index
                    });
                    body = body.child(confirmation_card(
                        &other_input,
                        index,
                        conf,
                        other_open,
                        compact,
                        cx,
                    ));
                }

                chat = chat.child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(7.))
                        .child(ui::avatar("a", 22., theme::BRAND, theme::SURFACE))
                        .child(body),
                );
            }
        }
    }

    if responding {
        let status_text = app
            .chat_status
            .get(&conv_id)
            .cloned()
            .unwrap_or_else(|| crate::i18n::tr("正在思考…", "Thinking…").to_string());
        let live_traces = app.chat_trace.get(&conv_id).cloned().unwrap_or_default();
        let (live_thinking, live_content) = crate::chat_live::live_text(&conv_id);

        let mut live_body = v_flex()
            .flex_1()
            .min_w_0()
            .pt(px(2.))
            .gap(px(5.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(5.))
                    .items_center()
                    .child(ui::icon(IconName::LoaderCircle, 12., theme::BRAND_600))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(relative(1.45))
                            .text_color(c(theme::INK_3))
                            .child(SelectableText::new(
                                (
                                    if compact {
                                        "compact-live-status"
                                    } else {
                                        "chat-live-status"
                                    },
                                    0usize,
                                ),
                                status_text.clone(),
                            )),
                    )
                    .child(copy_button(
                        (
                            if compact {
                                "compact-live-copy-status"
                            } else {
                                "chat-live-copy-status"
                            },
                            0,
                        ),
                        status_text,
                        cx,
                    )),
            );

        if !live_thinking.trim().is_empty() {
            live_body = live_body.child(crate::chat_live::render_thinking_panel(
                format!("{conv_id}:live:think"),
                live_thinking,
                true,
                cx,
            ));
        }

        if !live_traces.is_empty() {
            live_body = live_body.child(crate::chat_live::render_tool_panels(
                &live_traces,
                &format!("{conv_id}:live:tool"),
                true,
                cx,
            ));
        }

        if !live_content.trim().is_empty() {
            live_body = live_body.child(
                div()
                    .text_size(px(12.))
                    .line_height(relative(1.5))
                    .text_color(c(theme::INK_2))
                    .child(SelectableText::new(
                        (
                            if compact {
                                "compact-live-content"
                            } else {
                                "chat-live-content"
                            },
                            0usize,
                        ),
                        live_content,
                    )),
            );
        }

        chat = chat.child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(7.))
                .child(ui::avatar("a", 22., theme::BRAND, theme::SURFACE))
                .child(live_body),
        );
    }

    // 流式输出时始终贴底滚动。
    if responding {
        crate::chat_live::scroll_to_bottom(&conv_id);
    }

    chat.into_any_element()
}
```

### 2.2 `render_bottom` 换成多行输入框

```rust
// 原来
col = col.child(render_composer_row(app, compact, cx));
// 改为
col = col.child(crate::chat_live::render_composer(app, window, compact, cx));
```

旧的 `render_composer_row` 可以保留（会有 `dead_code` 警告）或整段删除。

### 2.3 可选的清理

`render_tool_traces` 现在不再被调用，可整段删除；`chat::render` 与 `project_sidebar` 也已由 `views/dev.rs::chat_page` 接管。

---

## 3. 行为变化速览

- 模型回复逐字流式渲染（`ContentDelta` / `ReasoningDelta`）。
- 思考内容进入「思考过程」面板，默认收起，点击标题行展开/收起，展开后可复制。
- 工具调用（`list_files` / `read_file` / `write_file`）各自一张可收起卡片，默认收起，展开看完整预览并可复制。
- 预览面板排在**最终输出之上**，输出结果始终在下面。
- 消息区绑定 `ScrollHandle`，回复过程中自动贴底。
- 输入框改为多行 `Textarea`：Enter 换行，`⌘/Ctrl + Enter` 或「发送」按钮提交。
