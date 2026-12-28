# AI 团队：和员工对话 / 拉群协作设计稿

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端 AI 对话）
> 状态：已实现
> 关联：`chat::TEAM_MEMBERS`（固定 6 位角色）、`agent/team.rs`（团队协作 + 群聊编排）、
> `ProjectTeam`（项目里启用的成员）

## 背景

之前「AI 团队」只是普通对话里的一个**只读并行调研阶段**：每个已启用成员各自读一遍
工作区、写一段结论，主 agent 汇总后落地。成员之间互不可见，用户也不能单独找某位
员工干活 —— 角色只是提示词里的一张名单。

用户想要的是「一个角色就是一个员工」：

1. 可以**和某位员工单聊**，这条对话里的活就由这位员工负责；
2. 可以**把几位员工拉进一个群**，用户说一句话，成员依次发言、互相 `@` 交办，
   最后由组长带着结论**真的落地执行**（改文件、跑命令，权限 / 模式 / 确认卡全复用）。

## 数据模型（`chat/mod.rs`）

### 会话类型 `TeamChatKind`

```rust
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamChatKind {
    #[default]
    Agent,                                   // 普通对话（主 agent 干活）
    Direct { member: String },               // 和某位员工单聊
    Group  { members: Vec<String> },         // 员工群聊
}
```

* 存在 `Conversation::kind`，`#[serde(default)]`：老数据缺字段时按 `Agent` 处理。
* `is_agent()` / `is_direct()` / `is_group()`、`member_ids()`、`badge()`
  （会话列表的「单聊 / 协作」小标记）。
* `Conversation::is_team_chat()`：非普通对话。这类对话**不再跑**普通对话的只读并行
  调研阶段（`team_roster_for_turn` / `team_collab_available` / `team_collab_on`
  对它们直接返回空 / false），也不会让模型自动起标题（`accepts_auto_title` 返回
  false，标题就是员工名）。
* `Conversation::team_lead()`：单聊是那位员工；群聊是**组长**（`group_executor_id`）。
* `Conversation::group_executor_id()`：用户在最新一条请求里 `@` 了谁就由谁执行，
  没点名就是群里排第一位的成员。`chat::pick_group_executor` 同时认中文名、英文名
  与角色名（`@小码` / `@Ma` / `@前端实现`），按出现先后取第一位。
* `Conversation::team_members_of_kind()`：解析成 `&'static TeamMember` 列表。
* `Conversation::toggle_group_member(id)`：拉人 / 踢人；群里至少留 1 人。

### 发言者 `AiMessage::speaker`

```rust
#[serde(default)]
pub speaker: Option<String>,   // TEAM_MEMBERS 的 id
```

* `AiMessage::ai_from(speaker, text)` / `with_speaker(Option<String>)` /
  `speaker_label()`（`小码 · 前端实现`）。
* 员工单聊、员工群聊里由员工说出的消息带这个字段；用户自己说的、普通对话里的
  主 agent 回复为 `None`。渲染时据此显示员工头像与「姓名 · 角色」。
* 老数据里的 `speaker` 缺字段按 `None` 读入（`AiMessageWire` 也补了该字段）。

## 单聊

* 入口：`App::open_direct_chat(project_path, member_id, window, cx)`。
  一位员工在一个项目里**只有一条**单聊，再次点击直接切回那条对话（历史不丢）。
  新建时开场白是这位员工口吻的自我介绍（`AiMessage::ai_from(member.id, …)`）。
* system prompt：`team_persona_intro` 把开头的「你是 aiapp 的编程助手」换成这位
  员工的人设（姓名 / 角色 / 职责），并说明这是单聊、活由它自己做。
* 回合：走普通的那条主 agent 循环（工具、权限、确认卡、写盘守卫完全一致），
  回合收尾 `finish_agent_turn` 给回复打上 `speaker`（`outcome.speaker` 或单聊的
  那位员工）。

## 群聊编排（`agent/team.rs::run_group`）

一次群聊回合分两步：

1. **成员依次发言**（除组长外，按群内顺序，`MAX_GROUP_STEPS = 4` 上限）：
   * 每位成员一次只读子 agent 循环（`run_sub_agent`，只有 `list_files` /
     `read_file`），人设是 `group_member_system_prompt`：自己的人设 + 群里都有谁
     + 组长是谁 + 只读约束 + 「写 @<名字> 交办，被点到的人这一轮会补一次发言」。
   * 它看到的东西：自己的系统提示、群聊之前的记录（`transcript`，调用方从
     会话记录里截最近两条）、本轮已发过的言（`本轮已经发过的言`）、用户当前请求。
   * 发言里 `@` 到的同伴（`mentions_in`，认姓名 / 角色）会排到队尾补一次发言；
     同一位成员同一轮最多发言 `MAX_SPEAK_PER_MEMBER = 2` 次，已在队列里的不重复入队。
   * 每次发言前发 `Progress::Speaking { id, name, detail }`（声明「现在是我在说」：
     只更新状态行，不往时间线插卡片）；发言以 `GroupMessage { member, text }` 计入
     `spoken`。
2. **组长落地执行**：`merge_group_reports` 把群聊记录（`===== 群聊记录 =====` +
   逐条 `<姓名 · 角色>: 发言`，每条截断到 `MEMBER_REPORT_CHARS = 600` 字符）并进
   组长最后一个 user 消息，然后跑 `run_with_live_permission_scoped`——与普通对话
   同一条路（权限 / 模式 / 确认卡 / `fs_guard` / CAS 全部复用），所以群聊能真的
   改文件、跑命令。**落地执行前先发一次
   `Progress::Speaking { id: executor.id, name: executor.label(), detail: "" }`**：
   之后这一轮的「正在调用模型（第 N 轮）…」「正在执行 …」都挂在组长名下（见第五期）。

返回值：`GroupRun { messages, result }`，其中 `result.speaker = Some(executor.id)`、
`result.group_messages = spoken.clone()`（`AgentResult` 新增的两个字段，其他构造处
按 `None` / 空补齐）。

回合收尾（`app.rs::finish_agent_turn`）：先把 `outcome.group_messages` 里每位成员的
发言作为独立消息（`AiMessage::ai_from(member.id, text)`）写进会话记录，再写组长的
回复 —— 这样即使组长因权限确认中断续跑，群聊记录也不会丢。

状态行：`progress_text(event, speaker)` 负责文案，`with_speaker` 把当前发言人拼在
前面 ——「前端工程师 · 前端实现 正在调用模型（第 18 轮）…」。`Speaking` 带 `detail`
时是「{姓名 · 角色} 正在发言（{detail}）…」，`detail` 为空时是「{姓名 · 角色} 正在
思考…」；`Speaking` 自己就是发言人声明，不再重复加前缀。详见「第五期」。

## 应用层（`app.rs`）

* `TeamGroupDraft { project_path, selected }` + `App::team_group_modal`：
  建群弹窗的草稿。
* `open_group_modal(project_path, preselected, cx)`：打开建群弹窗（可预选成员）；
  `toggle_group_draft_member` / `close_group_modal` / `confirm_group_chat`
  （至少 2 位才能建群，按 `TEAM_MEMBERS` 固定顺序建群，标题是成员姓名列表，
  开场白说明规则；不足 2 位给出提示）。
* `toggle_group_member(conversation_id, member_id, cx)`：群聊里拉人 / 踢人，
  标题跟着更新（`names.join("、")`），最后一个成员不允许移出。
* `start_agent_turn`：群聊对话改走 `run_group`（传入成员、组长、用户请求、
  群聊之前的记录）；单聊 / 普通对话走原来的路径。
* `build_agent_messages_impl` → `team_persona_intro`：普通对话是通用助手，单聊是
  该员工，群聊是组长（并列出群成员）。
* `group_transcript(conv)`：群聊之前的记录（最近两条非本次请求的消息，带发言者，
  各截 400 字符）。
* `teammate_of(&TeamMember) -> Teammate`：把静态角色表转成 agent 线程可用的
  `Teammate`。

## 界面

### `views/chat.rs`

* **消息气泡**：AI 消息带 `speaker` 时，正文上方显示「姓名 · 角色」（员工角色配色），
  头像换成员工头像（首字 + 角色配色）；普通回复保持助手头像。
* **输入框下方的 chip**（`team_chat_chip`，`render_composer_toolbar`）：单聊显示「小码 · 前端实现」，
  群聊显示「群聊：小艾、小码、小检」，点开的是成员面板（面板仍贴在输入框上方）。
* **成员面板**（`render_tray` 的 `ChatTray::Team` → `team_chat_tray`）：
  * 单聊：这位员工的资料 +「拉人协作」按钮（把这位员工先勾上）；
  * 群聊：全部员工的列表，点一下拉进群、再点一下移出群，并说明「@ 谁的姓名就由
    谁落地执行」。
  * 普通对话的「团队协作点名」面板保持原样。
* **建群弹窗**（`render_team_group_modal`）：员工卡片网格（勾选 / 取消）、已选人数、
  「取消」/「创建协作」。

### `views/dev.rs`

* 会话列表：单聊行显示员工头像（首字 + 角色配色），群聊行用群组图标，标题后跟
  「单聊」/「协作」小标记（`TeamChatKind::badge`）。
* 侧边栏项目行的 `Users` 按钮、项目下拉菜单的「拉群协作」：直接在这个项目里打开
  建群弹窗（预选项目里已启用的成员）。

### `views/project.rs` / `views/normal.rs`

* 项目详情 → AI 团队：成员卡片加宽并多一个「对话」按钮（`open_direct_chat`），
  区块标题行加「拉群协作」按钮（预选已启用成员，`open_group_modal`）。
* 普通模式「AI 团队」页：卡片读**当前打开项目的员工名单**（`active_roster()`，员工是
  项目级的数据），每张卡片有「和 TA 对话」，页头有「拉群协作」。两者都需要已有打开的
  项目（`active_project`），没有时给出提示而不是静默失败。

## 测试

* `chat::tests`：
  * `team_chat_kind_roundtrips_and_stays_backward_compatible`：三种会话类型的
    序列化往返与老数据兼容（缺 `kind` 按 `Agent`）；
  * `group_chat_members_toggle_and_executor_is_the_mentioned_one`：群成员增删、
    至少留 1 人、`@` 谁就由谁执行、`AiMessage::speaker` 与 `speaker_label`；
  * `group_executor_pick_prefers_the_first_mention_and_falls_back_to_the_lead`：
    多个 `@` 取最先出现的，没点名回落到第一位成员。
* `agent/team.rs::tests`：
  * `group_chat_lets_members_talk_to_each_other_then_the_lead_executes`：两位成员
    依次发言（只读工具、知道组长与群成员、后发言的看到先发言的），组长请求里带
    群聊记录且能流式调用真实工具；
  * `a_member_mentioning_a_teammate_gets_a_follow_up_turn`：被 `@` 的同伴排到队尾
    补一次发言（同一成员最多两次）；
  * `group_prompts_describe_the_roster_the_lead_and_the_earlier_speech`：成员提示词
    与成员消息的内容检查。

## 已知限制

* 群聊里成员发言是**只读**的（只有 `list_files` / `read_file`）：写文件、跑命令
  统一由组长执行，避免并发写冲突。
* 每轮群聊最多 4 次成员发言（含被 `@` 补发的），同一位成员最多 2 次：成本可预期。
* 群聊的成员只会看到最近两条群聊记录（各截 400 字符），不是完整历史。
* 单聊 / 群聊的消息在回合结束后一次性写入记录（成员发言不是逐字流式上屏），
  写作过程中状态行显示「XX 正在发言…」。
* 群聊里 `@` 的执行者只在**最新一条用户请求**里识别；成员发言里的 `@` 只影响
  「谁补一次发言」，不影响谁落地执行。

---

# 界面改版（第二期）：飞书 / 企微式聊天

> 状态：已实现
> 目标：把「AI 团队」从「提示词里的名单」做成真正的聊天客户端 —— 左侧是会话列表
> （单聊 / 群聊 / 通知 / 通讯录），右侧是聊天界面，消息只显示大模型完成后的输出，
> 角色详情里能看清每位员工的角色、技能与能力。

## 数据与纯逻辑（`chat/mod.rs`）

* `TeamMember` 新增两个字段（角色详情的来源）：
  * `skills: Vec<String>` —— 技能标签（每人 3 条，自带员工那份随语言切换）；
  * `ability: String` —— 能力说明（一句话：能独立做到什么程度，包括在群聊里只读、
    由组长落地这类边界）。
  * 配套方法：`skills()`、`ability()`、`initial()`（头像首字）、`label()`
    （「姓名 · 角色」）。
* ~~`ChatSection`（`Direct` / `Group` / `Agent`）~~：**已删除**。左侧列表不再按
  「单聊 / 群聊 / 对话」分节，每个项目就是一份连续列表（员工单聊、员工群聊、普通对话
  混排）；「拉群协作」与群聊的区分只剩行内的 `badge()` / `group_member_count()`。
* `Conversation` 的群聊形态判定：`is_group_like()`（群聊会话，或 `team_pick()` 非空）、
  `group_member_count()`（群聊是群成员数，拉群协作是点名的员工数）、`badge()`
  （`协作` / `单聊` / 空）。
* `resolve_member(roster, id) -> Option<Cow<TeamMember>>`：渲染用的员工解析，先是项目
  名单（命中就借用、不分配），再是内置默认名单，最后把 id 当姓名 —— 员工被删掉 / 老数据 /
  远程项目还没读到名单时，消息与计划上的 `speaker` 仍能显示出头像与「姓名 · 角色」。
* `NoticeKind`（`Confirmation` / `Unread` / `Todo`）+ `ChatNotice` + `chat_notices()`：
  左侧顶部「通知」区。每条会话最多一条（取优先级最高：待确认 > 新回复 > 待办），
  同级按更新时间从新到旧，最多 `NOTICE_LIMIT = 5` 条。
* `Conversation::last_preview(max_chars, roster)` + `one_line()`：列表第二行的消息摘要。
  员工发言带「姓名：」、用户消息带「我：」、普通对话的助手回复直接是正文；换行与
  连续空白折叠成一个空格，按字符数截断（列表里用 `CONV_PREVIEW_CHARS = 42`）。

## 应用层（`app/…`）

* `App::chat_info_open`（右侧「聊天信息」面板是否展开）。
* `toggle_chat_info_panel`：右侧面板的开关。
* ~~左侧「我的员工」通讯录~~：**已删除**（`team_roster_open` / `toggle_team_roster` /
  `chat_with_member` 一并移除）。和某位员工单聊的入口改由「AI 团队」页（`views/normal.rs`）
  与项目详情页的 `open_direct_chat` 提供。

## 左侧会话列表（`views/dev.rs`）

自上而下：

1. 搜索框（原有，搜索消息内容）。
2. **通知区**（`notice_section`）：待确认 / 新回复 / 待办 的会话，一行一条（图标 +
   标题 + 「待确认 · 项目名」+ 时间），点一条跳到那条会话。
3. **项目分组**：每个项目一份连续列表 —— 员工单聊、员工群聊、普通对话混排，不分节、
   也没有独立的「我的员工」通讯录区块（已删除；单聊入口见「AI 团队」页与项目详情页）。
   顺序取自 `sorted_conversations`（置顶优先，其余按最近更新倒序）。每行改成飞书式两行：
   第一行是头像 + 标题 +（单聊/协作）标记 + 置顶/待办/状态 + 时间或「待确认」，第二行是
   `last_preview` 摘要；行尾仍是删除按钮，右键仍是置顶 / 待办。渲染在 `conversation_row`。

## 右侧聊天界面（`views/dev.rs` + `views/chat.rs`）

* **页头**（`chat_page`）：对端头像（员工头像 / 群组图标 / 助手徽标）+ 名称 + 一行
  副标题（员工：`角色 · 项目名`；群聊：`成员名 · 项目名`；普通对话：`项目名 · 路径`），
  右侧是「角色详情 / 群信息 / 助手信息」按钮（切换右侧面板）、搜索、代码工作台。
* **聊天气泡**（`render_messages`）：员工单聊 / 群聊里每条发言是一颗气泡
  （`SURFACE_SOFT` + 细边框），员工消息的头像用角色配色；用户消息仍是右侧蓝气泡。
* **只显示大模型完成后的输出**：判定收在 `Conversation::shows_final_output_only()`
  里，聊天区据此取 `final_only`：
  * 员工单聊 / 员工群聊（`is_team_chat()`）；
  * 点名了团队成员协作的对话（`!team_pick().is_empty()`）—— 也就是普通 / 开发者模式
    里「拉群协作」点进 1–2 位员工的对话；
  * **AI 团队模式（全员参与）与没点名的普通编程对话保留原来的时间线**。

  这些会话里不再画思考面板、工具调用卡片、每轮中间文本与已处理的确认卡（`timeline`
  取空切片）；流式阶段也只留底部一行状态（「小码 · 前端实现 正在发言…」），头像跟着
  换成那位员工。气泡样式与「这一轮没有文字输出」占位只看 `team_chat`（单聊 / 群聊），
  点名协作的对话仍是普通回复排版。待确认卡依旧固定在输入框上方
  （`render_pinned_confirmation`），审批不会被藏掉。
* **右侧「聊天信息」面板**（`chat::render_peer_panel`）：
  * 单聊 → `role_detail_card`：头像 + 姓名 + 角色标签，下面三节「职责 / 技能 / 能力」
    （技能是彩色标签），底部「拉人协作」；
  * 群聊 → 成员数、成员姓名、规则说明，再加六位员工的卡片（角色、技能标签、能力），
    点一下拉进群、再点一下移出群（`toggle_group_member`）；
  * 普通对话 → `assistant_detail_card`：主助手的技能与能力说明。

## 测试（`chat/mod.rs::tests` 新增）

* `team_members_carry_role_skills_and_ability`：每位员工都有非空的角色 / 技能 / 能力，
  头像首字与「姓名 · 角色」一致，id 唯一可回查；
* `chat_sections_split_direct_group_and_agent_chats`：三种会话归到三个分区，分区顺序固定；
* `last_preview_marks_the_speaker_and_collapses_newlines`：员工发言带姓名前缀、用户消息
  带「我：」、普通对话不加前缀、换行折叠、按字符数截断；
* `notices_rank_confirmations_over_unread_and_todo`：一条会话只出一条通知，待确认优先，
  没动静的会话不进通知区，条数受上限约束；
* `final_output_only_covers_team_chats_and_named_collaborators`：普通对话保留过程；
  点名 / 取消点名团队成员时判定随之翻转；员工单聊与群聊恒为只显示最终输出。

## 已知限制

* 「通知」区没有「全部已读 / 忽略」按钮：点进那条会话即可清掉未读点。
* 会话列表没有消息时间分组（消息本身不带时间戳）。
* 右侧面板宽度固定 288px，不参与拖拽；是否展开是会话级开关（切换会话不会自动关）。
* 员工通讯录的展开状态只存在内存里，重启回到默认（展开）。
* 「只显示最终输出」把过程藏起来后没有「查看过程」开关：点名协作的对话要看思考 /
  工具调用，暂时只能去产物与工具面板；如需要可以在头部加一个临时开关。

---

# 界面改版（第三期）：群聊标记 / 计划按员工分组 / 员工解析兜底

> 状态：已实现
> 起因：开发者模式「拉群协作」的聊天名被成员名占了位、列表上没有群聊标记与人数；员工发言
> 与计划在名单取不到时没有姓名与头像；计划面板要同时显示多位员工各自的计划。

## 数据与纯逻辑（`chat/mod.rs`）

* **员工解析兜底**：`resolve_member(roster, id) -> Option<Cow<'_, TeamMember>>` ——
  项目名单 → 内置默认名单 → 用 id 当姓名。渲染处（消息头像 / 姓名、计划面板的
  负责人、群信息面板、左侧列表头像与页头）都改用它，员工被删掉、老数据、远程项目
  还没读到名单时也不会悄悄退化成助手气泡。
* **群聊形态**（点名协作也算群聊）：
  * `Conversation::is_group_like()`：`kind.is_group() || !team_pick().is_empty()`；
  * `Conversation::group_member_count()`：群聊取群成员数、拉群协作取点名员工数；
  * `Conversation::badge()`：`协作`（两种都算）/ `单聊` / 空；
  * ~~`Conversation::chat_section()` + `ChatSection::of(&Conversation)`~~：已随分节一并
    删除（侧边栏不再分区）。
* **群聊标题由模型生成**：`accepts_auto_title` 里员工群聊（`kind.is_group()` 且尚未
  `title_auto`）一律允许起标题 —— 建群时的临时标题是成员名列表，和第一条消息推出来
  的 provisional 不一样，以前因此永远替换不掉。起过一次名字之后由 `title_auto` 守住，
  用户自己改的标题也不会被动；员工单聊的标题仍固定为那位员工的名字。
* **自带员工只叫角色名**：`BUILTIN_MEMBERS` 的名字是产品经理 / 设计师 / 前端工程师 /
  后端工程师 / 测试工程师（角色是需求分析 / 界面与交互设计 / 前端实现 / 后端与数据 /
  测试验证），不再带「小艾 / 小码」这类昵称。设计原先拆成「交互设计师」（`ux`）与
  「界面设计师」（`ui`）两位，现在合成一位「设计师」（id 沿用 `ux`，技能是流程梳理 /
  布局设计 / 配色方案，能力覆盖交互流程与界面布局配色）。
* **老数据迁移**：`ProjectTeam::rename_legacy_builtins()` 把姓名还是旧名字的自带员工
  （`LEGACY_BUILTIN_NAMES`：小艾 / 小绘 / 小蓝 / 小码 / 小析 / 小检，含英文名，以及
  合并前的 交互设计师 / 界面设计师）整份换成现在的默认资料（姓名 / 角色 / 职责 / 技能 /
  能力），用户自己改过的姓名与自定义员工不动；`ProjectTeam::merge_split_designer()`
  把名单里还留着的 `ui` 那位并进 `ux`（`ui` 被用户改过、而 `ux` 那位还是自带资料时
  保住用户改的那份）；`Conversation::migrate_legacy_member_ids()` 把会话里出现的 `ui`
  （点名成员 / 单聊对象 / 群成员 / 消息与计划的 `speaker`）归到 `ux` 并去重；
  `canonical_member_id()` 供 `resolve_member()` 渲染兜底时用。以上都由
  `ChatStore::migrate_rosters()` 在读盘时顺带调用。

## 界面

### `views/chat.rs`

* 员工发言的姓名行改成「姓名（INK 半粗）+ 角色小标签（角色配色）」，头像 24px；
  解析走 `resolve_member`。
* 计划面板（`render_plan_panel`）：负责人用 `resolve_member` 解析；**多于一份时**顶部
  多一行「N 位员工各有执行计划」，每张卡仍是「头像 + 姓名 · 角色 + 进度条 + 步骤」，
  各自可收起 / 展开、各自有「消息 #N」跳转。
* 右侧面板（`render_peer_panel`）：点名的「拉群协作」不再显示成「助手信息」，而是
  「群信息」+「N 位协作员工」，逐位列出角色详情卡片（角色 / 职责 / 技能 / 能力），
  并说明改协作成员要点输入框下方的「团队」标记。

### `views/dev.rs`

* `ConvSnapshot` 多出 `section` / `badge` / `group_like`，都取自会话级方法：左侧列表
  与聊天页头对**拉群协作**也显示「协作」+「N 人」，聊天名仍用模型生成的标题；
  页头头像、副标题（群里都有谁）与「群信息」按钮同样按群聊处理。

### `snapshot.rs`

* 修好失效的 `normal-team-pick` 场景（`toggle_project_member` 已随名单改动消失）。
* 新增两个无头快照场景：
  * `team-group`：员工群聊（三条成员发言 + 两位员工各自的计划 + 右侧群信息面板）；
  * `team-pick`：开发者模式「拉群协作」（点名两位员工，标题是生成的聊天名，列表带
    「协作」+「2 人」）。

## 测试

* 修好此前编译不过的一批旧测试（`team_lead` / `group_executor_id` /
  `toggle_group_member` / `pick_group_executor` / `last_preview` 补上 `roster` 参数、
  `TEAM_MEMBERS` 换成 `default_roster()`、`MemberReport` / `GroupMessage` 字面量补
  `plan`）；成员工具断言改成「有 `update_plan`、没有写 /
  命令 / 确认工具」（成员可以发布自己的计划）。
* 新增：
  * `group_chat_title_is_generated_by_the_model_not_the_member_names`；
  * `resolve_member_falls_back_to_builtin_and_then_to_the_id`（含「旧 id `ui` 归到
    设计师」一条）；
  * `legacy_rosters_migrate_to_role_names_without_touching_custom_ones`；
  * `conversation_plan_progress_counts_done_steps` / 计划下标测试改成新 API，并覆盖
    「三位员工各一份计划、同一员工再发布只覆盖自己那份」。
* 设计合并（第四期）新增：`the_split_designer_roles_merge_into_one_builtin`、
  `split_designer_rosters_merge_into_one_member`（两位设计并一位 / 用户改过的那份
  保住 / 只剩 `ui` 一位时换 id）、`conversations_migrate_legacy_designer_ids`
  （会话里点名、单聊对象、群成员、消息与计划的 `speaker` 全部归位，重复执行无改动）。
* 状态行发言人（第五期）新增：`status_line_carries_the_employee_that_is_speaking`
  （声明后每句进度带名字、前缀只加一次、心跳沿用、换人跟着换、快照带 `speaker_id`；
  没声明的普通对话文案不变）、`opening_speaker_follows_the_conversation_kind`
  （单聊 → 那位员工、群聊 → 组长、群里 @ 谁谁落地、普通对话 → 无、名单为空时内置
  名单兜底）、`group_chat_declares_the_lead_as_speaker_before_it_executes`
  （组长的声明在它自己的模型调用之前、`detail` 为空）。

## 第四期：交互设计师 / 界面设计师合并为「设计师」

* 自带名单从 6 位变成 5 位：产品经理 / **设计师** / 前端工程师 / 后端工程师 /
  测试工程师；`ux` 仍是原来的位置（产品经理之后），`ui` 这个人不再存在。
* 老项目名单（含两位设计）读盘时由 `merge_split_designer()` 合并：`ux` 那位还是
  自带旧资料、而 `ui` 那位被用户改过时保住用户改的那份；`ux` 那位还是自带资料的话
  `rename_legacy_builtins()` 会把整份资料换成现在的默认（技能 / 能力一起换）。
* 老会话里 `ui` 的痕迹（点名的成员、单聊对象、群成员、消息与计划的 `speaker`）由
  `migrate_legacy_member_ids()` 归到 `ux`；`resolve_member()` 也走
  `canonical_member_id()`，所以即使还没来得及迁移，老消息也不会丢掉头像与姓名。
* 用户可见文案里列举自带员工的地方（`views/project.rs` 的说明、`app/project.rs` 的
  注释）同步改成 5 位。

## 第五期：状态行带上发言人（「正在调用模型（第 N 轮）…」是谁在说）

问题：群聊里成员说完之后，组长落地执行的每一句进度（「正在调用模型（第 18 轮）…」）
都没有署名 —— `Progress::Speaking` 只在成员发言阶段发一次，其余进度根本不带发言人。
单聊更彻底：整轮从来没发过 `Speaking`，状态行从头到尾没有名字（只有头像能看出是谁）。

* **`Progress::Speaking` 语义扩成「当前发言人」**：`Speaking { id, name, detail }`。
  发一次声明之后就一直是这位员工在说，直到下一条 `Speaking` 换人；`detail` 为空
  表示「正在思考…」，有 `detail` 是「正在发言（…）…」。
* **`agent/team.rs`**：成员发言带 `id`；**组长落地执行前再声明一次自己**
  （`detail` 为空），于是组长那一段模型调用 / 工具执行都带着组长的名字。
* **`app/turn.rs`**：`LiveTurn` 记 `speaker`（「姓名 · 角色」）/`speaker_id`；
  `progress_text(event, speaker)` 用 `with_speaker` 给「调用模型 / 执行工具 /
  已完成 / 上下文压缩 / 模式切换」这些状态统一加前缀，心跳沿用已带前缀的
  `tool_status`（`tool_wait_status` 一起加前缀），所以不会漏也不会重复加；
  `LiveSnapshot` / `LiveView` 带上 `speaker_id` 并纳入「有没有变化」的比较。
* **开局就声明发言人**（`app/team.rs::opening_speaker` + `App::opening_speaker_of`，
  在 `launch_agent_turn` 里生效）：员工单聊是那位员工，员工群聊是组长（用户 @ 到谁
  就由谁落地）。起始 `chat_status` 与 `LiveTurn` 都带上发言人，所以从第一句进度起
  就有名字；确认后续跑 / 重试走的也是同一条路。员工被删掉 / 老数据里存着旧 id 时由
  `chat::resolve_member` 兜底解析，不会退化成无名进度。普通对话与拉群协作没有固定
  发言人（`None`），文案保持原样。
* **`views/chat.rs`**：运行中那一行的头像优先按 `live_view.speaker_id` 解析员工
  （群聊里成员轮换、组长接手时头像跟着换），还没声明时退回这条对话的负责人。

## 已知限制

* 拉群协作的「N 人」只数点名的员工，不含主助手。
* `rename_legacy_builtins` 只认上面那张旧名字表：更早自定义过的昵称不会自动改写。
* 设计合并后，仅由「交互设计师 + 界面设计师」两位组成的旧群聊会只剩一位成员（仍算
  群聊，见 `TeamChatKind::is_group`），需要的话用户自己再拉人。
* 有 AI 协作的对话里，状态行署的是**组长**（点名规则选出的那位）：成员并行调研期间
  没有单一发言人，头像与名字仍归组长，成员的名字只出现在各自的进度文案里。

---

# 第六期：把「群聊」标记改为「协作」

> 状态：已实现
> 起因：列表与页头上那个「群聊」二字标记同时覆盖员工群聊和「拉群协作」，后者并不是
> 真的群聊，用「协作」一处口径更准。

* `Conversation::badge()`（`chat/mod.rs`）、`TeamChatKind::badge()`：群聊形态的标记
  文案 `群聊` → `协作`（英文 `Group` → `Collab`）；`单聊` 不变。
* `views/dev.rs` 聊天页头的同款标记（头像旁那颗 pill）一起改成 `协作`，与列表一致。
* 只改标记文案：聊天名（模型生成的标题）、`N 人` 标记、左侧头像图标、输入框上方的
  「群聊：A、B」chip、右侧「群信息」面板一律不动。
* 测试：`chat::tests::chat_badges_mark_direct_group_and_named_collaboration` 的两处
  断言改为 `协作`。

---

# 第七期：「拉人建群」措辞改为「拉人协作」

> 状态：已实现（通讯录同事那一半见下面「后续」）
> 起因：列表与页头的标记已经是「协作」，入口按钮还叫「拉人建群」，两处口径不一致。

* `views/chat.rs`：
  * 输入框上方成员面板（`team_chat_tray`，单聊）的按钮：`拉人建群` → `拉人协作`
    （英文 `Start a group chat` → `Invite to collaborate`）；
  * 右侧「角色详情」面板（`render_peer_panel`，单聊）的同款按钮一起改；
  * 建群弹窗（`render_team_group_modal`）的提交按钮：`创建群聊` → `创建协作`
    （英文 `Create group` → `Create collaboration`）；弹窗标题仍是 `拉群协作`。
* `app/team.rs`：`open_group_modal` 的文档注释同步措辞，并注明候选来源（见下）。
* 只改文案：会话类型 `TeamChatKind`、`N 人` 标记、聊天名、输入框上方的
  「群聊：A、B」chip 一律不动。

## 后续：协作成员不止 AI 员工

「协作」的成员候选目前只来自 AI 员工名单（`chat::ProjectTeam` /
`App::roster_of_project`），后续要能拉**同一账号团队下通讯录里的同事**：

* 候选来源要变成「AI 员工 + 通讯录同事」两类，成员身份需要能区分（现在的
  `TeamMember.id` 只在项目名单里唯一，接通讯录后要加前缀或独立的 id 空间）；
* 同事不会有自己的模型回合，进群后只在群里被看见（人是发消息的一方，AI 才发言），
  落地执行仍由 AI 组长承担；
* 涉及账号 / 团队接口，等通讯录能力具备后再做，本轮只把入口文案统一成「协作」。

---

# 第八期：有虚拟 AI 协作的对话在执行时也显示头像与名称

> 状态：已实现
> 起因：第五期只覆盖了员工单聊 / 员工群聊。AI 团队模式与普通 / 开发者模式的「拉群
> 协作」`opening_speaker` 返回 `None`，于是执行阶段（`run_turn_with_team` 的成员调研
> 之后）只有一句没有署名的「正在调用模型（第 18 轮）…」，运行中的头像也退回通用助手
> 头像。

* **`app/team.rs::collab_lead`**：这一轮协作的组长 —— 协作成员里用户在最新一条请求
  里 `@` 到的优先，否则排第一位的那位，与员工群聊挑组长同一套规则
  （`chat::pick_group_executor`）。这一轮没有协作成员（普通对话 / 项目里没启用员工）
  返回 `None`。
* **`opening_speaker(conv, roster, turn_roster)`**：多带一份「这一轮实际参与协作的
  员工」（`App::team_roster_for_turn`）。`Agent` 类型对话走 `collab_lead`，于是
  AI 团队模式（全员）与拉群协作（点名的那几位）从第一句进度起就有发言人；
  `App::opening_speaker_of` 同步改用它，重试 / 续跑走的是同一条路。
* **`app/team.rs::run_turn_with_team`**：新增 `lead: Option<&Teammate>` 参数；成员
  汇报并入之后、主 agent 落地之前由组长声明一次 `Progress::Speaking`（`detail` 为空
  = 正在思考），之后这一轮的「正在调用模型（第 N 轮）…」「正在执行 …」都挂在组长
  名下，运行中的头像换成组长。
* **`app/turn.rs::with_speaker`**：文案里已经点了这位的名（成员卡片状态「正在执行
  前端工程师 · 前端实现：…」）时不再重复加前缀，避免「X 正在执行 X：…」。
* **`app/team.rs::plan_owner_of`**：协作对话里主 agent 发布的计划也挂到组长名下，
  计划面板随之显示出组长的头像与姓名（以前协作对话的计划是无主的）。
* **`views/chat.rs`**：运行中那一行的头像还没拿到 `speaker_id` 时，退回
  `App::opening_speaker_of`（单聊那位员工、群聊与协作的组长），与状态行上的名字
  同一份解析；只服务旧头像兜底的 `team_chat` 变量随之删掉。
* 普通对话（这一轮没有协作成员）保持不变：无名进度 + 通用助手头像。

## 测试

* `agent::team::tests::collab_turn_declares_the_lead_as_speaker_before_it_executes`：
  两位成员只读调研 + 组长执行，事件里只有组长一次 `Speaking`，且发生在它自己的模型
  调用之前。
* `app::tests::opening_speaker_follows_the_conversation_kind`：补上拉群协作（组长为
  排第一位 / @ 到的那位）与 AI 团队模式（全员协作，名单排第一）的断言。
* `app::tests::status_line_does_not_repeat_the_speaker_name`：文案含发言人姓名时不
  重复加前缀，没声明发言人时原样返回。
