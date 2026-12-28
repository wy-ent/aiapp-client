# 文件变更列表（输入框上方可折叠面板）设计稿

> 范围：`aiapp-client/crates/desktop/views/chat.rs`
> 状态：已实现
> 关联：执行计划面板 `render_plan_panel`（输入框上方的同类面板）

## 背景

一轮任务完成后，桌面端把这一轮的「文件变更列表」（改了哪些文件、各 `+N / −M` 行）渲染在
**消息气泡里**。气泡随对话滚动，用户往往已经滚到底部或又发了一条消息，变更摘要就被滚出视野；
想确认「刚刚改了哪几个文件」要往上找。

规划模式已经有范例：**执行计划面板**固定在输入框上方，头部可收起/展开，随时可见。文件变更
列表属于同一类「当前待处理状态」信息，应该用同样的位置与交互。

## 目标

1. 文件变更列表改为显示在**输入框上方**（与执行计划面板同区域、同视觉风格）。
2. 默认收起：收起时头部只报「N 个文件变更」；点击头部展开/收起，逐个列出文件与增删行数。
3. 「查看变更」「撤销」两个操作跟着这块信息走，并入面板头部右侧（默认可见，不需要先展开）。
4. 高度自适应：文件少于 10 行时只占内容高度，超过 10 行封顶 10 行高度、内部滚动。
5. 气泡内不再重复显示同一个列表（避免同一份信息出现两处）。

## 非目标

- 本轮不做「点击某个文件看具体 diff」（后续再接）。
- 不改 `chat_store.json` 的持久化结构（`msg.patches` / `msg.applied` 原样使用）。
- 不改动规划模式 / 执行计划面板。

## 界面与布局设计

**位置**：`render_bottom` 的纵向流——选择器行 → 上下文用量行 → 告警 →
统计面板 → chips → **执行计划面板** → **文件变更面板** → 输入框。两者顺序固定，
同时存在时文件变更面板贴着输入框（离新消息最近）。

**面板外框**（与执行计划面板完全一致，保证并排时视觉统一）：
`w_full` / `flex_shrink_0` / `mb(6px)` / `p(7px compact, 9px 页面)` / `gap(7px)` /
圆角 `10px` / `1px` 描边 `theme::LINE` / 底色 `theme::SURFACE_SOFT`。

**头部一行**（`chat-patches-header`，整行可点、`cursor_pointer`）：

| 元素 | 规格 |
| --- | --- |
| 折叠箭头 | `ChevronRight`（收起）/ `ChevronDown`（展开），11px，`theme::INK_4` |
| 图标 | `IconName::FilePen`，13px，`theme::INK_3` |
| 标题 | 「N 个文件变更」/「1 file changed」，11.5px，`theme::INK`，`ui_semibold()` |
| 弹性占位 | `flex_1()` |
| 操作：查看变更 | 11px，`ui_medium()`，`theme::BRAND_600`，hover → `theme::BRAND`（仅本次修改已应用时出现） |
| 操作：撤销 | 11px，`theme::INK_3`，hover → `theme::RED_INK`（同上） |
| 状态提示 | 「收起」/「展开」，10px，`theme::INK_4` |

文案（中 / 英）：
`1 个文件变更` / `1 file changed`、`{} 个文件变更` / `{} files changed`、
`查看变更` / `View changes`、`撤销` / `Revert`、`收起` / `Collapse`、`展开` / `Expand`。

**展开后的列表**（`chat-patches-list`）：每行 `h_flex`、`gap(6px)`、`items_center`；
左侧等宽字体文件相对路径（11.5px，`theme::INK_2`，`flex_1` + `min_w_0` + `overflow_hidden`，
超长省略不换行），右侧 `+N`（`theme::GREEN_INK`）与 `−M`（`theme::RED_INK`）。
行间距 `4px`；容器 `max_h(200px)` + `overflow_y_scroll()` —— 少于 10 行时高度贴合内容，
超过才封顶并在面板内滚动。

**交互**：点击头部空白任意处切换展开/收起（`toggle_panel_with_default(key, false)`，
默认收起）；点击「查看变更」「撤销」时 `stop_propagation()`，不误触发折叠。
空态：当前对话没有文件变更时整块不渲染（不占位）。

## 数据结构与持久化

无新增字段，无迁移。面板只读取当前对话最后一条带 `patches` 的 AI 消息：

- `index = messages.rposition(|m| m.role == Ai && !m.patches.is_empty())`
- 展开状态：`chat_live::panel_open_with_default("patches:{conv_id}", false)`，**每个对话一个
  固定 key**（只显示最新一轮，所以不会随轮次累积面板状态，符合性能约束里的「长生命周期容器
  必须有上限」）。
- 「查看变更」/「撤销」是否显示：看该条消息的 `msg.applied`（与它们原有的作用域一致）。

## 接口改动

无。`view_ai_changes` / `revert_ai_changes` 原样复用，元素 id 保持
`ai-view-changes` / `ai-revert-changes`。

## 边界与回滚点

- 一轮结束后又发新消息、但新消息还没写文件：面板仍显示上一轮的文件变更（工作区里确实还挂着
  这些改动，直到撤销或再次修改）。
- 撤销成功后 `msg.applied = false` 且 `msg.patches.clear()`，面板随之消失（与旧行为一致）。
- 回滚点：单一函数 `render_patches_panel` 及其在 `render_bottom` 的一行挂载，删掉并把气泡里
  的卡片恢复即可回到旧位置。

## 验证方式

- `cargo check --offline`（必要时 `--all-targets`）编译检查通过。
- 不做无头渲染 / 像素级验证（见 AGENTS.md「验证方式」），由用户启动 app 目视确认。

## 后续改动（实现后补的两条）

1. **变更列表只报当前对话自己改过的文件**
   - 过滤口径：`workspace::conv_branch::changed_files(root, conv)`（对话影分支记录的
     文件 ∪ 这条对话每轮检查点记下的文件）。
   - `app::git::patches_from_status_for(target, status, conversation)` 先把 git 状态列表
     收窄到这些文件（`narrow_status`），再照旧算增删行数；拿不到记录（远程工作区 /
     还没写过文件 / 没有对话 id）时退回整份仓库列表，不会把列表变成空的。
   - 调用点：`app::workspace::collect_local_refresh`、`app::remote::collect_remote_refresh`
     都把对话 id 带进后台任务；`App::update_ai_patches`、`spawn_offline_patch_summary` 同款。
2. **点击文件名 → 右侧「文件预览」面板（带语法高亮）**
   - 原来 `diff_preview_panel` 写了却没挂到对话页，点了没反应；现在挂在 `views/dev.rs`
     的 `chat_page` 右侧一列（与「聊天信息」面板互斥，预览优先）。
   - 面板两个视图：`文件`（默认，只读 `Editor` + `set_highlighter`，与代码工作台同款
     语法高亮、行号、可选中复制）与 `差异`（原有统一差异渲染，有差异时才出现这个胶囊）。
   - 状态在 `App::preview: FilePreview`：一个只读 `EditorState` + 已装载的
     `(rel, content_key)`（同一份内容不重复灌，免得重解析高亮、丢选区与滚动位置）+
     读不到文件时的提示。常驻内存上限就是一个文件（`read_text_file` 已挡住 1 MB 以上
     与二进制）；远程工作区暂不读文件，只给提示和差异。

## 后续改动（修正：子目录仓库下预览「无法读取」）

**现象**：工作区根不是 git 仓库、仓库在子目录里（例如 `aiapp/aiapp-client`）时，点变更
列表里的文件名，预览面板提示「无法读取 …」。

**原因**：两套路径空间没换算。

- Git 面板 / 状态 / 差异 / 变更列表里的路径都是**仓库相对**的（`crates/desktop/...`）；
- 文件读取（`read_text_file`）、工作区树、对话记录（影分支 + 检查点）用的是**工作区相对**
  的（`aiapp-client/crates/desktop/...`）。

于是：预览按仓库相对路径去工作区根下找文件 → 找不到；对话记录按工作区相对路径去比对
仓库相对的改动列表 → 一个都对不上，`narrow_status` 交回空列表，新列表就挂不上去，
消息上留下的是旧列表（点开也读不到）。

**改法**：

- `workspace::target::WorkspaceTarget` 新增 `repo_prefix()` / `workspace_rel(repo_rel)` /
  `repo_rel(workspace_rel)`（`tree_status_map` 也改用 `repo_prefix()`）；远程工作区走
  `resolve_remote_repo_rel`，同一套口径。
- `app::git::patches_from_status_for`：先把对话记录的路径换算成仓库相对路径再收窄；记录
  里的文件都不在当前仓库时直接返回空（这个仓库这会儿没有它的改动），完全没有记录时仍退回
  整份仓库列表。
- `views::git_panel::load_preview_file`：读文件前先换算成工作区相对路径；文件已被删除
  （状态 `D`）且还有差异时，直接切到「差异」视图；其它读取失败把**实际去读的绝对路径**
  一起显示在提示里。

## 后续改动（预览面板：可拖动宽度 + 「更改」只显示这条对话的改动）

**三个诉求**：面板宽度拖不动；点开文件看的是整份文件相对 git 的差异（混着别的对话 / 手改的
改动）；默认视图应该是「更改」。

**改法**：

1. **可拖动宽度**（沿用浏览器面板那一套）
   - `prefs.preview_panel_width`（默认 420，区间 `PREVIEW_MIN_W 320` … `PREVIEW_MAX_W 900`）、
     `App::preview_split: Entity<ResizableState>`、`SplitWidth::Preview`（拖动结束写回偏好），
     与 `browser_width` / `browser_split` / `SplitWidth::Browser` 完全同构。
   - `views::git_panel::dock_file_preview(app, content, panel, cx)`：`h_resizable` 里左边对话列
     + 右边 `.size(px(panel_w)).size_range(..).fixed()` 的预览面板；面板本体改成 `w_full()`
     （原来硬编码 `w(px(420.))`），宽度由分栏给。`views/dev.rs` 的 `chat_page` 改调它。
   - 拖动中宽度只存在分栏实体里，松手（`ResizablePanelEvent::Resized` → `commit_split_width`）
     或渲染后写回偏好，与 `dock_browser` 一致。

2. **「更改」= 只有这条对话对这个文件动过的部分**
   - `workspace::checkpoint::conversation_pre_image(root, conv, rel)`：这条对话**最早**写过
     这个文件那一轮的前镜像（`PreImage::Absent` 表示对话之前它不存在）。多轮改同一个文件
     时取第一轮之前的内容，才是「对话动手之前」的原样。
   - `workspace::conv_branch::base_pre_image`：检查点被清理掉时的替补 —— 对话基线提交里的
     原样（工作区根就是 git 仓库、影分支记过基线时才有）。
   - `workspace::text_diff::unified(old, new)`：自己的统一差异（`@@ -a,b +c,d @@` + 3 行上下文
     的 hunk，与 `git diff -U3` 同格式，`views/git_panel.rs::parse_diff` 直接渲染）。做法是
     先裁掉首尾公共行再对中间部分做 LCS，超限退化成整块删 + 整块加；不依赖 git 进程。
   - `app::git::conversation_changes_diff(target, conversation, repo_rel)` → `ChangesDiff`：
     `Scoped(差异文本)` 或 `Fallback`。路径先换算成工作区相对再去查检查点；文件已被删除按
     空内容算（整份内容都是这条对话删掉的）；远程工作区 / 没有记录 / 文件读不出来 → `Fallback`。
   - `views::git_panel::refresh_changes_diff` 按 `(文件, 对话)` 缓存，点文件、换对话、
     `refresh_diff`（git 状态重算）时作废重算；`Fallback` 时不存副本，渲染直接读
     `git.diff_text`，上方一行说明「这条对话没有这个文件的改动记录，以下是它相对 git 的
     完整差异」。头部的 +/− 胶囊跟着当前视图走。

3. **默认「更改」，切换顺序「更改 / 文件 / 差异」**
   - `PreviewMode::Changes`（`Default for PreviewMode` 就是它），胶囊顺序改为更改 → 文件 →
     差异（差异仍只在有差异时出现）；删除文件时若停在「文件」视图则切到「更改」。

**顺带修的测试稳定性**：`core::prefs::lock_config_dir()`（test-only）。`prefs` 的测试会临时
改进程级 `AIAPP_CONFIG_DIR` 并删掉该目录，而检查点 / 影分支的测试读 `config_dir()`，并行跑
时随机失败；改环境变量的一方与依赖它的一方都先拿这把锁（app/tests.rs 的两条、agent 检查点
那条、prefs 那条）。

**新单测**：`text_diff`（同一份无差异 / 单行改动一个 hunk / 远处两处分开 / 附近两处合并 /
新文件 / 删文件 / 中间未改段不出现）、`checkpoint::the_pre_image_of_a_conversation_is_the_earliest_turn_that_touched_the_file`、
`app::tests::the_changes_view_only_shows_what_this_conversation_touched`（对话之前别人改的行
不进「更改」）、prefs 宽度的默认值与往返。
