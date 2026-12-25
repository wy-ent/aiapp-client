# 项目能力沉淀（内置规则 + 项目技能 / 规则 / 记忆）设计稿 v1

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端 AI 对话）
> 状态：已实现（v1，2025-12）
> 关联：`skill/mod.rs`（内置规则技能表、项目分配技能、`~/.aiapp/skills/`）、
> `chat/mod.rs`（`Project::memory`、`Project::prompt_context`）、`app/prompt.rs`（内置固定规则
> `design_draft_rule`）、`views/project.rs`（项目详情页 tab）、`views/chat.rs`（消息气泡）

## 背景

实际用起来最常见的一幕：用户在一个 uniapp 项目里聊天，顺手把一段规则 / 建议 /「遇到这种不要
怎么怎么样」/ 从别处复制来的技能文本丢给模型。这些内容是**项目级可复用的做法**，但现在只活在
那一轮对话里：

- 下一轮 / 下一个会话就丢了，模型还会再犯同一个错；
- 想留下只能手工去「项目详情 → 项目记忆」粘贴一段（还只是记忆，做不了「技能」和「规则」）；
- 想把做法做成技能，要手工在 `~/.aiapp/skills/<id>/SKILL.md` 建目录，再改项目根
  `aiapp.json` 的 `skills` 分配进来，几乎没人会这么做。

所以要加一条**内置固定规则**（和「设计稿先行」同级，写进 system prompt）：当对话里出现
「通用能力的生成 / 调用 / 获取」的做法、或项目级的「必须 / 不要」约束时，模型负责识别
**这是不是一条该沉淀的项目能力**、以及它该进**项目技能 / 项目规则 / 项目记忆**里的哪一类，
然后落盘，让这个项目的后续对话自动用上。

## 目标

1. **内置规则「项目能力沉淀」**：固定写进 system prompt（不是用户可改的记忆），要求模型在每轮
   结束时判断本轮有没有可沉淀的项目能力，有就调用新工具 `remember_project_capability` 落盘。
2. **三类去向，模型归类 + 客户端校验**：
   - `skill`（技能）——「怎么做」：步骤、代码片段、可复用的调用 / 生成 / 获取做法；
     落成本项目自己的技能包文件 `<项目根>/.aiapp/skills/<id>/SKILL.md`（复用现有 `SKILL.md`
     格式，**不需要**再改 `aiapp.json` 的 `skills`：`.aiapp/skills/` 下的技能包自动属于本项目，
     在 `/` 候选里排在「本项目」分组、在本项目的技能下拉里自动可用）。
   - `rule`（规则）——「必须 / 不要」：硬约束、禁区、命名与边界要求；
     落成 `chat_store.json` 的 `Project::capabilities.rules`，注入 system prompt 的
     「Project rules」段。
   - `memory`（记忆）——「是什么 / 是什么偏好」：环境事实、项目约定、偏好；
     落成 `Project::capabilities.notes`，与 `Project::memory` 一起注入「Project memory」段。
3. **折中落盘时机**（用户确认的口径）：
   - **高置信度 → 自动落盘**，在回复下方出一条**可撤销**的绿色提示条（「已沉淀为项目规则 · 撤销 · 查看」）；
   - **拿不准 → 不落盘**，出琥珀色**建议条**：`存为技能 / 存为规则 / 存为记忆 / 忽略` 四个按钮，
     点一下才落盘；
   - 判为「低置信」的典型：长文本（rule / memory > 200 字、skill > 1200 字）、一次混了多条、
     像一次性提问、敏感信息、没有归属项目、远程项目（技能写不了远端）。
4. **可见、可改、可删**：项目详情页新增「能力」tab，三类明细一屏看全，带来源（哪次对话 / 时间）、
   删除、以及项目级「自动沉淀」总开关。
5. **完全向后兼容**：老 `chat_store.json` 没有新字段按空处理；老消息没有 `captures` 字段照常渲染；
   项目目录里没有 `.aiapp/skills/` 等于「本项目没有自建技能」。

## 非目标

- 不沉淀到**全局**（`~/.aiapp/skills/`、全局记忆）：跨项目的通用偏好仍写「设置 → 全局记忆」。
- 不做语义检索 / 向量库：注入走 system prompt 全量文本（与前缀缓存一致，规则 / 记忆都在稳定段）。
- 不做自动合并重写（只做同文去重），不做条目排序历史的界面。
- 不自动改 `AGENTS.md` / `README` 等仓库既有文件（只写 `.aiapp/` 与 chat store）。

## 数据结构与持久化

### 1. chat store（`chat/mod.rs`）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind { Skill, Rule, Memory }

/// 项目级沉淀条目（规则 / 记忆）。技能不放这里：技能是带格式的文件包，落在
/// `<项目根>/.aiapp/skills/<id>/SKILL.md`（与 `~/.aiapp/skills/` 同格式）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityEntry {
    pub id: String,                       // cap_<seq>
    pub text: String,                     // 一条一句话（规则 / 事实）
    #[serde(default)]
    pub created_at: u64,
    /// 来源对话 id + 标题快照（对话删了还能说清是哪来的）。
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub conversation_title: String,
    /// true = 模型高置信自动落盘；false = 用户点建议条确认。
    #[serde(default)]
    pub auto: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCapabilities {
    #[serde(default)]
    pub rules: Vec<CapabilityEntry>,
    #[serde(default)]
    pub notes: Vec<CapabilityEntry>,
    /// 项目级「自动沉淀」开关，缺省（老数据）为开。
    #[serde(default = "capability_auto_default")]
    pub auto: bool,
    #[serde(default)]
    pub next_seq: u32,                    // 生成 cap_<seq> 用，单调递增
}
```

`Project` 新增字段：

```rust
#[serde(default)]
pub capabilities: ProjectCapabilities,
```

### 2. 消息上的提示条（`chat/mod.rs` 的 `Message`）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStatus {
    AutoApplied,  // 已自动落盘，可撤销
    Suggested,    // 待用户确认
    Applied,      // 建议被采纳，已落盘
    Undone,       // 已撤销（条上只留一行灰字）
    Dismissed,    // 用户点了「忽略」
    Failed,       // 落盘失败（条上显示原因 + 重试）
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CaptureNotice {
    pub id: String,               // capn_<seq>
    pub kind: CapabilityKind,
    pub title: String,            // 技能名 / 规则标题（技能落盘时当 name）
    pub text: String,             // 正文（技能落盘时是 SKILL.md 正文）
    pub status: CaptureStatus,
    #[serde(default)]
    pub target_id: String,        // 落盘后的目标 id：cap_<seq> / 技能 id
    #[serde(default)]
    pub reason: String,           // Failed / 低置信的原因，一句话
}

// Message 新增：
#[serde(default)]
pub captures: Vec<CaptureNotice>,
```

全部字段带 `#[serde(default)]`：老消息读出来就是空 `Vec`，序列化不额外写。
`CaptureNotice` 随 `Message` 落在同一个 `chat_store.json`（防抖后台写，不新增落盘路径）。
**有上限**：单条回复最多 3 条提示条（模型多给的直接丢弃并在回复里说明），
每条正文截断到上限（见下表），避免常驻消息上的文本膨胀。

### 3. 项目技能（文件）

```
<项目根>/.aiapp/skills/<id>/SKILL.md
---
name: uniapp 请求封装
description: 统一走 utils/request，不要在页面里直接 uni.request
---
正文（做法说明，原样作为 skill.instruction）
```

`skill/mod.rs` 改动（最小）：

- 新增 `pub fn project_skills_dir(root: &Path) -> PathBuf` → `root/.aiapp/skills`；
- `scan_local_dir` 复用，新增 `project_skills(root)`（同样 2 秒 TTL 缓存，缓存键含 root 路径和
  目录 mtime，`.aiapp/skills/` 是项目内路径，不扫整棵仓库树）；
- `Source::Project` 排序：`.aiapp/skills/` 扫到的 → `aiapp.json` 分配的 → 内置规则 → 本机库，
  按 id 去重（先到先得，项目自建技能同名优先）；
- `lookup(id)` 加一个带根的重载 `lookup_in(root: Option<&Path>, id)`；`prompt.rs` 的
  `skill_refs_note`、`catalog()` 与 `/` 候选改为传项目根（没项目就传 `None`，行为与现在一致）。

### 4. 提示词注入

`Project::prompt_context()` 追加两段（在项目记忆之后、AI 团队之前，保持稳定段顺序）：

```
Project rules (hard constraints established in this project — follow them, do not argue):
- 不要在页面里直接 uni.request，统一走 utils/request
- 不要新增任何 UI 库依赖

Project memory (notes the user keeps for this project):
<原有 project.memory>
- 本项目是 uniapp + Vue3，包管理器用 pnpm（自动沉淀）
```

项目技能不写进 system prompt（避免每轮都灌一遍）：它们通过 `/` 候选与本项目已分配技能
（`conv.effective_skills()` 已包含本项目技能）在启用后写进 `Skills enabled on this chat`
一段，与现在的行为一致。

### 5. 内置固定规则（`app/prompt.rs`）

紧跟在 `design_draft_rule(...)` 之后追加 `project_capture_rule()`（中英两版口径写同一段英文
system prompt，与现有内置规则一致）：

> Project capability capture (fixed rule): when a conversation in a project produces a
> reusable capability — how to **generate**, **call** or **obtain** something (API wrapper, SDK
> usage, request/login/payment/upload flow, CLI command, build or release step, an integration
> recipe) — or a project-level constraint the user states ("never do X", "always do Y", "遇到这种
> 不要…"), or a copied-in skill/rule text, persist it for this project by calling
> `remember_project_capability` before replying.
> Choose exactly one target:
> - `skill` — a reusable how-to (steps / snippet / recipe), title + body;
> - `rule` — a hard must / must-not constraint, one sentence;
> - `memory` — a fact, environment detail or preference, one sentence.
> Set `confidence: "high"` only when the item is short, unambiguous, self-contained and clearly
> reusable in later chats of this project; otherwise `"low"` (long pasted text, several mixed
> items, one-off question, anything containing secrets — secrets are never captured, say so).
> Do not capture small talk, one-off questions, or anything specific to a single task.
> After a successful call, mention it in one short line (e.g. 「已沉淀到本项目：规则」); when it
> comes back as `suggested`, do not repeat the suggestion in prose — the app shows a confirm bar.
> High-confidence items are saved immediately with an undo button in the chat; low-confidence
> items need the user to confirm in that bar. Never claim something was saved when the tool
> returned `suggested` or an error.

（中文口径等价，落进 md 备查；实际 system prompt 仍用英文段，与现有规则一致。）

## 工具：`remember_project_capability`

新文件 `agent/capability_tools.rs`，注册方式与 `file_tools.rs` / `command_tools.rs` 同。

入参：

```json
{
  "kind": "skill | rule | memory",
  "title": "uniapp 请求封装",
  "text": "……",
  "confidence": "high | low"
}
```

返回值（给模型看，简 JSON）：

```json
{ "status": "applied | suggested | duplicate | rejected",
  "kind": "rule", "id": "cap_7", "reason": "…" }
```

服务端（Rust）判定顺序（模型说了不算，客户端再校验一次）：

| 校验 | 不通过时 |
| --- | --- |
| `text` 非空、`title` 非空 | `rejected`（invalid） |
| 敏感信息模式（`sk-…`、`password=`、`AKIA…`、`-----BEGIN … PRIVATE KEY-----`） | `rejected`，不出条 |
| 长度：rule / memory > 200 字，skill > 1200 字 | 降级为 `suggested` |
| 项目没绑定 / 远程项目且 `kind == skill` | 降级为 `suggested`（原因写条上） |
| 同 kind 同文（trim + 压缩空白后相等）已存在 | `duplicate`，不出条 |
| `confidence == high` 且项目 `capabilities.auto == true` | **自动落盘** → `applied`（条为 `AutoApplied`） |
| 其余 | `suggested`（条为 `Suggested`，等用户点） |

落盘动作（`apply_capture`，一个函数给自动 / 确认两条路径共用）：

- `rule` / `memory`：往 `project.capabilities.rules|notes` 推一条 `CapabilityEntry`，
  `next_seq += 1`，`mark_chat_dirty`；
- `skill`：写 `<项目根>/.aiapp/skills/<id>/SKILL.md`（`id` = 标题 slug：小写 ASCII 与数字，
  非 ASCII 退化成 `cap-<n>`，冲突加 `-2`）；写失败 → `Failed` 并带 `reason`（不静默）；
  写完让技能缓存失效（`skill::invalidate()`）。

## 界面与布局设计

沿用现有视觉语言：卡片圆角 10 / 12，内边距 10~15，标题 13px `INK` bold，说明 11.5px `INK_3`，
色只用 `ui::theme` 现有色板（`GREEN_50`/`GREEN_INK` 已落盘、`AMBER_50`/`AMBER_INK` 待确认、
`BRAND`/`BRAND_50` 交互高亮）。图标沿用 `IconName` 既有图标（`IconName::Brain` 代表能力沉淀）。

### 1. 消息下方「沉淀提示条」（`views/chat.rs`）

位置：紧贴助手回复气泡下方（在「文件变更」面板之上），与气泡左右对齐、宽度同正文列，
与气泡间距 6px、与下一条消息间距 10px。整条高度约 36px（一行），`border-radius: 10`，
`1px` 边框，`SURFACE_SOFT` 底。左侧 15px 图标 + 13px 间距，文字 12px，右侧按钮 11.5px。

三种形态：

- **已自动落盘（AutoApplied）**：底 `GREEN_50`、边框 `GREEN` 30% 透明、图标 `IconName::Brain`
  着 `GREEN_INK`。文案（中 / 英）：
  「已沉淀到本项目 · 规则：不要在页面里直接 uni.request」/「Saved to this project · Rule: …」。
  右侧 ghost 按钮：`撤销`（`chat-capture-undo-<id>`）、`查看`（展开正文，再点收起）。
  `撤销` 后条变成灰字一行「已撤销沉淀」+ 右侧 `重新沉淀`（点一下按同参数重新落盘）。
- **待确认（Suggested）**：底 `AMBER_50`、边框 `AMBER` 30% 透明、图标 `IconName::Brain`
  着 `AMBER_INK`，文案「识别到项目能力：<标题>」+ 次行（可选）`reason` 说明为什么没自动存
  （11px `INK_3`）。右侧 4 个按钮，顺序固定：`存为技能` / `存为规则` / `存为记忆` /
  `忽略`（最后一个为 ghost，其余为描边按钮，hover 时描边转 `BRAND`）。当前判定的那类
  （模型给的 `kind`）按钮高亮为 `BRAND_50` 底 + `BRAND_600` 字，表示推荐项。
  点任一类别 → 立即落盘，条换成绿色 `Applied` 形态：「已存为项目规则 · <标题>」，右侧
  `查看` / `撤销`。`忽略` → 条收成一行灰字「已忽略」并停止显示按钮（下轮不再提醒同一条）。
- **失败（Failed）**：底 `SURFACE_SOFT`、边框 `line`，图标 `IconName::AlertTriangle` 着
  `AMBER_INK`，文案「没能沉淀：<reason>」，右侧 `重试`。

「查看」展开区：在条下方展开一个 `SURFACE_SOFT` 内嵌块（圆角 8，内边距 10，11.5px，
`white-space: pre-wrap`，最大高度 160px 内部滚动），显示将写入的正文原文；
技能还多一行 `将写入 .aiapp/skills/<id>/SKILL.md`（等宽字体 11px `INK_3`）。

同一条消息多条提示条：纵向排列，间距 6px；条数上限 3。

### 2. 项目详情页新增「能力」tab（`views/project.rs`）

项目详情页 tab 行（现有：AI 团队 / 项目记忆 / 文件 / 产物 / …）在「项目记忆」之后插入
**「能力」**（`ProjectTab::Capabilities`，`project-tab-capabilities`）。整体 `max_w 820`，
单列，纵向间距 14，卡片复用 `ui::card()`。

自上而下：

1. **顶部一行**：左标题「项目能力」13px bold；右 `自动沉淀` 开关 + 文案（11.5px `INK_3`）
   「开：模型识别到就自动存，并给可撤销提示」。开关沿用设置页现有 switch 样式，关掉后所有
   能力都只能走建议条确认。
2. **分区「技能（N）」**：说明「本项目自建的技能包，落在 `.aiapp/skills/`，`/` 里排在「本项目」分组」。
   每个技能一行（高度 44，圆角 9，hover `SURFACE_SOFT`）：左 15px `IconName::Brain` 着 `VIOLET`，
   主行技能名 12.5px `INK` semibold + 副行一句 `desc` 11.5px `INK_3`（截断 60 字）；
   右侧来源（11px `INK_4`，如「来自 · uniapp 请求改造 · 12-24」）+ hover 出现的图标按钮
   「打开 SKILL.md」/「删除」（删除前弹现有确认弹窗，删目录）。
3. **分区「规则（N）」**：说明「硬约束，每轮都写进系统提示的 Project rules 段」。
   每行：小圆点 `AMBER_INK` + 12.5px 正文（最多两行截断），右侧来源 + `删除`。
4. **分区「记忆（N）」**：说明「事实与偏好，与「项目记忆」文本框一起注入 Project memory 段」。
   每行样式同「规则」，圆点用 `BRAND`；右侧来源 + `删除`。
5. **空态**（三类都空）：一张浅色卡片，居中 `IconName::Brain` 24px `INK_4`，文案
   「这个项目还没有沉淀任何能力 / 在对话里给出做法或规则，会说一句「已沉淀到本项目」」，
   按钮 `去项目记忆` （切到项目记忆 tab）。
6. 分区每类最多显示前 50 条，超出在底部显示「还有 N 条」（规则 / 记忆合计上限 200 条，
   超了丢弃最旧的并记一条日志——实现对常驻状态的硬上限）。

其他界面不动：`/` 候选里的「本项目」分组已经有（`Source::Project`），项目技能它会自动出现在里面；
输入框、项目记忆 tab、全局记忆设置页均不改。

### 3. 文案（中 / 英）

| 位置 | 中文 | English |
| --- | --- | --- |
| tab 名 | 能力 | Capabilities |
| 顶部开关 | 自动沉淀 | Auto-capture |
| 空态 | 这个项目还没有沉淀任何能力 | Nothing captured for this project yet |
| 分区 | 技能 / 规则 / 记忆 | Skills / Rules / Memory |
| 自动落盘条 | 已沉淀到本项目 · 规则：<text> | Saved to this project · Rule: <text> |
| 建议条 | 识别到项目能力：<title> | Project capability spotted: <title> |
| 建议按钮 | 存为技能 / 存为规则 / 存为记忆 / 忽略 | Save as skill / rule / memory / Dismiss |
| 撤销后 | 已撤销沉淀 | Capture undone |
| 失败 | 没能沉淀：<reason> | Could not save: <reason> |

## 边界与回滚点

- **老数据**：`capabilities` / `captures` 全带 `#[serde(default)]`；`capabilities.auto` 缺省为 `true`，
  所以老项目读出来就是开着的自动沉淀。
- **没有项目 / 远程项目**：没有绑定项目的对话不出项目能力（工具返回 `suggested` 并写 reason，
  提示条仍出现）；远程项目只允许 `rule` / `memory`（写 chat store，不碰远端文件），
  `skill` 一律 `suggested` 并把「远程项目不能写技能文件」写进 reason。
- **落盘失败**：写 `SKILL.md` 失败（无权限 / 目录被占用）→ `Failed` + reason + 重试，
  不静默丢，也不假装成功。
- **去重**：同 kind 同文（trim + 连续空白压成单空格后比较）视为已存在，返回 `duplicate` 不出条；
  `memory` 还会和 `Project::memory` 文本框逐行比一次，避免重复灌进 prompt。
- **上限**：单条回复最多 3 条提示条；正文截断（rule / memory 200 字、skill 1200 字，超出降级
  建议条）；`rules + notes` 合计 200 条，超了丢最旧。
- **性能**（编码约束）：提示条渲染只读消息自带的小结构，不做 IO；`.aiapp/skills/` 扫描带 2 秒
  TTL + mtime 缓存，与 `local_skills()` 同一套；提示词注入只拼内存里的字符串，不变更
  `context_estimate_key` 的组成（`project_context` 已在键里，改规则 / 记忆会自动失效重算）。
- **回滚点**：去掉 `project_capture_rule()` 的调用即关掉内置规则；工具对已存在项目无副作用；
  删除的条目只影响注入文本，不动仓库其它文件；`.aiapp/skills/` 全部是新增目录，删掉即回到现状。

## 需要改动的文件（实现时）

| 文件 | 改动 |
| --- | --- |
| `skill/mod.rs` | `project_skills_dir` / `project_skills(root)`、`lookup_in(root, id)`、`catalog()` 把 `.aiapp/skills/` 扫到并归 `Source::Project`、`invalidate()` |
| `chat/mod.rs` | `CapabilityKind` / `CapabilityEntry` / `ProjectCapabilities` / `CaptureNotice` / `CaptureStatus`；`Project.capabilities`、`Message.captures`；`Project::prompt_context()` 追加 rules / notes 两段 |
| `agent/capability_tools.rs`（新） | `remember_project_capability` 工具定义 + 校验 + 返回 |
| `agent/mod.rs` | 注册工具；把工具结果翻译成 `CaptureNotice` 挂到当前助手消息 |
| `app/prompt.rs` | `project_capture_rule()` 内置规则段；`skill_refs_note` 传项目根 |
| `app/turn.rs` / `app/chat.rs` | 自动落盘 / 建议条确认 / 忽略 / 撤销 / 重试 的动作（`undo_capture` / `apply_capture` / `dismiss_capture`） |
| `views/chat.rs` | 消息下方沉淀提示条（三种形态 + 展开区） |
| `views/project.rs` + `app/project.rs` | 新增 `ProjectTab::Capabilities`：「能力」tab（三分区 + 开关 + 空态 + 删除） |
| `app/state.rs` | 少量 UI 状态（展开的提示条 id、删除确认中的条目） |
| 单测 | `chat/mod.rs` / `app/tests.rs`：分类校验、长度降级、去重、上限、撤销、老 store 兼容、`.aiapp/skills/` 扫描 |

## 验证方式

- 纯逻辑单测（不启动窗口）：`cargo test --offline`（debug），覆盖上表「单测」列；
- 编译检查：`cargo check --offline`、`cargo check --offline --all-targets`；
- 不做无头渲染 / 截图比对；UI 由用户启动 app 目视确认；
- release 只构建不跑测试：`cd crates/desktop && cargo build --release --offline`。

## 可能还想调的地方

- 提示条默认是「一行 + 查看展开」，如果你希望直接用两行把正文摊开，可以改成默认展开；
- 「已自动落盘」目前永远可撤销（不自动消失）；如果觉得占地方，可以改成「下次切换会话后收起为一行灰字」；
- 技能包落 `.aiapp/skills/`（进仓库、可提交），如果你希望连技能也只存本地不脏仓库，可以改成
  落到 `~/.aiapp/projects/<slug>/skills/`。


## 实现结果（与设计稿的差异）

改了这些文件：

| 文件 | 改动 |
| --- | --- |
| `chat/mod.rs` | 新类型 `CapabilityKind` / `CapabilityEntry` / `ProjectCapabilities` / `CaptureNotice` / `CaptureStatus`；`Project.capabilities`（老数据缺字段按空、`auto` 缺省为开）；`AiMessage.captures`（`AiMessageWire` 同步兼容）；`Project::prompt_context()` 追加 `Project rules` 段与记忆段里的 `- … (auto-captured)` 行；`ToolKind::Capture`；`Conversation::effective_skills_in(root)`；`MAX_PROJECT_CAPABILITIES = 200`、`MAX_CAPTURE_NOTICES = 3` |
| `skill/mod.rs` | `project_skills_dir` / `project_skills(root)`（带目录修改时间的 2 秒缓存）/ `invalidate()`；`lookup_in(root, id)`；`catalog()` 先扫 `<root>/.aiapp/skills/` 再排 `aiapp.json` 分配的技能（两层都归 `SkillSource::Project`）；`write_project_skill` / `remove_project_skill` |
| `agent/capture.rs`（新） | `CaptureContext` 快照、`remember_project_capability` 工具定义与校验（必填、敏感信息、长度、项目归属、去重）、技能包写盘（id 用标题 slug，冲突加 `-2`…）、`apply_skill` |
| `agent/mod.rs` | 注册工具（主 agent 才有，只读成员没有）；循环里处理 `remember_project_capability`，产出 `AgentResult.captures`；`run_with_live_permission_scoped` / `continue_after_*_scoped` 多带一个 `CaptureContext` 参数（`run_with_progress` / `run_with_live_permission` 等旧包装传 `off()`） |
| `app/prompt.rs` | 内置固定规则 `project_capture_rule()`（跟在 `design_draft_rule` 之后）；`build_agent_messages*` / `context_estimate_key` / `capability_prompt_context` / `skill_refs_note` 多带项目根（项目自建技能才解析得到） |
| `app/capture.rs`（新） | `capture_context_for`（快照）、`commit_captures`（`AutoApplied` 的规则 / 记忆记账，已存在改记 `Applied`）、`attach_captures`、`apply_capture` / `undo_capture` / `dismiss_capture` / `retry_capture`、`toggle_capture_expanded`、`set_project_capture_auto`、`remove_project_capability` |
| `app/team.rs` / `app/turn.rs` | `run_turn_with_team` 与三处 `launch_agent_turn` 的闭包带上快照；`finish_agent_turn` 结算并挂提示条（权限确认 / 需求确认 / 最终回复三个分支） |
| `views/capture.rs`（新） | 消息下方提示条（已落盘绿 / 待确认琥珀两行卡片 / 失败灰 / 已撤销 / 已忽略 + 「查看」展开正文与落盘位置） |
| `views/project.rs` + `app/state.rs` | 项目详情新增「能力」tab（`ProjectTab::Capabilities`）：自动沉淀开关 + 技能 / 规则 / 记忆三个分区 + 空态；`views/dev.rs` 的面包屑补 tab 名；`views/settings.rs` 的 `switch_knob` 改成 `pub(crate)` 复用 |
| `views/chat.rs` | 助手回复正文下方渲染提示条；技能下拉、`/` 引用芯片与发送时补解析都改成带项目根 |

与设计稿不同 / 多做的几处：

- **没有归属项目的对话直接 `rejected`（不出提示条）**：设计稿写的是出建议条，但那种条上的
  四个按钮点了也没处可存（是死路），所以工具直接如实回「这条对话不属于任何项目」，由模型在
  回复里说明。
- **工具参数里 `title` / `text` 两个都必填**（缺一个就 `rejected` 并把原因回给模型，让它补一次）；
  规则 / 记忆中 `title` 只用于列表与提示条标题（没标题时退回正文）。
- **项目详情「删除技能包」不弹确认**：直接删 `.aiapp/skills/<id>`（目录在仓库里，git 有历史）。
  设计稿写的是弹现有确认弹窗。
- **「能力」tab 每个分区最多画 50 行**（规则 / 记忆的硬上限是 200 条），超出在分区底部写
  「还有 N 条」；技能包没有条数上限（是文件）。
- **`/` 引用补解析**：`AiMessage::user` 只按内置表与全局技能库解析，项目自建技能包要等有了
  项目根才认得出来，所以发送时用 `App::resolve_message_skill_refs` 按项目根再解析一次。
- **权限确认 / 需求确认之后的续跑也带快照**：续跑那一轮同样可以沉淀。
- **`context_estimate_key` 里把项目技能正文也哈希进去**（只对 `SkillSource::Project` 的技能，
  内置 / 全局技能的长正文不每帧哈希）：项目技能包被改写后上下文估算会自动重算。

验证：

- `cargo test --offline`（debug）：全量 363 个测试通过（新增 15 个），其中新增
  - `agent::capture::tests::*`（9 条：高置信度自动落盘、低置信度 / 关了自动沉淀只出建议条、
    敏感信息与缺字段拒收、超长截断并降级、同文去重、无项目 / 远程技能、slug 退化、技能包写盘与重名）、
  - `chat::tests::project_capabilities_push_dedup_and_cap` / `project_rules_and_notes_are_injected_into_the_prompt` /
    `capture_notices_survive_an_old_store`、
  - `skill::tests::project_skill_packages_are_written_scanned_and_removed`、
  - `app::tests::project_capture_rule_is_in_the_system_prompt`。
- `cargo check --offline --all-targets`：无警告。
- UI 只做编译检查，观感由用户启动 app 目视确认（按仓库的验证红线不做无头渲染）。
