# 项目需求与待办（项目详情 → 需求与待办）

状态：**已实现**（界面稿 `project-todos-requirements-v1.html`，产物目录 `~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/`）

## 背景

项目里的「要做的事」（待办、待确认的需求）以前只能往「项目记忆」文本框里堆，写进记忆后
就变成一段长文，不能勾选完成、不能区分状态，也没法在对话里点名其中的某一条。

## 目标

1. 项目详情新增「需求与待办」一页：需求卡片（标题 / 描述 / 状态 / 优先级）+ 待办行
   （勾选完成、可挂某条需求下），用户可以直接新建；**AI 也能创建**。
2. 对话时**可以读到**：项目里还没做完的需求 / 待办进系统提示（`Project::prompt_context`
   末尾的 `items_prompt_context`），模型不用去记忆文档里翻。
3. 对话时**可以选**：输入框上方「需求与待办」chip 点开勾选，勾上的条目在发送那一刻
   快照进这条用户消息（`AiMessage::items`），附在该条消息末尾带给模型，发送后清空。
4. 项目记忆页给一行引导：待办 / 需求记在「需求与待办」，不用抄进记忆文档。

## 数据结构（`chat/mod.rs`）

* `ProjectRequirement { id: req_<seq>, title, detail, status: RequirementStatus, priority: ItemPriority, created_by: Option<String>, created_at }`
* `ProjectTodo { id: todo_<seq>, text, done, requirement_id: Option<String>, created_by, created_at }`
* `RequirementStatus`：`Open`（待确认）/ `InProgress`（进行中）/ `Done`（已实现），点状态标签切到下一个。
* `ItemPriority`：`High` / `Medium`（默认）/ `Low`。
* `created_by`：`None` = 用户，`Some("ai")` = 主助手，`Some(<员工 id>)` = 那位员工。
* `Project` 新增 `requirements: Vec<ProjectRequirement>` / `todos: Vec<ProjectTodo>`，
  都带 `#[serde(default)]`，**老 `chat_store.json` 缺字段按空处理**（有单测）。
* 上限：需求 200 条、待办 300 条，超了丢最旧的一条；标题 120 字、描述 600 字。
* 勾选状态存在 `Conversation::picked_items: Vec<String>`（`req:<id>` / `todo:<id>`），
  快照落盘在 `AiMessage::items: Vec<PickedItem>`（发送那一刻的快照，之后改条目不影响已发消息）。
* AI 记入的提示条：`AiMessage::item_notices: Vec<ItemNotice>`（最多 `MAX_ITEM_NOTICES = 3`），
  `ItemNoticeStatus`：`Saved` / `Undone` / `Failed`。

## 提示词改动

* `Project::items_prompt_context()`（拼在 `prompt_context()` 末尾）：列还没做完的需求
  （`[状态][优先级] 标题 — 描述`）与未勾选的待办（带「under requirement: 标题」），各最多
  30 条；末尾一句告诉模型用 `project_items` 工具记新条目。
* 用户消息末尾（`app/prompt.rs` 的 `items_note`）：勾选条目按 `- [需求] 标题 — 描述`
  附在这条消息后面，不进系统提示（不破坏前缀缓存，不同轮互不影响）。
* 新工具 `project_items`（`agent/items.rs`）：
  `action: create_requirement | create_todo`、`title`、`detail?`、`priority?`、
  `requirement?`（待办挂在同名需求下）。参数在 agent 线程先校验（动作是否认识、标题非空、
  截断）；条目本身由 App 侧 `commit_item_notices` 写进 chat store（agent 线程拿不到 store）。
  团队成员（只读 sub-agent）没有这个工具，也拒收。

## 界面

* 项目详情 tab 顺序：AI 团队 › 项目记忆 › **需求与待办** › 能力 › 文件配置 › 产物。
  顶部，分段筛选「全部 · N / 需求 · N / 待办 · N」和「新建需求」按钮；需求卡片上点一下状态
  标签切到下一个状态，右侧垃圾桶删除；待办行左侧勾选框、关联需求 pill、建者、时间、删除；
  底部行内输入框 + 「添加」按钮，回车保存。两个分区都空时给一张说明卡。
* 「新建需求」弹窗（`views/project.rs` 的 `render_item_modal`，root 叠加）：标题、描述、
  优先级三选一；标题或描述里回车也会提交，标题为空时什么都不做。
* 对话页输入框上方选择器行新增「需求与待办」chip（在 连接器 与 协作 之间），点开是勾选
  面板（未完成的需求 / 待办，最多各 20 行，已勾的高亮）；已勾的条目以 chip 一排显示在
  输入框上方，点 × 取消。
* 助手回复下方：AI 记入的条目出提示条（绿=待办 / 蓝=需求），带「撤销」；已撤销 / 失败灰底。
* 项目记忆 tab：有待办或需求时，在说明文字下面加一行「待办 N 条、需求 M 条记在「需求与
  待办」，不用抄到这里来」+「去查看」按钮（切到那一页）。

## 与界面稿的差异

* 勾选面板里**没有做搜索框**（按 未完成 + 最多 20 行 截断），下拉里也没有「需求 / 待办」分组小标题。
* 没有做 `@` 提及浮层里的需求 / 待办分组（3b），勾选走 chip 下拉这一条路。
* 没有做需求卡片上的「编辑」按钮（铅笔）：状态点标签切换、优先级新建时选定后不可改
  （`Project::set_requirement_priority` 已留好，界面未接）。
* 待办不能通过界面手动选「挂在哪条需求下」：只有 AI 工具 `requirement` 参数会关联。
* AI 的提示条只有「撤销」，没有「查看」展开区。

## 验证

* `cargo check --offline --all-targets` 通过。
* `cargo test --offline`：422 passed（新增 `chat::tests::project_requirements_and_todos_round_trip`、
  `legacy_project_json_without_items_deserializes`、`picked_items_survive_a_message_round_trip`、
  `agent::items::tests::*` 3 个）。
* `cargo build --release --offline` 通过（只构建，未跑 release 测试）。

## 关键文件

`chat/mod.rs`（数据结构、`Project::*item*`、`items_prompt_context`、`picked_item_snapshots`）、
`app/items.rs`（新：App 动作 + AI 提示条记账 / 撤销）、`app/state.rs`（`ProjectTab::Items`、
`ItemFilter`、`ItemModalDraft`、`ChatTray::Items`、输入框实体）、`app/shell.rs`（订阅回车、
弹窗叠加）、`app/chat.rs`（发送时快照勾选）、`app/prompt.rs`（`items_note`）、
`app/turn.rs`（`commit_item_notices` / `attach_item_notices`）、`agent/items.rs`（新：`project_items` 工具）、
`agent/mod.rs`（注册工具、`AgentResult::item_notices`）、`views/project.rs`（需求与待办 tab +
新建需求弹窗 + 记忆页引导行）、`views/items.rs`（新：提示条渲染）、`views/chat.rs`（chip 下拉、
已选 chip 行、提示条接线）、`chat/live.rs`（`ToolKind::ProjectItem` 图标）。
