# 工作台底部工具区改造：语言服务进状态栏 · 编辑器行号 · 终端多开

状态：已实现
界面稿：`~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/workbench-bottom-tools-v1.html`

## 背景

工作台（开发者模式 V1）里三处布局问题：

1. 「语言服务」条原先是编辑器底部单独一行（26px，`SURFACE_SOFT` 底），占着代码区的一整行，
   而窗口最底部的状态栏本来就有一排小字（分支 / 无错误 / 本地 · 预览 / UTF-8 / 空格）。
2. 编辑器左侧行号槽虽然组件默认打开，但换文件后没有显式确认过（`EditorState` 万一被
   切到别的布局模式就不再有行号）。
3. 终端面板只有一个终端，跑长命令 / 想开第二个会话时只能把前一个 `clear` 掉。

## 目标 / 非目标

- 目标：语言服务那段挪到窗口**最底部状态下栏**，编辑器里只留代码；编辑器带行号；
  终端面板可「＋」新建多个终端并来回切、可关闭。
- 非目标：不改 LSP 本身（起停、安装、诊断同步不变）；不做真正的 PTY 多路复用
  （终端仍是「一条命令一次输出」的模型）；远程屏的终端（`remote.term_*`）不动。

## 界面与交互

### 状态栏里的语言服务

- 位置：`views/dev.rs::status_bar` 的 `DevTab::Workbench` 分支，跟在「本地」后面、竖线之后，
  `预览 / UTF-8 / 空格` 仍在右侧。
- 内容不变：⚡ 语言服务 · 语言名 · 状态（就绪 / 正在启动… / 未安装 / 安装中 N% / 不可用 /
  已关闭 / 无语言服务）· 服务 id · 内存 · 开关；未安装时右边多一个「一键安装」，失败时多一个
  「重试」，安装中有一条 54×4 的进度条，失败原因以红字跟在状态后面。
- 点这段文字展开 / 收起**信息卡片**（服务 / 位置 / 文档 / 状态 / 诊断 / 内存 + 重启 /
  查看日志 / 停止）；一键安装时自动展开**安装卡片**（三步进度 + 日志 + 收起 / 重试）。
- 两张卡片原先绝对定位在编辑器区域里（`left 14 · bottom 32`），现在挂到**窗口根节点**上，
  改为 `right 14 · bottom 32`：贴着最底部状态栏上方、靠右弹出，和状态栏里那段对齐。
- 只在 `DevTab::Workbench` 显示（语言服务属于编辑器）；切到别的页签时两段都不出现。

### 编辑器行号

`views/workbench.rs::editor_area`：换文件时（`editor_language` 变了）除了
`set_highlighter(language, cx)` 之外再调一次 `editor.set_line_number(true, window, cx)`
（已经是 true 时它自己早退，不会每帧触发重绘）。行号槽样式沿用原来的 `GutterStyle`：
右对齐、间隔 10px、普通行号 `INK_4`、当前行 `INK_2`、等宽字体、`code_font_size - 2`。

### 终端面板多开

- 终端标签行（30px，`TERM_BAR` 底）：每个终端一个标签（`终端 1`、`终端 2`…），
  多于一个终端时标签右边带「×」（`occlude`，点它只关这个终端，不触发切换）；
  后面是「＋」（悬停 `TERM_SELECTED` 底，到上限后无 hover、图标颜色变暗）；
  再后面是竖线 +「输出 / 问题」两个页签，右侧沿用「复制」与 `shell · 目录`。
- 切终端（点标签）：`activate_terminal`，焦点跟着走到那个终端的输入框。
- 新建（「＋」）：`new_terminal`，新会话的回滚内容只有一行
  `▸ 新终端 · 工作目录 <dir>`，并切到「终端」页签。
- 关闭（「×」）：`close_terminal`；只剩一个终端时不动（界面也不画「×」）。
- 输入框跟着当前终端走：`Input::new(&term_input)` 里 `term_input` 是
  `App` 侧 `ws.term_input()`（当前会话的输入框实体）。

## 数据结构与持久化

不新增落盘字段（终端会话不跨重启保存，和改造前的终端内容一样只在内存里）。

`app/state.rs`：

- `pub(crate) const MAX_TERM_SESSIONS: usize = 6;`（同时最多 6 个终端）
- `pub(crate) const MAX_TERM_LINES: usize = 400;`（单个终端回滚上限，超出从头部丢）
- `pub(crate) struct TermSession { lines: Vec<TermLine>, input: Entity<InputState>, _enter: Subscription }`
- `WorkspaceState` 的 `term_lines` / `term_input` 换成：
  - `term_sessions: Vec<TermSession>`（始终至少一个）
  - `term_active: usize`（当前下标，取值始终落在 `term_sessions` 里）
- `WorkspaceState` 上的访问器 / 修改器：`term_lines()`、`term_input()`、
  `push_term_line()`（顺带裁到 `MAX_TERM_LINES`）、`clear_term_lines()`、
  `reset_terminal(lines)`（换工作区：回到单终端）、`term_active_after_close(closed)`。
- 纯函数 `term_active_after_close(active, len, closed)`：关掉当前终端接手后一个
  （末尾退一格），关掉它前面的整体前移一位；只剩一个时回 0。有单测覆盖。

**订阅的归属（内存约束）**：每个终端输入框的「回车跑命令」订阅（`App::subscribe_term_input`）
放在它自己的 `TermSession::_enter` 里，而不是 `App::_subscriptions`：终端关掉 / 换工作区
（`reset_terminal` 截断到 1 个）时，那个 `Subscription` 随 `TermSession` 一起 drop，
不会只增不减。会话本身的规模上限见上面两个常量，输入框实体也随会话释放。

## 动作（`app/workspace.rs`）

- `App::subscribe_term_input(&input, window, cx) -> Subscription`：回车 → 取文本、清空、
  `run_terminal_command`。`App::new` 用它建第一个终端的订阅（不再往 `_subscriptions` 里塞）。
- `App::new_terminal(window, cx)`：到 `MAX_TERM_SESSIONS` 就早退；新建 `InputState`
  （占位文案与第一个终端一致）、挂订阅、铺一句工作目录提示、切到它、聚焦。
- `App::activate_terminal(index, window, cx)`、`App::close_terminal(index, window, cx)`。
- `App::focus_terminal(window, cx)`：把焦点交给当前终端的输入框（`run_terminal_command`
  结束时也改走它）。
- `run_terminal_command` 里的 `ws.term_lines.push(...)` / `clear()` / 400 行裁剪全部换成
  `ws.push_term_line(...)` / `ws.clear_term_lines()`（裁剪顺手做完）。
- `load_target` 里 `self.ws.term_lines = term_lines` 换成 `self.ws.reset_terminal(term_lines)`。
- `app/project.rs::open_project_terminal`：改用 `push_term_line` + `ws.term_input()`。
- `app/shell.rs::refresh_placeholders`：遍历 `ws.term_sessions` 逐个换占位文案。

## 视图

- `views/workbench.rs`
  - `editor_area(app, window, cx)` 多拿了 `window`（给 `set_line_number` 用），不再拼接
    语言服务条，也不再画两张卡片；返回的只是编辑器本身。
  - `language_service_bar` → `pub(crate) fn language_service_segment`：去掉 26px 高 /
    整宽 / 底色 / 上边框 / `flex_1()` 占位，改为 22px 高、`gap 6` 的一段，放进状态栏里。
  - `language_service_card` / `language_service_install_card` 改成 `pub(crate)`，
    绝对定位由 `left 14` 改为 `right 14`（`bottom 32` 不变，正好贴在最底部状态栏上方）。
  - 新增 `term_session_tab(index, active, closable, cx)`；`terminal_panel` 的标签行改为
    终端标签 + 「＋」+ 竖线 + 输出 / 问题；`TermTab::Terminal` 的分支读 `ws.term_lines()`，
    输入框读当前会话的 `term_input()`。
- `views/dev.rs`
  - `status_bar(app, cx)` 的 `cx` 从 `&gpui_kit::App` 改为 `&mut Context<App>`（要挂监听），
    Workbench 分支在「本地」之后插入竖线与 `language_service_segment(app, cx)`。
  - `render`：`DevTab::Workbench` 且 `lsp_card_open` / `lsp.install.is_some()` 时，把两张卡片
    挂到根节点（根节点是 `relative`，卡片的绝对定位相对整窗）。

## 与界面稿的差异

- 界面稿 ② 里行号槽的「当前行底色」是组件自带的 active line 高亮，实现沿用组件行为
  （不改样式参数）。
- 界面稿 ③ 里终端标签前面有个绿点（运行指示），实现里没有做：这个终端是「一条命令一次
  输出」的模型，没有「正在运行」的持续状态可指示，多画一个静态绿点会误导。
- 界面稿里「＋」的悬停提示气泡（「新建终端」）：实现里没加 tooltip ——仓库现有按钮
  （保存、复制、页签）都没有 tooltip 组件可复用，这里保持和其它图标按钮一致，
  悬停变底色 + 到上限置灰。
- 界面稿 ⑤ 里两张卡片靠右（`right 14 · bottom 32`）与实现一致。

## 验证

- `cargo check --offline` 通过（无警告）。
- `cargo test --offline`：新增单测
  `closing_a_terminal_picks_the_next_one_or_steps_back`（覆盖关掉当前 / 最后一个 /
  前面的那个 / 后面的那个 / 只剩一个），与既有单测全部通过。
- 界面改动按仓库红线只做编译检查，没有做无头渲染验证；release 构建只构建不跑测试。
- 手工确认点：工作台底部状态栏出现语言服务段、点它卡片从状态栏上方靠右弹出；
  编辑器换文件后行号槽在；终端「＋」多开、切标签、关标签、到 6 个时「＋」置灰。

## 回滚点

- 只改视图 / 动作 / `WorkspaceState` 的终端字段，没有落盘格式变化。
- 回滚：`views/workbench.rs`、`views/dev.rs`、`app/workspace.rs`、`app/state.rs`、
  `app/shell.rs`、`app/project.rs` 恢复到本次改动之前即可，`chat_store.json` 不受影响。
