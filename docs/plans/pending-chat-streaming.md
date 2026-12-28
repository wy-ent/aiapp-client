# 跨会话记忆 · 待办

> 这是一份"重启后照做"的交接单。客户端重启后请先读本文件。
> 关联补丁说明：`docs/plans/chat-streaming-patch.md`
>
> ⚠️ **本文件只跟踪流式对话改造，不代表其他功能可以跳过出稿**：新界面 / 新组件 / 新模块
> 仍按 `AGENTS.md`「设计稿先行」先出 `<功能>-vN.md` + `-vN.html`（并且**等用户确认后再
> 实现**）；只写在群聊消息里的「设计分析」不算出稿。

## 1. 正在做的事

对话界面改造：**流式输出 + 自动贴底滚动 + 思考/工具调用可收起预览（预览在上、输出在下）+ 多行输入框**。

## 2. 已完成（这些文件不要再改）

| 文件 | 状态 |
| --- | --- |
| `crates/desktop/src/model/api.rs` | ✅ `chat_completion_stream`（SSE，`curl -N` 逐行解析 `data:`），`ChatReply.reasoning`，`<think>…</think>` / `reasoning_content` 分离 |
| `crates/desktop/src/agent/mod.rs` | ✅ `Progress::{ContentDelta, ReasoningDelta}`、`AgentResult.reasoning`、`run_loop` 走流式并回退非流式、SSE 单测 |
| `crates/desktop/src/chat/mod.rs` | ✅ `AiMessage.thinking`（`#[serde(default)]`）、`AiMessage::ai_with_thinking`、`conversation_tokens` 计入思考 |
| `crates/desktop/src/chat/live.rs` | ✅ 流式缓冲 `push_content/push_reasoning/live_text/reset_live/clear_live`、面板 `panel_open/toggle_panel`、滚动 `scroll_handle/scroll_to_bottom`、`render_thinking_panel/render_tool_panels/render_composer` |
| `crates/desktop/src/main.rs` | ✅ 已注册 `mod chat;`（`chat/mod.rs` 内 `pub mod live;`） |
| `crates/desktop/src/workspace/git.rs` | ✅ 多仓库：`RepoEntry`、`discover_repos`、`resolve_repo`、`set_active_repo` |
| `crates/desktop/src/views/dev.rs` | ✅ 左侧项目与对话栏、导航菜单移到右侧、`git_page` 仓库切换条 |

## 3. 待办：两个文件还没打补丁

`crates/desktop/src/views/chat.rs` 和 `app/`（原 `app.rs`）上次没改，当时的理由是「超过工具单次读取上限
（约 32k 字符），读回来是截断的，整文件覆盖会把没读到的后半段（业务方法、tray / selectors / chips / composer
渲染）清掉」。这个障碍现在已消除：`read_file` 支持 `start_line` / `end_line` 分段读取，`edit_file` 支持精确
局部替换；并且 `app.rs` 已拆成 `app/` 目录，原本要改的位置对应 `app/state.rs`、`app/shell.rs`、`app/turn.rs`。

### 恢复步骤（按顺序）

1. 按 `docs/plans/chat-streaming-patch.md` 应用 6 处改动：
   - **app/**：`WorkspaceState.ai_input` 类型 `InputState` → `TextareaState`；`App::new`（`app/shell.rs`）里 `ai_input` 用 `TextareaState::new(window, cx).default_value("")`；
     `Progress` 分支（`app/turn.rs`）补 `CallingModel` / `ContentDelta` / `ReasoningDelta`（分别调 `chat::live::reset_live` / `push_content` / `push_reasoning`）；
     回合结束用 `AiMessage::ai_with_thinking(result.text, result.reasoning)`，并 `chat::live::clear_live(&conv_id)`（`pending_writes` 续跑路径同理）。
   - **views/chat.rs**：整段替换 `render_messages`（补丁文件里有完整替换版本，含 `track_scroll`、思考/工具面板、输出排到面板下方、流式贴底）；
     `render_bottom` 里 `render_composer_row(app, compact, cx)` → `crate::chat::live::render_composer(app, window, compact, cx)`。

2. 编译验证（已实现 `run_command` 工具，AI 可自行执行）：

   ```bash
   cd crates/desktop && cargo build --offline && cargo test --offline
   ```

   `run_command` 权限规则：`ReadOnly` 以及 `Ask`/`Plan` 对话模式下工具不可用；
   `Ask` / `AutoEdit` 权限每次执行前弹确认卡片（允许执行 / 拒绝执行）；
   `FullAccess` 自动执行。命令在 workspace 根目录以非交互方式运行（stdin 关闭），
   默认超时 120 秒（最大 600 秒），超时或点击停止会终止进程，输出过长自动截断为头尾摘要。

## 4. 拆分后注意

- 以后新写的 `.rs` 一旦接近 30k 字符就先按功能拆成模块目录（`app/`、`views/`、`workspace/` 这种），
  不要用 `include!` 片段拼接（旧的 `scripts/split-large-rs.py` 已删除）。
- 大文件"读不全"已从工具层根治（`crates/desktop/src/agent/file_tools.rs`）：`read_file` 支持
  `start_line` / `end_line` 分段读取并给出下一页提示，`edit_file` 支持精确局部替换，
  `write_file` 在未读全的大文件上拒绝更短的覆盖。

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

## 6. 内存优化：还没做的（2026-12-23 第二轮后留下）

对话页内存两轮优化已落地（详情 + 实测数据见 `docs/plans/desktop-chat-memory-perf.md`
第 7、8 节），目标是**常驻 footprint ≤ 200MB**；现在用户实例还是 322~379MB，
**剩下的缺口在下面 T1 / T3**，完整清单（含每条的现状、要做的事、涉及文件、验收）见该文档
**第 8 节「待办清单」**，这里只放索引：

| 编号 | 事项 | 预估收益 | 出处 |
| --- | --- | --- | --- |
| **T1** | 正文虚拟化（原 P0-3）：`views/chat.rs::render_messages` 用 `gpui_kit::component::message_scroller` 替掉 `overflow_y_scroll`，只渲染可视消息 | 60~90MB（GPUI 侧按「最大一帧」留的容量） | perf 文档 §3 P0-3、§8 T1 |
| **T6** | 新 release 复测：第二轮四处改动只做了单测 + 构建验证，**还没在真实构建上量过** | — | perf 文档 §7.4、§8 T6 |
| T2 | IOSurface 88MB：`gpui-fast` 的 `setMaximumDrawableCount(3)` → 2（跨仓库） | 最多 29MB | §8 T2 |
| T3 | `chat_store.json` 按对话懒加载 / 换出（常驻 ~25MB） | 15~20MB | §8 T3 |
| T4 | `chat_save_buf` 常驻 ~17MB 是否值得回收（待实测） | 0~17MB | §8 T4 |
| T5 | 累积的「中等块」来源定位（先做 T1 再看还在不在） | 未知 | §8 T5 |
| T7 | 保存的序列化仍在 UI 线程（`encode_store_into`） | ~~卡顿~~ 实测 ~9ms，**关掉不做** | §8 T7、§9.1 |
| T8 | 本地 `load_target`（打开 / 切换项目）仍是同步 git status + 树扫描 | 切换卡顿 | §8 T8、§9.3 |

> **第三轮（2026-12-23 晚）已做**：用户反馈「每轮任务结束卡一下」——主因是
> `patches_from_status` 对仓库里**每个**变更文件跑一次 `git diff`（78 个脏文件 ≈ 2s，在 UI 线程）。
> 现已改 `--numstat`（两次 git）、回合簿记下沉后台、本地工作区刷新改后台快照（与远程同一套）。
> 记录见 perf 文档 §9。**需要真机复测**：跑一轮写文件的对话，看结束那一下是否还卡。

建议顺序：**T1 → T6（复测对比）→ 视数字决定 T2 / T3 / T4**。
已排除的方向（不用再查）见 perf 文档 §6 与 §7.1 末尾（含实测无效的 `malloc_zone_pressure_relief`）。
