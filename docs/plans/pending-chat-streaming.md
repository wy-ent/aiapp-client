# 跨会话记忆 · 待办

> 这是一份"重启后照做"的交接单。客户端重启后请先读本文件。
> 关联补丁说明：`docs/plans/chat-streaming-patch.md`

## 1. 正在做的事

对话界面改造：**流式输出 + 自动贴底滚动 + 思考/工具调用可收起预览（预览在上、输出在下）+ 多行输入框**。

## 2. 已完成（这些文件不要再改）

| 文件 | 状态 |
| --- | --- |
| `crates/desktop/src/model_api.rs` | ✅ `chat_completion_stream`（SSE，`curl -N` 逐行解析 `data:`），`ChatReply.reasoning`，`<think>…</think>` / `reasoning_content` 分离 |
| `crates/desktop/src/agent.rs` | ✅ `Progress::{ContentDelta, ReasoningDelta}`、`AgentResult.reasoning`、`run_loop` 走流式并回退非流式、SSE 单测 |
| `crates/desktop/src/chat.rs` | ✅ `AiMessage.thinking`（`#[serde(default)]`）、`AiMessage::ai_with_thinking`、`conversation_tokens` 计入思考 |
| `crates/desktop/src/chat_live.rs` | ✅ 流式缓冲 `push_content/push_reasoning/live_text/reset_live/clear_live`、面板 `panel_open/toggle_panel`、滚动 `scroll_handle/scroll_to_bottom`、`render_thinking_panel/render_tool_panels/render_composer` |
| `crates/desktop/src/main.rs` | ✅ 已注册 `mod chat_live;` |
| `crates/desktop/src/git.rs` | ✅ 多仓库：`RepoEntry`、`discover_repos`、`resolve_repo`、`set_active_repo` |
| `crates/desktop/src/views/dev.rs` | ✅ 左侧项目与对话栏、导航菜单移到右侧、`git_page` 仓库切换条 |

## 3. 待办：两个文件还没打补丁

`crates/desktop/src/app.rs` 和 `crates/desktop/src/views/chat.rs` 都 **超过工具单次读取上限（约 32k 字符）**，
`read_file` 读回来是截断的，用 `write_file` 整文件覆盖会把没读到的后半段（业务方法、tray / selectors / chips / composer 渲染）清掉，
所以上一次没有改它们。

### 恢复步骤（按顺序）

1. 在 `aiapp-client/` 目录下运行拆分脚本：

   ```bash
   python3 scripts/split-large-rs.py
   ```

   它会：
   - 备份原文件为 `app.rs.bak` / `chat.rs.bak`；
   - 生成 `crates/desktop/src/app_parts/app_1.rs …` 与 `crates/desktop/src/views/chat_parts/chat_1.rs …`（每片 < 26k 字符）；
   - 把原文件改写成一层 `include!` 包装（编译结果不变，`include!` 是纯文本展开）。

   先看要拆哪些文件可以加 `--check`：

   ```bash
   python3 scripts/split-large-rs.py --check
   ```

2. 逐个 `read_file` 读 `app_parts/*.rs`、`chat_parts/*.rs`（现在都能读全了）。

3. 按 `docs/plans/chat-streaming-patch.md` 应用 6 处改动：
   - **app.rs**：`WorkspaceState.ai_input` 类型 `InputState` → `TextareaState`；`App::new` 里 `ai_input` 用 `TextareaState::new(window, cx).default_value("")`；
     `Progress` 分支补 `CallingModel` / `ContentDelta` / `ReasoningDelta`（分别调 `chat_live::reset_live` / `push_content` / `push_reasoning`）；
     回合结束用 `AiMessage::ai_with_thinking(result.text, result.reasoning)`，并 `chat_live::clear_live(&conv_id)`（`pending_writes` 续跑路径同理）。
   - **views/chat.rs**：整段替换 `render_messages`（补丁文件里有完整替换版本，含 `track_scroll`、思考/工具面板、输出排到面板下方、流式贴底）；
     `render_bottom` 里 `render_composer_row(app, compact, cx)` → `crate::chat_live::render_composer(app, window, compact, cx)`。

4. 编译验证（已实现 `run_command` 工具，AI 可自行执行）：

   ```bash
   cd crates/desktop && cargo build --offline && cargo test --offline
   ```

   `run_command` 权限规则：`ReadOnly` 以及 `Ask`/`Plan` 对话模式下工具不可用；
   `Ask` / `AutoEdit` 权限每次执行前弹确认卡片（允许执行 / 拒绝执行）；
   `FullAccess` 自动执行。命令在 workspace 根目录以非交互方式运行（stdin 关闭），
   默认超时 120 秒（最大 600 秒），超时或点击停止会终止进程，输出过长自动截断为头尾摘要。

## 4. 拆分后注意

- `app_parts/` / `chat_parts/` 下的片段是真正的源码，改的时候改片段，不要改包装文件。
- `*.rs.bak` 是拆分前的备份，`cargo` 不编译 `.bak`，确认无误后可删。
- 以后新写的 `.rs` 一旦接近 30k 字符就先拆，避免再次出现"读不全"。
- 大文件"读不全"已从工具层根治（`crates/desktop/src/file_tools.rs`）：`read_file` 支持
  `start_line` / `end_line` 分段读取并给出下一页提示，`edit_file` 支持精确局部替换，
  `write_file` 在未读全的大文件上拒绝更短的覆盖；拆分脚本现在只是可选方案。

## 4.1 当前构建状态（最近一次修复）

- `cargo build --offline`：通过；`cargo test --offline`：54 项通过。
- 之前未收尾的编译阻塞已修：`model_api::StreamSink` 增加生命周期参数（可借用调用方状态）、
  `app.rs::progress_text` 补齐 `ContentDelta` / `ReasoningDelta` 分支、
  `chat_live::render_composer` 与当前 `InputState` 对齐（流式 UI 补丁本身仍未接入 `app.rs` / `views/chat.rs`）。
- `file_tools.rs` 新增测试覆盖：分段读全大文件、短覆盖保护、`edit_file` 唯一匹配/`replace_all`、
  单行超长截断提示、工具定义按权限/模式开关。
- 新增 `command_tools.rs`（`run_command` 工具）并接入 `agent.rs` / `app.rs`：权限与对话模式门控、
  Ask/AutoEdit 确认卡片、FullAccess 自动执行、超时与取消终止进程、输出截断；
  测试覆盖参数校验、输出头尾截断、执行结果、超时/取消、FullAccess 自动执行与 AutoEdit 确认后执行。
  `agent::system prompt` 已引导 AI 用 `cargo build --offline` / `cargo test --offline` 验证改动。
- 已知注意点：`continue_after_write_with_progress` 续跑时 `ToolState::default()` 会重置“已完整读取”记录；
  `run_command` 确认卡片复用 `PendingWrites`/`pending_writes`，文件与命令混合确认时按钮沿用“允许修改/拒绝修改”。

## 5. 另一个待实现的计划

`docs/plans/desktop-context-management.md`（桌面端对话上下文管理：单次执行内工具结果裁剪、跨轮自动摘要压缩、圆环统计纳入 system prompt / 工具定义）—— **已实现**（2026-12-23）：
usage 解析（含缓存命中）、轮数跨确认累计、上下文分类统计与统计面板、工具结果裁剪、跨轮摘要压缩、
system prompt 重排提升缓存命中，以及 AI 输出的 markdown 渲染（`src/md.rs`）。
