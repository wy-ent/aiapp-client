# 对话页底部控制区（能力卡 / 一行选择器 / 模型选择 / 输入框拖动 / 统计面板）

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端对话页底部控制区）
> 状态：已实现
> 界面稿（项目产物目录）：`~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/chat-composer-controls-v2.html`
> （v1 的模型选择在上下文行**左侧**，用户要求「模型选择放在右侧」，v2 挪到右侧、圆圈贴最右）
> 关联：设计稿确认弹窗改了内置规则「设计稿先行」（见文末「五、内置规则改动」）

## 背景

对话页输入框上方的控制区有四件事要改：

1. 新对话的三张能力卡（创意设计 / 代码编辑 / 普通）点了没反应；
2. 输入框不能上下拖动调整高度；
3. 连接器与协作选择挤在输入框下面那一行，要和权限 / 模式并到同一行；
4. 对话里要能选大模型（列表按配置名显示，如腾讯云 / 中转站），能改上下文与思考强度，
   重启不丢，**切换后下一条消息才生效**；
5. 「统计」按钮去掉，改成点上下文百分比圆圈开合统计面板，面板缩小、右对齐贴着圆圈。

## 一、界面改动（`views/chat.rs`）

| 位置 | 改动 |
| --- | --- |
| 能力卡 `capability_cards` | 卡片挂上 `on_click` → `App::set_capability`（切换能力、自动捆绑技能与连接器、进入对应工作面）。之前只画了边框与勾，没挂点击。 |
| 选择器行 `render_selectors` | 一行五个：权限、模式、技能、**连接器**、**协作**；`flex_wrap`，窄面板会折行。原来的输入框下方工具行 `render_composer_toolbar` 删掉。 |
| 上下文行 `render_context_row` | 左：用量文字（`flex_1`，挤了截断）；右：模型下拉 chip（`model_picker_chip`，显示配置名 + 模型名）+ 上下文百分比圆圈（`context_ring_button`）贴最右。 |
| 上下文圆圈 | 圆圈自己就是统计面板的开关（`toggle_chat_stats`），展开时给一圈 `BRAND_50` 底；原来的「统计」按钮 `stats_button` 删掉。 |
| 统计面板 `render_stats_panel` | 宽 272px、`max_w_full`、右对齐（`h_flex().justify_end()`）、内边距与字号各收一档；拆分条的行宽也收窄（46 / 28 / 44）。 |
| 输入框把手 `composer_grip` | 输入框上方一条 38×4 的拖动条（`cursor: ResizeUpDown`，hover 主色）。按下走 GPUI 的 `on_drag(ComposerGrip, …)`，拖动中的位移由 `on_drag_move::<ComposerGrip>` 接（挂在输入框列 `chat-composer-col` 上，拖到输入框外也能继续拖）。 |

托盘面板：所有触发按钮都在输入框上方了，`TrayAnchor` 两处渲染合并成一处（`render_tray`
统一贴在选择器行上方）。

## 二、数据与持久化

| 数据 | 存哪 | 说明 |
| --- | --- | --- |
| 这条对话选的大模型 | `chat_store.json` → `Conversation::model_id: Option<String>`（`#[serde(default)]`，老数据 = `None` = 跟全局当前模型） | 在模型下拉里点一项就写这里，`mark_chat_dirty` 去抖后落盘；重启后还在。 |
| 上下文大小 / 思考强度 | `prefs.json` → 对应的 `ModelConfig::context_size` / `reasoning_effort` | 在模型下拉里改的是**当前选中那份模型配置**，和设置页「模型 API」里改的是同一份，`save_prefs` 立刻写盘。 |
| 输入框高度 | `prefs.json` → `Prefs::chat_composer_rows: f32`（默认 1 行，可调 1..=30，钳回区间） | 拖动过程中每帧写内存状态，**松手**（`cx.has_active_drag()` 变 false）才 `save_prefs` 落盘。启动时 `auto_grow(rows, rows.max(10))` 还原。 |

模型解析优先级（`App::selected_model_for_conversation`）：
**这条对话选的** → 项目绑定的（`Project::team.model_id`）→ 全局当前模型（`prefs.active_model`）。
`model_config_for_conversation` 在它基础上再过滤「能不能调起来」（有 key / 本地地址 + 有模型名）。

**切换在发送下一条消息时生效**：一轮对话出发时 `dispatch_turn` 就把配置克隆进回合
（`PendingWrites` / `PendingQuestion` 也各自带一份），所以对话过程中改 `Conversation::model_id`
或模型配置的上下文 / 思考强度，都不会影响正在跑的那一轮；下一条消息才用新配置。
下拉里正在回复时会多一行提示说明这一点。

## 三、新增 / 改动的方法（`app/`）

* `app/models.rs`：`selected_model_for_conversation`、`set_conversation_model`、
  `set_chat_model_context_size`、`set_chat_model_reasoning_effort`；
  `model_config_for_conversation` 改为基于 `selected_model_for_conversation`。
* `app/chat.rs`：`drag_composer_rows`（按指针位移改行数，行高按 19px 估）、
  `finish_composer_drag`（松手写回 prefs）、`apply_composer_rows`（`set_auto_grow(min, max.max(10))`）。
* `app/state.rs`：`ChatTray::Model`、`App::composer_drag_y: Option<f32>`（拖动中的上一帧指针 y）。
* `core/prefs.rs`：`chat_composer_rows` + `COMPOSER_ROWS_MIN/MAX` + `chat_composer_rows_clamped()`。
* `chat/mod.rs`：`Conversation::model_id`（`#[serde(default)]`）。

## 四、与界面稿的差异

* 拖把手的 hover 反馈是整条浅底（`BRAND_50`），不是稿子里「细条变主色」——`hover` 只能改
  元素自身的样式，改不了子元素颜色。
* 模型下拉里「上下文大小 / 思考强度」的标题里写着当前模型配置名（如「上下文大小 · 腾讯云」），
  稿子里就是这样画的。
* 窄面板（292px）里模型 chip 只显示配置名（不显示 `· 模型名`），免得把用量文字挤没。

## 五、内置规则改动（设计稿先行 → 确认弹窗）

出设计稿之后不再只是「停下来等用户说实现」，而是**弹确认弹窗**：

* `app/prompt.rs` 的 `design_draft_rule`：写完 `<功能>-vN.html` 之后，**单独调用
  `request_confirmation`**，问题里写明界面稿文件名与这一版解决的问题，选项固定为
  **「开始实现」「确认需求」「不实现」**；并且同一轮不许写实现代码。三个选项的动作：
  开始实现 → 立刻按稿实现；确认需求 → 继续对齐需求、出 `vN+1`；不实现 → 什么都不改。
* `agent/mod.rs` 的 `DraftWatch`：同一轮出稿后拦写实现代码的提示改成「去调
  `request_confirmation` 弹确认弹窗」；新增 `refused`（续跑时用户选了「不实现」就整轮拦写）
  与 `DraftWatch::after_confirmation`。
* `preview/drafts.rs`：抽了 `REFUSAL_PHRASES`（含「不实现」），新增
  `user_refused_implementation`；`user_asked_to_implement` 继续用它。
* `chat/mod.rs` 的 `Capability::Design` 提示与 `skill/mod.rs` 的 `design-draft` 技能文案同步，
  `AGENTS.md`「先确认再实现」一节改成弹窗口径。

## 六、验证

* `cargo check --offline --all-targets`：通过。
* `cargo test --offline`：390 项通过（新增 `preview::drafts::tests::a_refusal_to_implement_blocks_the_writes`、
  `chat::tests::conversation_model_choice_roundtrips_and_defaults_to_none`、
  `core::prefs::tests::composer_rows_defaults_to_one_line_and_clamps`；
  更新 `app::tests::design_draft_rule_is_built_in_and_names_the_project_artifacts_folder`、
  `agent::tests::published_design_draft_blocks_implementation_until_the_user_confirms`）。
* 界面效果仍由用户启动 release 版目视确认（按仓库红线不做无头渲染 / 像素验证）。

## 七、后续：同一个地址下开多个模型（2026-12-24）

设置里一份模型配置（同一个 API 地址 + API Key）现在可以**同时开启多个模型**，对话的模型
下拉把它们逐个列出来；确认存储规则 / 记忆的卡片也先把要存的内容摊开。

### 数据结构与持久化

* `core/prefs.rs`：`ModelConfig` 新增 `enabled_models: Vec<String>`（`#[serde(default)]`）。
  `model` 仍是这份配置的**主模型 / 默认模型**，永远可选，不进 `enabled_models`；老
  `prefs.json` 没有这个字段时按空列表处理 → 可选的只有主模型（向后兼容）。
  - `selectable_models()`：主模型排第一 + `enabled_models` 去重去空白；
  - `model_enabled(name)`：主模型永远算开启；
  - `set_model_enabled(name, on)`：勾 / 取消勾（主模型不能这样取消，要换先改「模型」输入框），
    返回是否有变化。
* `chat/mod.rs`：`Conversation::model_name: Option<String>`（`#[serde(default)]`）——这条
  对话选的模型名，和 `model_id`（哪份配置）一起落在 `chat_store.json`，重启后还在；空 = 用
  那份配置的主模型。

### 行为

* `app/models.rs`：`selected_model_name_for_conversation`（对话选的模型名必须在
  `selectable_models()` 里，否则退回主模型）、`model_config_for_conversation` 把解析出的
  模型名写进克隆出来的配置（发请求用的就是它）、`set_conversation_model(conv, config_id,
  model_name)`（模型名不在这份配置可选的模型里就不认）、`toggle_model_enabled`（设置里勾 /
  取消勾，写回 `prefs.json`）。切换仍然只影响下一条消息（正在跑的那一轮用出发时捕获的配置）。
* `views/settings.rs`：「获取模型列表」拿到的那排标签改成**多选**（勾上的有对勾；主模型标
  「默认」）；下面固定一行「已开启的模型（N）」——没重新获取列表（比如重启后）也看得到、
  也能点掉。
* `views/chat.rs`：模型下拉**按配置分组**：组头写配置名（腾讯云 / 中转站…）与这份配置的
  上下文 / 思考强度，组内把开启的模型逐个列出来（主模型在前），选中的打勾并整块可滚（最高
  220px）；chip 与「上下文大小 / 思考强度」的标题都写成「配置名 · 模型名」，窄面板里模型名
  截到 14 字。上下文大小与思考强度仍写在配置上（prefs.json 持久化）。

### 确认卡片（`views/capture.rs`）

待确认（琥珀）卡片改成：`待确认存入` + 类型胶囊（技能 / 规则 / 记忆）+ 标题（自己一行）+
正文预览（140 字、折行，点「查看」展开全文，展开后最高 160px 内滚动）+ 四个按钮。标题为空
的老数据不出标题行，只留正文预览；长正文不撑破卡片（预览块 `w_full().min_w_0()`，标题一行
截断）。

### 验证

* `cargo check --offline --all-targets`：通过，无警告。
* `cargo test --offline`：410 项通过（新增
  `core::prefs::tests::one_model_config_can_enable_several_models`、
  `core::prefs::tests::model_config_enabled_models_survive_and_old_json_still_loads`；
  扩充 `chat::tests::conversation_model_choice_roundtrips_and_defaults_to_none`）。
