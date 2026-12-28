# 会话能力（创意设计 / 代码编辑 / 普通）· `@` 提及 · 连接器

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端，所有聊天界面共用一个输入框）
> 与 `aiapp-client/crates/vue/frontend`（PC / Web 聊天面板）
> 状态：已实现
> 设计稿：`design/chat-capability-mention-connector-v1.md` + `design/chat-capability-mention-connector-v1.html`
> （补稿：功能先落地，随后补出设计稿，界面规格与实现对齐，差异见文末「六、与设计稿的差异」）

## 背景

开新对话时，用户面对的是一张白纸：这条对话要做什么、该用哪些技能、能读写哪些东西，
全靠一句自然语言猜。三件事被明确提出来：

1. 开新对话要能选**能力**：**创意设计 / 代码编辑 / 普通**，选完自动进入对应的对话模块，
   并自动**捆绑**合适的技能与连接器。
2. **设计模式只负责生成设计稿、显示设计效果**，并附带相关技能（不写实现代码）。
3. **所有聊天界面**都要支持 `@` 相关**文件或文件夹**，还要支持**连接器**等能力。

## 与现有概念的分工（不改 `UiMode` / `ChatMode`）

| 概念 | 在哪 | 作用范围 | 说明 |
| --- | --- | --- | --- |
| `UiMode`（普通 / AI 团队 / 开发者） | `core/prefs.rs` | 整个客户端 | **界面模式**，不动 |
| `ChatMode`（问答 / 编辑 / 规划 / 调试） | `chat/mod.rs` | 一条对话 | **执行方式**，不动 |
| **`Capability`**（创意设计 / 代码编辑 / 普通） | `chat/mod.rs` | 一条对话 | **本次新增**：进哪个工作面、捆哪些技能与连接器 |

`Capability` 挂在 `Conversation` 上（`chat_store.json` 与会话一起保存），老数据缺字段时
按 `Plain` 处理：`#[serde(default)]`。

## 一、数据模型（`chat/mod.rs`）

```rust
pub enum Capability { Design, Code, Plain /* 默认 */ }
```

* `ALL`（新对话空态三张卡的顺序）、`id()` / `from_id()`、`label()` / `desc()` / `bullets()`
  （三张卡的文案，中英双语）。
* `skill_ids()` / `connector_ids()`：这条能力**自动捆绑**的技能与连接器。
* `prompt()`：写进系统提示的能力约束；`Design` 明确「只出设计稿 + html 预览页，
  不改实现代码，用户要落地就让他转代码编辑」，`Plain` 不额外约束。

| 能力 | 自动捆绑的技能 | 默认连接器 | 工作面 |
| --- | --- | --- | --- |
| 创意设计 `design` | 设计稿产出、效果预览、页面布局、配色方案 | 工作区文件、设计产物、预览服务 | 出稿即把最新 html 预览页打开（没有稿子就切到侧边栏浏览器的产物列表） |
| 代码编辑 `code` | 代码实现、构建与测试、变更自查 | 工作区文件、源码管理、终端命令 | 开发者工作台（Workbench） |
| 普通 `plain` | 问答解释、应用生成、文档说明 | 工作区文件、预览服务 | 普通对话 |

* `SKILLS`：内置技能表（id / 名称 / 说明 / 写进提示的做法 / 强调色）。
* `CONNECTORS`：内置连接器表（工作区文件、设计产物、预览服务、源码管理、终端命令）。
* `Conversation` 新增三个字段：

```rust
pub capability: Capability,   // 老数据缺字段 = Plain
pub skills: Vec<String>,      // 空 = 用能力的默认捆绑
pub connectors: Vec<String>,  // 空 = 用能力的默认连接器
```

  访问器 `effective_skills()` / `effective_connectors()`（空列表回落到能力的默认捆绑），
  动作 `set_capability()`（换能力并重新捆绑）、`toggle_skill()` / `toggle_connector()`
  （第一次改动时先把默认捆绑落下来，避免「取消一项变成只剩一项」）、
  `is_fresh()`（还没有用户消息 = 新对话空态）。

## 二、`@` 文件 / 文件夹提及

* **解析**：`extract_mentions(text)` 扫出 `@` 后面的路径；只认**像路径**的提及
  （带 `/` 或带扩展名），所以员工群里的 `@小码`、邮箱 `me@x.com` 不会被当成文件。
  句末标点（`@a/b.rs。`）、括号、重复路径都做了处理。
* **输入中的候选**：`mention_query(text)` 返回文本末尾正在敲的 `@<查询>`（`@` 必须在开头
  或空白 / 括号 / 逗号之后），输入框据此弹候选弹层。
* **候选来源**：`workspace::mention_entries(root, max)` 递归列出**文件与文件夹**（文件夹
  带尾部 `/`），跳过隐藏目录与构建产物；远程工作区退化为已经读出来的文件树。按查询串
  过滤（大小写不敏感），名字前缀命中的优先、层级浅的排前，最多 8 条
  （`chat::MAX_MENTION_CANDIDATES`）。
* **消息落盘**：`AiMessage.mentions`（`#[serde(default)]`）随用户消息保存；`AiMessage::user()`
  与 `edit_user_message()` 都会重算。
* **送进模型**：请求时把提及附在**那条用户消息**末尾
  （`Paths the user mentioned with @: … — read them first.`），不进系统提示 —— 这样不同
  对话、不同轮的提及互不影响，也不破坏提示前缀缓存。

### 交互（桌面端，所有聊天界面共用一个输入框）

| 操作 | 行为 |
| --- | --- |
| 在输入框敲 `@` + 若干字符 | 输入框上方弹出候选（文件 / 文件夹图标 + 相对路径） |
| `↑` / `↓` | 移动高亮项（循环） |
| `Enter` | 先插入高亮候选（`@<路径> `，光标跟在后面），**不发送**；没有弹层时才发送 |
| 鼠标点击候选 | 直接插入 |
| `Esc` | 收起候选 |
| 敲空格 / 退格 | 查询串结束，候选自动收起 |

`render_bottom` 是开发者模式工作台、开发者聊天页、员工单聊 / 员工群聊共用的底栏，所以
`@` 提及、能力 chip、技能 / 连接器标签在**所有聊天界面**都在。

## 三、界面与布局设计（`views/chat.rs`）

### 3.1 概念分层与位置

`UiMode`（界面模式）仍在左上角，`ChatMode`（问答 / 编辑 / 规划 / 调试）仍在输入框下方；
本次新增的 `Capability` 只出现在**新对话空态**与**输入框上方选择器行**，三者不抢位置。
（连接器下拉后来从选择器行移到输入框下方那一行，见 `render_composer_toolbar`；能力 chip 仍在选择器行。）

### 3.2 沿用 token（不新增粉色系）

沿用 `ui/theme.rs` 现有色板 —— `theme::dark_equivalent` 是 `other => other`，新 hex 不登记
会在深色下原样透出：

| 用途 | token | 浅色 | 深色 |
| --- | --- | --- | --- |
| 页面底 / 卡片底 / 次级底 | `CANVAS` / `SURFACE` / `SURFACE_SOFT` | `#F5F7FB` / `#FFFFFF` / `#F8FAFC` | `#0B1220` / `#111827` / `#172033` |
| 描边 / 细分隔线 | `LINE` / `LINE_SOFT` | `#E2E8F0` / `#EEF2F7` | `#263244` / `#1C2638` |
| 文字四级 | `INK` / `INK_2` / `INK_3` / `INK_4` | `#0F172A` / `#334155` / `#64748B` / `#94A3B8` | `#F1F5F9` / `#CBD5E1` / `#94A3B8` / `#64748B` |
| 代码编辑 / 高亮行 | `BRAND` / `BRAND_600` / `BRAND_50` | `#2563EB` / `#1D4ED8` / `#EFF6FF` | `#3B82F6` / `#60A5FA` / `#172554` |
| 创意设计 | `VIOLET` / `VIOLET_50` | `#7C3AED` / `#F5F3FF` | `#A78BFA` / `#2A1E4A` |
| 普通 / 要点对勾 | `GREEN` / `GREEN_INK` | `#10B981` / `#047857` | `#34D399` / `#6EE7B7` |
| 文件夹图标 | `AMBER_INK` | `#B45309` / `#FCD34D`（深色） | — |

能力强调色：**创意设计 = VIOLET、代码编辑 = BRAND、普通 = GREEN**（`capability_style`）。
圆角三档：卡片 `12`、控件 `8`、胶囊 `999`。

### 3.3 新对话空态三张能力卡（`capability_cards`）

位置：消息区顶部，`Conversation::is_fresh()`（还没有用户消息）时出现；有消息后交给
输入框上方的能力 chip。

| 项 | 规格 |
| --- | --- |
| 排列 | `h_flex` + `flex_wrap`，`gap(10)`，三卡等宽 `flex_1`，最小宽 `190`（窄窗 `150`） |
| 卡片 | `p(12)` `rounded(12)` `bg(SURFACE)` `border_1`，`gap(7)` |
| 图标块 | `28×28` `rounded(8)`；未选 `SURFACE_SOFT` + 图标 `INK_2`；选中实底 `hue` + 图标 `SURFACE` |
| 图标 | 创意设计 `Palette`、代码编辑 `Code`、普通 `MessageSquare` |
| 文本 | 标题 `12.5` semibold `INK` / 副标 `10.5` `INK_3` / 要点 `10.5` `INK_2` |
| 选中标记 | 卡头右侧 `Check` `13`，色 = 该能力 `hue` |
| 分隔 / 要点 | `hline(LINE_SOFT)`；要点 `✓`（`10` `GREEN_INK`）+ 文案，`gap(5)`，三条 |
| 交互 | 常态描边 `LINE`；hover 描边 = `hue`；选中描边 = `hue`；整卡可点 |
| 区块标题 / 尾注 | `Sparkles` `BRAND` + `12.5` semibold；尾注 `10.5` `INK_4` |

点击 → `App::set_capability()`：写能力 → **重新捆绑**技能与连接器 →
`enter_capability_surface()`：

- 创意设计 → 留在对话，打开项目产物目录里**最新的 html 预览页**（`latest_design_preview`）；
  还没有稿子就把侧边栏切到「浏览器」（产物列表）。
- 代码编辑 → `Activity::Code`（开发者工作台），开发者界面模式下 `dev_tab = Workbench`。
- 普通 → 留在对话，`dev_tab = Workbench`。

### 3.4 能力 chip、托盘、技能 / 连接器标签行

- **能力 chip**：`h(28)` `px(10)` `rounded(8)` `bg(SURFACE_SOFT)`，文本「能力：创意设计」+
  `ChevronDown`；点开 `ChatTray::Capability` 托盘（标题「对话能力（选定后自动捆绑合适的
  技能与连接器）」）随时切换，**不新建对话**。
- **标签行**（`render_skill_connector_chips`）：`10.5` `INK_4` 分组标题「技能」/「连接器」
  + 胶囊 `toggle_chip`：`h(22)` `px(8)` `rounded(999)` `border_1` `10.5px`；勾上 = 描边
  `hue` + 底 `SURFACE_SOFT` + `INK_2` + `Check`，未勾 = 描边 `LINE` + 底 `SURFACE` +
  `INK_4` + `Plus`；hover 描边换 `hue`；`flex_wrap` 换行。
- 没改过时显示能力默认捆绑；第一次点某个 chip 会先把默认捆绑落成显式列表
  （避免「取消一项变成只剩一项」）。

### 3.5 `@` 候选弹层（`render_mention_picker`）

锚在输入框正上方 `mb(6)`，宽度跟随输入框；**无可选条目时整层不出现**。

| 项 | 规格 |
| --- | --- |
| 容器 | `p(5–6)` `rounded(10)` `border_1 LINE` `bg(SURFACE)` `gap(1)` |
| 标题 | `eyebrow` `10.5` `INK_4`：`@ 文件或文件夹` / `@ 文件或文件夹 · <query>` |
| 行 | `px(7)` `py(5)` `rounded(7)` `gap(7)`；高亮行 `bg(BRAND_50)` + 文本 `BRAND_600`，hover `SURFACE_SOFT` |
| 图标 | 文件 `File` `12` `INK_3`；文件夹 `Folder` `12` `AMBER_INK` |
| 文本 | `11.5`（窄窗 `11`），文件夹带尾部 `/` |
| 条数 | 最多 8 条，名字前缀命中优先、层级浅的靠前 |

按键见上文「二」的交互表（`Enter` 只插入不发送、`↑↓` 循环、`Esc` 收起）。

### 3.6 状态与反馈

| 场景 | 表现 |
| --- | --- |
| 三卡 hover / 选中 | hover 只换描边不换底；选中描边 `hue` + 图标实底 + 卡头 `Check` |
| 切换能力 | 技能与连接器按新能力默认捆绑重置，工作面随之切换 |
| 设计能力还没出稿 | 侧边栏切到「浏览器」产物列表；稿子生成后自动打开最新 html 预览页 |
| `@` 无候选 | 弹层不出现（不显示空框） |
| 上下文估算 | 能力 / 技能 / 连接器 / 提及都进 `context_estimate_key()`，改完立刻刷新 |

### 3.7 文案（中 / 英）

| key | 中文 | English |
| --- | --- | --- |
| 区块标题 | 这条对话要做什么？选一个能力开始 | What is this chat for? Pick a capability to start |
| 区块尾注 | 选完会进入对应的工作面，并自动捆绑合适的技能；之后可在输入框上方随时切换。 | Picking one enters its working surface and bundles the right skills; you can switch again above the composer. |
| 创意设计 | 创意设计 / 只出设计稿，并打开效果预览给用户看 | Creative design / Produces design drafts only and opens the rendered preview |
| 代码编辑 | 代码编辑 / 读写代码、跑构建与测试，交付可运行的改动 | Code editing / Reads and writes code, runs builds and tests, ships working changes |
| 普通 | 普通 / 日常问答与应用生成，不预设工作面 | Plain / Everyday questions and app generation, no preset surface |
| 能力 chip | 能力：{名称} | Capability: {name} |
| 托盘标题 | 对话能力（选定后自动捆绑合适的技能与连接器） | Chat capability (bundles the right skills and connectors) |
| 标签行 | 技能 / 连接器 | Skills / Connectors |
| `@` 弹层 | `@ 文件或文件夹` / `@ 文件或文件夹 · {query}` | `@ a file or folder` / `@ file or folder · {query}` |
| Vue 分组标题 | 这条对话要做什么？ | What is this chat for? |

三条要点（`Capability::bullets`）、技能与连接器的中英名称见 `chat/mod.rs` 的
`bullets()` / `SKILLS` / `CONNECTORS`。

### 3.8 Vue（PC / Web）

- `.chat-intro` 顶部插入能力组：`.capability-cards`（`grid` +
  `repeat(auto-fit, minmax(190px, 1fr))`、`gap:10`）、卡片 `padding:12` `border-radius:12`
  `border:1px solid var(--el-border-color)`，hover 描边主色，`.active` = 主色描边 +
  `--el-color-primary-light-9` 底；内部标题 / 副标 `12px` / 要点 `11px`（`✓` 开头）。
- 卡片下 `6px` 一行 `11px secondary` 提示；输入框上方 `.chat-bindings` 两行（技能 /
  连接器），复用既有 `.skill-row` 的 `el-tag` 语言，点一下切换。
- 能力 / 技能 / 连接器随 session 落 localStorage；`api.chat()` 多带
  `options: { capability, skills, connectors }`。

### Vue（PC / Web）

* `stores/app.ts`：`CAPABILITIES` / `CAPABILITY_SKILLS` / `CAPABILITY_CONNECTORS`、
  `ChatSession.capability|skills|connectors`（老数据 `normalizeCapability` 回落 `plain`）、
  `activeCapability` / `activeSkills` / `activeConnectors` 与
  `setChatCapability()` / `toggleChatSkill()` / `toggleChatConnector()`。
* `layouts/MainLayout.vue`：`chat-intro` 里放三张能力卡；输入框上方是技能 / 连接器标签行。
* `api.chat()` 多一个可选 `options`（`capability` / `skills` / `connectors`），随请求一起
  发出；老服务端会忽略这些字段（`ChatRequest` 没有 `deny_unknown_fields`）。
* **`@` 提及在 Vue 端暂未接**：Web 聊天面板没有工作区，没有可提及的文件 / 文件夹；
  文件 / 文件夹提及落在有工作区的桌面端（所有聊天界面共用同一个输入框）。后续若要
  在 Web 端支持，需要服务端先提供文件清单接口。

## 四、系统提示（`app/prompt.rs`）

* `capability_prompt_context(conv)`：能力名与说明 → 能力约束（设计模式那段）→
  「Skills bundled with this chat」逐条技能 → 「Connectors attached to this chat」逐条连接器。
  这三项随会话保存、不随每一轮变，所以和人设一起放在提示前部；权限 / 模式 / 计划进度这些
  易变的仍留在尾部，不破坏提供方的前缀缓存。
* `mentions_note(mentions)`：附在带提及的用户消息末尾。
* `context_estimate_key()` 把能力、生效技能、生效连接器与每条消息的提及都纳入哈希，
  改了它们左上角的上下文估算立刻刷新。

## 五、测试

* `chat::tests`：能力默认捆绑的 id 都真实存在、设计能力的提示写明不写实现代码、
  老数据缺字段回落普通、换能力重新捆绑 / 单项勾选与连接器开关、`is_fresh`、
  `extract_mentions`（路径 vs 员工点名 / 邮箱 / 句末标点 / 重复）、`mention_query`、
  用户消息保存提及并能原样反序列化。
* `app::tests`：能力 / 技能 / 连接器进系统提示、提及跟着用户消息走（不塞系统提示）、
  上下文估算键随能力 / 技能 / 提及变化。

```
cd aiapp-client/crates/desktop && cargo test --offline   # 304 passed
cd aiapp-client/crates/vue/frontend && npx vite build     # 构建通过
```

## 六、与设计稿的差异（补稿说明）

本功能先实现、后补出设计稿（`design/chat-capability-mention-connector-v1.md` /
`-v1.html`）。补稿按**实现对齐**写，所以两处与最初的口头方案不同，以本文件为准：

| 项 | 最初口头方案（小蓝在群里的分析） | 落地实现 |
| --- | --- | --- |
| 能力强调色 | 新增粉色系 token（`DESIGN` `0xEC4899` 等三枚） | **不新增 token**：创意设计 = `VIOLET`、代码编辑 = `BRAND`、普通 = `GREEN`；省掉改 `dark_equivalent`（它目前是 `other => other`，新 hex 深色下会原样透出） |
| 三卡尺寸 | 卡宽 `320`、`p 18`、图标块 `40×40`、`rounded 14`、底部 36px 实心按钮 | `flex_1` 等宽（最小宽 `190`，窄窗 `150`）、`p 12`、图标块 `28×28`、`rounded 12`、无独立按钮（整卡可点，卡头 `Check` 表选中）——贴合「新对话空态」窄列里的实际可用宽度 |
| 设计稿右栏 | 中间对话 + 右侧 `460px` 可拖拽设计稿面板（稿子列表 / 导出 SVG·PNG / 交给代码编辑） | **未单独做面板**：复用侧边栏「浏览器」的项目产物列表 + 预览页，`enter_capability_surface()` 自动打开最新的 html 预览页。稿子列表 / 导出 / 「交给代码编辑」按钮记在「后续可做」 |
| 会话列表能力色点 | 标题左侧 6px 色点 | **未做**（列表项现有 `session-spin` 未改）；能力回显目前靠输入框上方的能力 chip |
| 技能条 | 「已绑定技能 + chip + ＋ 添加技能」弹选择器 | 用能力默认捆绑的表（`SKILLS` 8 项）直接列 chip，点一下勾选 / 取消，没有独立技能选择器弹层 |

其余（三卡位置与结构、能力 chip + 托盘、`@` 候选弹层与按键、技能 / 连接器标签行、
Vue 端三卡 + 标签行、文案、`@` 提及不进系统提示等）实现与设计稿一致。

设计稿「后续可做」里记的三条待办：Web 端 `@` 提及（需服务端文件清单接口）、
设计能力「不写实现代码」做成工具层硬闸门、设计稿右栏面板。

## 七、补记（能力只在新对话选，对话里换成技能下拉）

后续调整：**对话界面不再提供能力切换**，能力只在开新对话的三张卡里选一次；输入框上方
选择器行原来的「能力」chip 与能力托盘换成**技能下拉**，列的是全局技能库
（`~/.aiapp/skills/`）里扫出来的技能（`uniapp`、`vue`、`salvo`、界面设计…）与内置规则，
点一下勾上、再点取消。

* `chat/mod.rs`：`Conversation` 新增 `#[serde(default)] skills_explicit`（老数据按
  `false` 处理）：技能列表被用户显式设定过之后，空列表就是「一项都不挂」，不再回落
  能力的默认捆绑；`effective_skills()` 改成按 `skill::lookup`（内置规则 → 全局技能库）
  解析，之前只解析内置表，勾上的全局技能会被丢掉；`toggle_skill()` 落 `skills_explicit`。
* `skill/mod.rs`：`SkillSource::Local` 的来源文案由「本机 / Local」改成
  「全局技能库 / Global library」，和 `/` 候选里的分组标题一致。
* `app/state.rs`：`ChatTray::Capability` → `ChatTray::Skill`；`app/chat.rs` 新增
  `toggle_chat_skill()`（与 `toggle_chat_connector()` 对称），`local_project_root()`
  提成 `pub(crate)` 供托盘读项目分配技能。
* `views/chat.rs`：删掉 `capability_btn()`；新增 `skills_dropdown()`（折叠态「技能 · {名称}
  等 N 个」/「技能 · 未启用」，展开后是分组托盘：全局技能库 → 本项目 → 内置规则，
  行高同 `/` 候选，选中的行 `BRAND_50` 底 + `Check`，列表 `max_h(280)` 可滚动，底部写
  全局技能库目录与跳过的不合格技能）；`capability_cards()` 尾注改成「技能可在输入框
  上方的「技能」下拉里增减」；`Capability::Plain` 要点与设计能力的提示里不再提「切换能力」。
* `app/prompt.rs`：「Skills bundled with this chat (listed in the capability chip …)」
  改成「Skills enabled on this chat (listed in the Skills dropdown above the composer)」。
* 单测：新增 `chat::tests::a_global_library_skill_is_switchable_and_all_off_stays_off`。

## 八、补记（连接器只放外部服务，能力只捆技能）

后续调整：**「连接器」只放外部服务**（企业微信 / 飞书 / 钉钉 / GitLab / GitHub / Jira）。
原来的五项（工作区文件 / 设计产物 / 预览服务 / 源码管理 / 终端命令）是客户端自己的工作面，
不是连接器，已经从连接器表里删掉，对话里也不再出现在连接器面板；**能力只捆绑技能**，不再
捆连接器。界面稿见 `chat-connectors-v1.html`（产物目录）。

* `chat/mod.rs`：`CONNECTORS` 换成六个外部服务（`wecom` / `feishu` / `dingtalk` /
  `gitlab` / `github` / `jira`），`Connector` 新增连接表单的两项文案
  （`target_label` / `target_hint` / `secret_label` / `secret_hint`）；
  删掉 `Capability::connector_ids()` / `Capability::connectors()`；`effective_connectors()`
  只认用户手动挂上的（老数据里残留的 `files` / `git` / `shell` 等按 id 查不到，直接跳过）；
  `set_capability()` 不再动连接器；`toggle_connector()` 忽略未知 id；`ChatStore` 新增
  `drop_connector()`（断开时从所有对话上摘掉）。
* `core/prefs.rs` + `core/credentials.rs`：连接状态 = `prefs.connector_links`
  （`Vec<ConnectorLink>`：`id` + 连到的目标，`#[serde(default)]`，老数据 = 一个都没连）+
  凭据库里的 `connector:<id>`（与模型 API Key 共用同一套凭据存储，不进 `prefs.json`）。
  `Prefs` 新增 `connector_link()` / `connector_connected()` / `connect_connector()` /
  `disconnect_connector()`。
* `app/connectors.rs`（新模块）：`open_connector_settings()`（从对话「去连接」跳到设置 →
  连接器，按当前界面走普通或开发者设置页）、`start_connector_draft()` /
  `cancel_connector_draft()` / `submit_connector_draft()` / `disconnect_connector()`。
* `app/chat.rs`：`toggle_chat_connector()` 没连上的挂不上。
* `views/chat.rs`：连接器托盘每行写「已连接 / 未连接」与连到的目标；已连接的给开关，
  没连上的给「去连接」（跳设置）；注释改成「连接器把外部服务接进这条对话；没连上或关掉
  就完全不写进提示」。连接器图标挪到 `views/connectors.rs`（桌面端与设置页共用）。
* `views/connectors.rs`（新模块）：设置页的「连接器」卡片（列表 + 行内连接表单：
  目标 + 凭据 + 连接 / 取消），普通设置（`NormalSettingsTab::Connectors`）与开发者设置
  （`SETTINGS_CONNECTORS = 9`）共用。
* Vue（`crates/vue/frontend`）：`stores/app.ts` 的 `CONNECTOR_IDS` 换成六个外部服务，
  删掉 `CAPABILITY_CONNECTORS`；连接状态存 `aiapp:connectors:<账号:工作区>`，新增
  `connectorLink` / `connectorConnected` / `connectConnector` / `disconnectConnector`；
  `MainLayout.vue` 面板行同桌面端（已连接给开关、未连接给「去连接」跳到设置 → 连接器），
  设置页新增「连接器」分区；`i18n.ts` 换掉 `connector_*` 的中英文案。
* 单测：`chat::tests::connectors_are_external_services_only`、
  `chat::tests::switching_capability_rebundles_skills_only`，
  `app/tests.rs::capability_skills_and_connectors_go_into_the_system_prompt` 改成
  「能力不捆连接器，手动挂上飞书才写进提示」。

**还没做**：连接器只把「连到哪 + 凭据」记在本机并写进系统提示，真正调用外部服务的 API
（发企微/飞书消息、查 GitLab MR 等）还没接；客户端目前没有对外请求这些服务的工具。
