# 桌面端对话上下文管理计划

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端 AI 对话 / Agent 工具调用）
> 状态：已实现（2026-12-22 记录，2026-12-23 完成，含 usage/缓存命中/markdown 渲染）
> 验证命令（在 `aiapp-client/crates/desktop` 下）：`cargo test --offline`、`cargo build --offline`

## 实现结果（2026-12-23）

- `model_api.rs`：新增 `Usage`（prompt / completion / total / cached）与 `parse_usage`，兼容 OpenAI
  `prompt_tokens_details.cached_tokens`、DeepSeek `prompt_cache_hit_tokens`、网关 `input_tokens` /
  `cache_read_input_tokens`；非流式与 SSE 都解析 usage（流式请求带 `stream_options.include_usage`，
  供应商拒绝时自动去掉重试）。
- `chat.rs`：新增 `ContextBreakdown`（system / tools / history / tool_results / other）、
  `ContextEstimate`、`ConversationStats`（累计轮数 / token / 缓存命中率 / 最近请求 prompt /
  breakdown），`Conversation.stats` 持久化（`#[serde(default)]` 兼容旧库）；`estimate_messages_tokens`
  按请求消息角色统计分类。
- `agent.rs`：`LoopState` 携带 `model_calls` / `usage`，权限确认或需求确认续跑时从 `PendingWrite` /
  `PendingQuestion` 恢复，**轮数不再清零**；新增 `Progress::{ModelUsage, ContextEstimate,
  ContextCompacted}`；`prune_tool_results` 在单轮内裁剪旧工具结果；`compact_messages_if_needed`
  跨轮超阈值时用模型摘要压缩早期对话（失败则降级为丢弃最早消息）。
- `app.rs`：`LiveTurn` 累计 usage / 轮数 / 上下文估算并写入 `conv.stats`；system prompt 把稳定的
  指令放前面、权限/模式/计划等易变内容放末尾以提高前缀缓存命中；`estimate_conversation_context`
  供 UI 估算；新增 `chat_stats_open` 与 `toggle_chat_stats`。
- `md.rs`：轻量 markdown 渲染（标题 / 段落 / 列表 / 引用 / 围栏代码块 / 分隔线，行内粗体 / 斜体 /
  行内代码 / 删除线 / 链接），用于 AI 正文、轮次正文与流式正文；有查找高亮时退回纯文本。
- `views/chat.rs`：上下文行显示 `已用 / 剩余 / 缓存命中率` 与「统计」按钮；统计面板显示调用轮数、
  累计 token（输入/输出）、缓存命中率与上下文分类（百分比 + token）；`views/dev.rs` 侧边栏每个
  对话行新增统计按钮，直接打开该对话统计面板。

## 修复（上下文统计塌成 0 / 早期对话被覆盖）

- **根因**：`app.rs::build_agent_messages_impl` 的裁剪循环里，每删一条消息又把它的 token 加回
  `used`，同时 `extra` 是重新统计剩余历史，于是 `used + extra` 恒定不变 —— 一旦对话超过预算
  （`context_size * 65%`），循环就一直删到只剩最后一条消息。UI 的 `estimate_conversation_context`
  正是走裁剪版构建器，所以超预算后圆环立刻塌到 ~0，模型也只剩 system + 最新一条，等于「覆盖」
  了之前的对话。
- 修复：删除该裁剪路径（`build_agent_messages` / `build_agent_messages_excluding` 现在都返回
  完整历史，窗口适配交给 `compact_messages_if_needed` 的摘要压缩），`estimate_conversation_context`
  改用完整历史估算；`context_usage_stats` 以「会话本身大小」为基线，不再被压缩后的请求带偏，
  且不再把 `used` 截断到窗口上限（超窗时显示真实值 + 剩余 0）。
- `ConversationStats::record_usage` 只累加总量；新增 `record_last_request` 记录**最后一次请求**的
  prompt / cached（一轮里多次模型调用的 prompt 之和不等于单次上下文占用，之前会把占用和缓存命中率
  算高）。
- 上下文不足提示：`Progress::ContextCompacted { summarized, dropped }` 分别上报「已摘要压缩」与
  「摘要失败被省略」的条数，写入 `ConversationStats::{last_summarized, last_dropped}`；输入区上方
  新增警示条（`render_context_warning`）：已省略（红）/ 已摘要压缩（黄）/ 占用 ≥80%（黄，提示新开
  对话或调大上下文大小）。本地记录始终完整保留，只有发给模型的消息被压缩。

## 背景：当前上下文行为

### 1. 跨轮对话（每次发送新消息时）

`src/app.rs` 的 `build_agent_messages` 会把本地聊天记录转为 OpenAI 请求消息：

- 预算：`config.context_size * 65 / 100`，最少 `4000` tokens。
- 用 `chat::estimate_tokens` 粗略估算 system prompt 和每条历史消息。
- 超出预算时从最早的消息开始丢弃，直到放进预算；至少保留最新一条（最新一条自身超预算仍会发送）。
- 被丢弃的消息仅不发送给模型，本地会话记录和界面显示仍完整保留。
- `chat::estimate_tokens` 规则：ASCII 字符约 4 个算 1 token，非 ASCII 字符 1 个算 1 token。
- 结果：上下文超限时模型会“忘记”早期对话，但没有摘要压缩。

### 2. 单次回复内（Agent 工具调用循环）

`src/agent.rs` 的 `run_loop`：

- 模型每次返回工具调用后执行工具并把结果追加到消息上下文，再请求模型，直到模型给出最终回复、用户点击停止，或触发异常停循环检测。
- `read_file` 单次最多返回 `MAX_READ_CHARS = 48_000` 字符（约 1 万多 tokens）；`list_files` 最多列出 400 个文件。
- 当前回复中的工具结果会持续累积，**没有**按 `context_size` 裁剪或摘要。
- 风险：连续读取多个大文件可能超过模型真实窗口，供应商返回 HTTP 400 / context length exceeded，界面显示“调用模型失败：HTTP 400：…”。
- 已具备：可取消请求、实时状态显示、工具调用小预览、重复调用检测、未知工具检测。

### 3. 界面上下文圆环

`src/views/chat.rs` 的 `context_usage_stats` / `context_ring`：

- 仅统计本地会话消息文本、补丁路径、确认卡片的估算 token（`chat::conversation_tokens`）。
- 未计入 system prompt、工具定义、工具调用中间结果；与真实请求 token 有偏差。
- 超过 70% 变黄、90% 变红，但不会阻止发送，也没有超限提示文案。

## 实施计划

### 任务 1：单次执行内上下文保护（工具结果裁剪 / 摘要）

- **目标**：在工具调用循环内避免中间结果累计超出模型窗口。
- **做法**：
  - 在 `src/agent.rs` 维护当前请求的估算 token（可复用 `chat::estimate_tokens`，按 `config.context_size` 计算预算）。
  - 接近预算时，对较早的 `read_file` / `list_files` 等工具结果做截断或摘要，保留最近结果、文件路径和关键内容；保留 system / 用户最新需求 / 最近工具结果。
  - 裁剪后向模型说明结果已截断/省略，必要时引导模型缩小读取范围。
- **验收**：模拟连续读取大量大文件不触发请求超窗；有单元测试覆盖裁剪逻辑和循环行为。
- **主要文件**：`src/agent.rs`（可能补充 `src/chat.rs` 的 token 估算辅助函数）。

### 任务 2：跨轮上下文自动压缩（超阈值摘要早期对话）

- **目标**：把“超预算直接丢弃最早消息”升级为先摘要压缩再裁剪，保留任务关键信息。
- **做法**：
  - 在发送前估算历史 token；达到阈值（如 65%~75%）时，用当前模型对较早对话生成简洁摘要（待办、已改文件、关键结论），以一条摘要消息替代被压缩段，再保留最近若干轮完整对话。
  - 压缩结果仅作用于发送给模型的消息；本地聊天记录和界面保持完整，可在 UI 中提示“已压缩早期对话”。
  - 处理压缩请求失败时的降级（退回现有裁剪策略）。
- **验收**：长对话继续提问仍保留早期任务要点；有单元测试覆盖阈值判断、压缩拼接和降级路径。
- **主要文件**：`src/app.rs`（`build_agent_messages` 及调用处）、`src/agent.rs` / `src/model_api.rs`（摘要请求）、`src/views/chat.rs`（提示展示）。

### 任务 3：上下文统计与超限提示完善

- **目标**：让圆环统计更接近真实开销，并在接近/超过上下文时明确提示。
- **做法**：
  - 统计纳入 system prompt、工具定义、当前回复的工具调用结果等近似开销；如模型响应包含 `usage`，优先使用供应商返回的 token 数。
  - 接近阈值（如 80%）或超限时在输入区/消息区给出中英文提示，必要时发送前预警；保留用户手动停止/继续能力。
  - 文案支持中英文切换与深浅色主题。
- **验收**：统计与提示逻辑有单元测试；中英文和暗色模式下文案正常。
- **主要文件**：`src/chat.rs`、`src/views/chat.rs`、`src/model_api.rs`、`src/app.rs`。
