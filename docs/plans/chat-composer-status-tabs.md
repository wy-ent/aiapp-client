# 输入框上方状态面板：文件变更 / 任务列表 / 产物 三个标签 · 右侧消息卡片 · 大 diff 滚动

状态：已实现
界面稿：`~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/chat-composer-status-tabs-v1.html`（v1：两个标签合成一块）
　　　　`~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/输入框标签页-v2.html`（v2：加「产物」标签 + 消息卡片）

## 背景

1. 对话页输入框上方原先上下叠着两块面板（「文件变更」列表 + 「任务列表」），两块一起出现时
   把输入框往上顶掉一大截，正文区被压得很短。
2. 产物列表只在侧栏「浏览器」页里，且列的是**整个项目**的产物目录；对话里出了稿还得切侧栏找。
3. 右侧消息轨道的每一条符号（每条用户消息一枚 `−`）悬停只显示**那一条**消息的预览，
   想知道「这条对话我都发过什么」得逐条试着悬停。
4. 变更预览里的大 diff 滚动发涩：解析、行排版都是每帧重做，几千行一次性全部布局。

## 目标 / 非目标

- 目标
  - 输入框上方只剩**一块**面板，用标签条在「文件变更」「任务列表」「产物」之间切换，同一时刻
    只展开一块；标签条上带各自的计数；面板还能整体收起，收起后计数仍可见。
  - 「产物」标签只列**这条对话**的产物，点一行就在预览里打开。
  - 右侧消息轨道悬停 → 弹出「我发过的消息」卡片，列出这条对话里我发过的**全部**消息，
    悬停的那条高亮，点一行滚到那条。
  - 大 diff 只解析一次、只渲染可见行。
- 非目标
  - 不动侧栏「浏览器」页的产物列表（项目级，仍然列整个产物目录）。
  - 不改产物扫描、预览服务的实现（仍是 `browser_artifacts` + `open_browser_artifact`）。
  - 不改消息本来能滚动 / 跳转的行为（点轨道符号仍然直接跳那条）。

## 界面与交互

### 状态面板（`views/chat.rs::render_status_panel`）

- 位置不变：`render_bottom` 里排在上下文行 / 警告 / 统计面板之后、需求待办 chip 行之前。
- 标签条（24px）：折叠箭头 + 分段标签（`FILE变更 N` / `任务列表 done/total` / `产物 N`）+ 右侧操作。
  - 只有**有内容**的标签才画：没改动就没「文件变更」，没计划就没「任务列表」，没有本对话的
    产物就没「产物」；只剩一枚标签时不出现切换（分段容器仍然只有这一枚）。
  - 没有任何内容（三样都空）时整块面板不画（和改造前一样）。
  - 选中标签：`BRAND_600` 底 + 白字 + 图标 / 计数同色；未选中：`INK_3` 字，悬停 `SURFACE_SOFT` 底。
- 右侧操作跟着当前标签走：
  - 文件变更：`查看变更`（已落到工作区时）+ `撤销`（与改造前一致）。
  - 产物：`刷新` → `App::refresh_browser_lists`（重扫产物清单）。
- 内容区统一 `max_h(STATUS_BODY_MAX_H = 180px)`，超出在面板内滚动。
- 默认看哪一页：回合在跑先看「任务列表」；跑完先看「文件变更」；两样都没有就看「产物」。
  用户点过标签之后按用户的选择，但点过的那个标签此刻没内容（撤销后没有改动、产物被删掉）
  就退回默认。
- 收起状态（`status:<conv_id>`，默认展开）与标签条位置都没变。

### 「产物」标签的内容

- 抬头一行：`PackageOpen` 图标 + 「本对话的产物 · 点一行即预览」。
- 每行：文件图标（按扩展名，复用 `views/dev.rs::doc_icon`，改成 `pub(crate)`）+ 等宽相对路径，
  悬停 `SURFACE` 底；最上面那行带「最新」小标（`BRAND_50` 底 / `BRAND_600` 字，9.5px）。
- 顺序：最近在正文里提到的那条排最上面。
- 点一行 → `App::open_browser_artifact`（和消息里产物 chip、侧栏产物行同一个入口）。

> 与 v2 界面稿的差异：稿子里行尾有「预览」字样和文件时间，实际实现去掉了这两处（时间要每帧
> stat 文件，代价不该落在渲染里；点整行即预览，抬头那行已经说明）。

### 「我发过的消息」卡片（`views/chat.rs::render_messages`）

- 触发：鼠标停在右侧轨道任意一条消息符号上 → 弹出卡片；卡片本身可点，指针从轨道移到卡片上
  卡片**不**收起，两边都没有指针时才收起（`chat_jump_hover` / 新字段 `chat_jump_card_hover`）。
- 卡片：绝对定位在轨道左侧（`right = JUMP_RAIL_RIGHT + JUMP_ENTRY + 6`），宽
  `JUMP_CARD_W = 288`，`SURFACE` 底、1px `LINE` 边、圆角 10、`shadow_md()`、
  `occlude()` 挡住后面的消息列表。
- **行与符号对齐**：一行的高度 = 一枚符号的高度（`JUMP_ENTRY = 18`），行的间距 = 符号的间距
  （`JUMP_ENTRY_GAP = 4`），步长同为 `JUMP_PITCH = 22`；卡片顶边再上移 `JUMP_CARD_ROWS_OFFSET`
  （外边框 1 + 上内衬 6 + 抬头 20 + 间距 1 + 分隔线 1 + 间距 1 = 30），于是卡片里第 i 行的顶边
  恒等于轨道第 i 枚符号的顶边（`jump_entry_top(i)`）。抬头改成定高 20px，分隔线画成独立的 1px
  块（不再是抬头的下边框），这两个高度才算得准。
- 列表可视区高度上限 `JUMP_CARD_LIST_MAX_H = JUMP_RAIL_SLOTS * JUMP_PITCH - JUMP_ENTRY_GAP = 304`，
  正好装下轨道画出的那 14 行：悬停任意一枚符号，它对应的那一行都在可见范围内。
- 头部：`MessageSquare` 图标 + 「我发过的消息」+ 右侧「N 条」。
- 列表：这条对话的**全部**用户消息（轨道只画最近 `JUMP_RAIL_SLOTS = 14` 条，卡片列全），
  每行 = 序号 + 一行预览（`jump_preview`：首个非空行、20 字截断）；鼠标正停住的那条
  `BRAND_50` 底 + `BRAND_600` 字。
- 锚定：消息多于 14 条时列表顶端会是第 1 条，而符号是最近 14 条，两边对不上。所以指针在轨道
  上时把列表锚到「与符号对得上的那一段」：第 `aligned_row`（ordinal == `start` 那一行）行顶到
  列表可视区顶端（`jump_card_anchor` → `scroll_to_top_of_item`，句柄来自
  `chat::live::jump_card_scroll()`）。指针挪到卡片上就不再锚，否则用户在卡片里往上翻读更早的
  消息会被立刻拉回去。
- 点一行 → `release_scroll` + `scroll_to_item`（和点轨道符号同一个动作），卡片保持打开。
- 原来的单条黑色气泡提示（悬停只显示那一条）删掉。

### 大 diff 滚动（`views/git_panel.rs`）

- `DiffView`（`GitState::diff_view` / `FilePreview::diff_view`）按「来源 + 版本号」缓存解析结果：
  版本号没变就不重新解析整份 diff（`set_diff_text` / `clear_diff_text` 会让版本号自增）。
- 渲染走虚拟列表 `list`（`with_uniform_item_height(DIFF_ROW_H)`），只给可见的那几十行排文字；
  渲染闭包只搬 `Rc<Vec<DiffLine>>`，不整份克隆 diff 文本。
- 增删行数在建缓存时顺手数出来（`DiffView::stats`），头部胶囊不再逐帧扫文本。

## 数据结构与持久化

- `chat/live.rs::LiveState` 新增 `choices: HashMap<String, String>`：多标签条选中的是哪一枚标签
  （三个标签没法用一个 bool 表达）。配套 `panel_choice(key) -> Option<String>` /
  `set_panel_choice(key, choice)`，容量上限与 `panels` 共用 `MAX_PANEL_STATES`，内部状态不落盘。
- 状态面板的标签键仍是 `status-tab:<conv_id>`，值从 bool 换成 `"patches" | "plan" | "artifacts"`；
  收起键 `status:<conv_id>` 不变。
- `App` 新增 `chat_jump_card_hover: bool`（消息卡片是否被鼠标停住），只在内存里，不落盘。
- 本对话的产物不入库：每帧从 `App::artifact_links_for(msg.text)`（带缓存的正文引用查询）现算，
  按出现顺序去重；不读目录、不加新字段。

## 边界情况

- 会话里只有产物（出稿那一轮没有代码改动、没有计划）：面板只画「产物」一枚标签，默认就是它。
- 产物文件被删除 / 改名：点行时 `open_browser_artifact_with` 会重扫清单并提示「文件已不存在」。
- 远程工作区：`browser_artifacts` 为空 → 没有「产物」标签，面板行为和改造前一致。
- 面板收起：只剩标签条，三枚标签和计数都在；展开后回到原来选中的那一页。
- 卡片行的消息文本为空（空白消息）：预览走「（空消息）」，行仍然可点。
- 一条对话几十上百条用户消息：轨道仍只画 14 条，卡片列表内部滚动，不会把卡片拉出窗口；
  指针在轨道上时列表锚到最后 14 行，行与符号仍然一一对齐，悬停的那条一定看得见。
- 用户把指针从轨道直接移出窗口（不经过卡片）：`chat_jump_hover` 与 `chat_jump_card_hover`
  都为 false，卡片下一帧收起。

## 验证

- `cargo check --offline --all-targets`（在 `aiapp-client/crates/desktop` 下）无警告。
- `cargo test --offline` → 全部通过（470 passed / 0 failed / 1 ignored）；新增
  `chat::live::tests::panel_choice_remembers_the_picked_tab`、以及 `views::chat::tests::` 下的
  `jump_card_rows_line_up_with_rail_entries` / `jump_card_list_fits_a_whole_rail_window` /
  `jump_card_anchor_scrolls_the_aligned_window_to_the_top`。
- 手工验收（release）：
  - 有改动 + 有计划的回合：标签条两枚，切换正常；收起只剩标签条，计数仍在。
  - 出稿的那一轮（只有产物）：只画「产物」一枚标签，点一行在预览里打开。
  - 悬停右侧任一消息符号 → 卡片列出全部用户消息、停住那条高亮；**卡片里的每一行与轨道上
    对应的那枚符号同高**（悬停第 3 枚符号时高亮行就在它左边同一高度上）；指针移到卡片上不消失；
    点一行滚到那条；离开后卡片收起。
  - 打开几千行的 diff：上下滚动顺滑，展开 / 收起预览面板不重新解析。
