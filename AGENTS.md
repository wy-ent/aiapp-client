# Project Agents.md Guide

> **Read first**: For the full project overview, see [README.md](./README.md) (any AI collaborator should start there).
>
> **重启后先读**：`docs/plans/pending-chat-streaming.md`（跨会话记忆 / 未完成的待办）。

This is a [MoonBit](https://docs.moonbitlang.com) project.

You can browse and install extra skills here:
<https://github.com/moonbitlang/skills>

## 跨会话记忆（待办交接）

每次开始工作前先看 `docs/plans/pending-chat-streaming.md`，里面记录了：

- 已完成的模块（不要再动）：`model/api.rs`、`agent/mod.rs`、`chat/mod.rs`、`chat/live.rs`、`workspace/git.rs`、`views/dev.rs`；
- 未完成的待办：`crates/desktop/src/app/turn.rs`、`crates/desktop/src/app/chat.rs` 与 `crates/desktop/src/views/chat.rs` 的流式对话补丁
  （补丁正文在 `docs/plans/chat-streaming-patch.md`）；
- 未完成的内存优化待办：`docs/plans/pending-chat-streaming.md` 第 6 节 + `docs/plans/desktop-chat-memory-perf.md`
  第 8 节（T1~T8，**T1 正文虚拟化**优先，200MB 目标缺口在那里；T7 已实测关掉）；
- 恢复步骤：`read_file` 用 `start_line/end_line` 分段读全，再用 `edit_file` 局部打补丁
  （`app.rs` 已拆成 `app/` 目录，待改动分别落在 `app/state.rs`、`app/shell.rs`、`app/turn.rs`）。
- **验证红线**：UI 改动只做编译检查，**不做无头渲染 / 像素级验证**；**release 构建只构建不跑测试**
  （用户用的就是这个仓库的 `target/release/aiapp-desktop`，详见下方「验证方式」）。
- **设计稿流程**：**只有新界面 / 新组件 / 新模块**才先出一份**界面稿** `-vN.html`（示例数据
  写死在页面里、明暗两套、无外链）放进项目产物目录（`~/.aiapp/artifacts/<项目 slug>/`；
  **多仓库工作区放进要改的那个仓库的子目录**，如 `<项目 slug>/aiapp-client/`；多版本带版号），
  **等用户确认后再实现**；要不要另出一份 `-vN.md` 需求稿由模型自己判断；加个按钮、加个
  右键菜单这类小改动不用出稿（详见下方「设计稿先行」）。

### 设计稿先行（只有新界面 / 新组件 / 新模块才需要）

**只有要做新界面、新组件或新模块时**，才先出一份**界面稿**（HTML UI 稿），**等用户确认后
再动代码**（该不该出稿看本节末尾的判断清单）。这条规则由 app 内置（`app/prompt.rs` 的
`design_draft_rule`，每轮都在 system prompt 里），本节是仓库侧的同口径记录：

- 设计稿 = **UI 界面稿**，不是需求文档：一张把成品界面画出来给人看的静态页。
- 文件名用**用户的语言**（写死在 app 的 `design_draft_rule` 里，按会话语言判断）：
  中文用户出中文文件名（如 `导出面板-v1.html`），不许自选英文 slug；只有 `-vN`
  版号与 `.html` 扩展名保持 ASCII。
- 位置：稿子放进**本项目产物目录** `~/.aiapp/artifacts/<项目 slug>/`
  （按**项目**隔离：每个项目一个目录，不按对话分，同一项目的多个对话共用）。
  具体放在哪一层看工作区结构（判定口径与 `workspace/git.rs` 的 `discover_repos` 一致，
  最多向下看两层）：
  - **单仓库**（工作区根目录自己就有 `.git`，或根目录下扫不到任何子仓库）：
    直接放 `<项目 slug>/` 根下，不额外建子目录；
  - **多仓库**（工作区根目录本身不是仓库，下面有多个仓库，例如本仓库的
    `aiapp-client/`、`aiapp-lib/`、`aiapp-os/`）：放进**要改的那个仓库的子目录**，
    如改了 `aiapp-client` 就放 `<项目 slug>/aiapp-client/<功能>-v1.html`，
    不要几个仓库的稿子平铺在一起；
  - **跨多个仓库**的改动：放 `<项目 slug>/` 根下（在仓库之上），文件名里点出涉及的仓库。
  app 里从侧边栏「浏览器」tab 的「项目产物」列表打开（条目按相对路径显示，如
  `aiapp-client/xxx-v1.html`，点一下就在预览窗口渲染 HTML）；
  「查看产物」→「产物」页也能看到这些文件（点一行会在文件管理器里打开它）。
  同一功能要改多次时**文件名带版号**：`<功能短横线命名>-v1.html`，
  下一版就 `-v2`，旧版保留不删，方便对比改了什么。
- 每次出稿产出**一份** `<功能短横线命名>-vN.html`：单文件、不引外链与网络资源（无 CDN、
  无外部图片 / 字体、无 `@import`、无 fetch），**示例数据写死在页面标记里**（假的项目名、
  对话标题、时间、条数……就是真实界面会显示的东西），尺寸 / 配色 / 字号 / 间距 / 图标照
  现有界面**手写**，**明暗两套都做**（点击等交互可以静态模拟）。页面里只出现界面自身的
  文案与状态，不写需求段落、规格小节、色值表、边界情况清单。稿子是手写的静态页，
  **不是**把 app 真界面渲染出来（仍遵守下方「验证方式」的红线）。
- `.md` 需求稿**可选**：要不要另出一份 `<功能短横线命名>-vN.md`（数据规则、存储 / 迁移与
  向后兼容、提示词改动这类文字上说不清的东西）由模型自己判断；md 需求稿永远不能替代
  HTML 界面稿。
- **先确认再实现（确认弹窗）**：稿子出完就停下来，在回复里把这份界面稿的路径告诉用户、
  说清这版想解决什么、哪些地方可能要看感受，**并且单独调用 `request_confirmation`** 弹出
  确认弹窗（不能和其它工具放在同一轮）：问题里写明界面稿文件名和这一版解决的问题，选项固定为
  **「开始实现」「确认需求」「不实现」** 三个：
  - 「开始实现」→ 按这份界面稿改实现代码；
  - 「确认需求」→ 继续和用户对齐需求，改了稿就出 `vN+1` 再弹一次确认；
  - 「不实现」→ 什么都不改，只回一句收尾（这一轮的写文件 / 改文件工具都会被拒）。
  用户提了调整就出 `vN+1` 重新确认。只有用户明确说「不用出稿，直接做」时才跳过出稿与确认。
  仓库侧对应实现：`app/prompt.rs` 的 `design_draft_rule`、`agent/mod.rs` 的 `DraftWatch` 与
  `preview/drafts.rs` 的 `user_asked_to_implement` / `user_refused_implementation`。
- 界面稿以**界面美观与布局合理**为主：把页面结构与信息层级、入口放在哪里、控件尺寸与
  间距、与现有页面的视觉风格（圆角 / 配色 / 字号 / 图标）如何保持一致、交互与反馈
  （hover、禁用、空态、保存提示）都**画出来**。有文案的给出中英文两版。
- 需求稿（如果另出）至少包含：背景（为什么做）、目标 / 非目标、界面与布局说明、
  数据结构与持久化（含向后兼容）、提示词或接口改动、边界与回滚点、
  验证方式（单测 + 编译检查）。
- 性能是编码约束（见下方「性能要求」），不需要在设计稿里单独成节，实现时照那条约束做即可。
- 实现完成后：在 `docs/plans/<功能短横线命名>.md` 写一份实现记录（以另出的 md 需求稿为
  底稿，没出 md 就直接按界面稿写），状态从「设计」改成「已实现」，并补一节实现结果
  （改了哪些文件、与界面稿的差异），再登记到下方「设计稿索引」；产物目录里的 html
  （以及另出的 md）原样保留，方便回看当时确认的是哪一版。
- **协作口径（AI 团队 / 群聊时最容易漏的一条）**：出稿内容由**设计师（界面与交互设计）**
  给出，**产品经理（需求分析）**负责落盘到项目产物目录；落盘后**停手等用户确认**，确认前不进实现。
  只把「设计分析」写在群聊消息里**不算出稿**（产物目录里没有那份 html 界面稿就是没出稿）。
  横跨桌面端（GPUI）与 Vue 两端的功能，稿子里两端都要画。
- **该不该出稿（判断清单）**：
  - **需要出稿**：新增一整块界面（页面 / 面板 / 弹窗 / 侧边栏区块）；新增一个可复用组件
    （卡片、列表项、菜单、tooltip、输入控件之类）；新增一个模块或子系统（新技术方案、
    新的持久化、新的后台任务 / 服务之类）；以及会引入新交互流程、新布局结构或新视觉语言的
    改动。
  - **不需要出稿**：在已有界面 / 已有组件里做小改动——加个按钮、加个菜单项 / 右键菜单项、
    加个图标或一行文案、加个开关或快捷键、改文案、样式微调、纯 bug 修复。这类直接改代码，
    回复或提交说明里写清改了什么、为什么就够了。
  - **拿不准**时按「不需要出稿」处理，直接做并说明；只有用户明确要求出稿时才出。

### 性能要求（实现新功能必须遵守）

这个仓库是常驻桌面端（GPUI），用户一开就是一整天，历史上出现过 RSS 500~700MB、单核 98%
的卡顿事故（详见 `docs/plans/desktop-chat-memory-perf.md`）。所以**写代码前先想性能**，
把「会不会占内存 / 会不会每帧重算」当成和功能正确性同级的验收项：

- **每帧不做重活**：`render` / 元素构建里不做文件或网络 IO、不整表序列化、不做全量 O(n)
  扫描、不 `clone` 大结构（大对象放 `Arc`，字符串用 `&str` / `SharedString` 且只在真正要
  显示的分支里建）。
- **重活下沉**：耗时计算 / 落盘 / 网络一律放后台线程或惰性执行，主线程只做状态更新；
  高频事件（输入框 `on_change`、滚动、hover、tick）回调里只更新轻量状态。
- **缓存要可失效且有上限**：带 memo / 缓存的逻辑，键必须覆盖所有影响结果的输入（改了输入
  要能自动失效，参考上下文估算 memo 的键）；长生命周期的容器（`HashMap` / `Vec` / 面板
  状态 / 渲染缓存）必须有容量上限或按轮次裁剪，不能只增不减。
- **写盘去抖 + 后台写**：`chat_store.json` 这类大文件（十几 MB）只能通过 `mark_chat_dirty`
  去抖后后台快照写，禁止在交互路径里同步 `save()`。
- **定时器与出帧**：不新增高频 `timer` / 动画；必须用的话基准不低于 33ms，并在不需要时停掉，
  避免主线程持续出帧。
- **列表与折叠**：长列表用 `uniform_list` 只渲染可见项，重内容（工具面板、思考面板）默认
  收起，只渲染最近 K 轮（见 `VISIBLE_ROUNDS`）。
- **内存只涨不落要有解释**：新增常驻状态要在代码注释或提交说明里写清它的规模上限与
  释放时机（这一条属于编码约束，不写进设计稿）；大对象不要长期挂在全局 state 上。
- **验证**：逻辑部分写不启动窗口的单测；涉及内存 / 卡顿的改动要说明如何在 release 版用
  `ps -o rss,pcpu -p PID`、`vmmap -summary PID`、`sample PID 3` 复测（默认只做编译检查 +
  单测，见下方「验证方式」）。

### 设计稿索引（已实现的功能）

> 用户确认过的那份 html 界面稿（以及另出的 md 需求稿）留在项目产物目录里；这里登记的是
> 实现完成后落在 `docs/plans/` 的实现记录。

| 设计稿 | 功能 | 关键文件 |
| --- | --- | --- |
| `docs/plans/global-memory.md` | 全局记忆（设置 → 全局记忆，注入所有对话的 system prompt） | `chat/mod.rs`、`app/prompt.rs`、`views/settings.rs` |
| `docs/plans/desktop-context-management.md` | 上下文管理 / 统计 / 压缩 | `chat/mod.rs`、`agent/mod.rs`、`views/chat.rs` |
| `docs/plans/desktop-chat-memory-perf.md` | 对话列表与上下文统计性能 | `app/chat.rs`、`app/prompt.rs`、`views/chat.rs` |
| `docs/plans/chat-change-list-panel.md` | 文件变更列表（输入框上方可折叠面板） | `views/chat.rs` |
| `docs/plans/chat-capability-mention-connector.md` | 会话能力（创意设计 / 代码编辑 / 普通）、`@` 文件与文件夹提及、技能与连接器 | `chat/mod.rs`、`app/prompt.rs`、`app/chat.rs`、`views/chat.rs`、`stores/app.ts`、`layouts/MainLayout.vue` |
| `docs/plans/artifact-link-preview-dock.md` | 预览面板附着 ↔ 独立窗口切换；消息内产物引用 chip（正文里提到的产物文件点一下开预览） | `preview/mod.rs`、`preview/window.rs`、`preview/links.rs`、`app/preview.rs`、`core/prefs.rs`、`views/artifact_links.rs`、`main.rs` |
| `docs/plans/project-capability-capture.md` | 内置规则「项目能力沉淀」+ 项目技能（`.aiapp/skills/`）/ 规则 / 记忆的自动落盘与建议条，项目详情「能力」tab | `chat/mod.rs`、`skill/mod.rs`、`agent/capture.rs`、`app/capture.rs`、`app/prompt.rs`、`views/capture.rs`、`views/project.rs` |
| `docs/plans/model-health-stats.md` | 模型健康统计 v2（选模型列表：每行健康点、悬浮模型名的「模型详情」卡里是今天 / 本周 / 本月 × 超时 / 失败 / 限流，按配置 + 模型分别记账；v1 的对话统计面板区块已移除） | `model/health.rs`、`model/api.rs`、`views/chat.rs` |
| `docs/plans/project-todos-requirements.md` | 项目需求与待办（项目详情「需求与待办」tab，AI 与用户都能建；对话里输入框上方 chip 勾选条目随消息带给模型；`project_items` 工具记条目 + 提示条可撤销；未完成条目进系统提示） | `chat/mod.rs`、`app/items.rs`、`app/prompt.rs`、`app/turn.rs`、`agent/items.rs`、`agent/mod.rs`、`views/project.rs`、`views/items.rs`、`views/chat.rs`、`app/state.rs`、`app/shell.rs`、`app/chat.rs`、`chat/live.rs` |
| `docs/plans/chat-composer-controls.md` | 对话页底部控制区：能力卡可点、选择器并成一行、对话内选大模型（上下文 / 思考强度、重启不丢、下一条消息生效）、输入框拖动改高、点上下文圆圈开合统计面板；同一个地址下可开启多个模型（设置里多选，模型下拉按配置分组）；沉淀确认卡片先摊开类型 / 标题 / 正文预览；内置规则「设计稿先行」改成出稿后弹确认弹窗（开始实现 / 确认需求 / 不实现） | `views/chat.rs`、`app/chat.rs`、`app/models.rs`、`app/state.rs`、`core/prefs.rs`、`chat/mod.rs`、`views/settings.rs`、`views/capture.rs`、`app/prompt.rs`、`agent/mod.rs`、`preview/drafts.rs` |
| `docs/plans/project-subproject.md` | 项目里的子项目（多仓库工作区下把某个仓库挂在总项目下单独开聊；侧栏按总项目分组、子项目缩进嵌套与折叠；总项目 ⋮ 菜单 / 「打开子项目」弹窗；子项目「关闭子项目」；对话页页头面包屑与「子项目」胶囊；**远程项目同样支持**：后台 SSH 扫远程仓库 + 分支、弹窗扫描中 / 出错态） | `chat/mod.rs`、`app/state.rs`、`app/shell.rs`、`app/project.rs`、`app/workspace.rs`、`app/remote.rs`、`views/dev.rs`、`workspace/git.rs`、`workspace/target.rs`、`remote/ssh.rs` |
| `docs/plans/project-name-color.md` | 侧栏项目名称配色（项目名按项目上色：没设过色按项目 key 自动配色、同一项目每次启动同色；⋮ 菜单里一排色点 + 「自定义颜色…」`#RRGGBB` 输入框 + 「自动」复位；深色主题下过暗的颜色自动提亮） | `chat/mod.rs`、`ui/theme.rs`、`app/state.rs`、`app/shell.rs`、`app/project.rs`、`views/dev.rs` |
| `docs/plans/workbench-bottom-tools.md` | 工作台底部工具区改造（语言服务从编辑器底部挪到窗口最底部状态栏、两张卡片贴状态栏上方靠右弹出；编辑器换文件时显式打开行号槽；终端面板「＋」多开（上限 6 个）、标签切换与关闭、回滚各 400 行、订阅随会话释放） | `app/state.rs`、`app/workspace.rs`、`app/shell.rs`、`app/project.rs`、`app/tests.rs`、`views/workbench.rs`、`views/dev.rs` |
| `docs/plans/file-menu-open-file.md` | 文件菜单与打开文件（菜单栏：macOS 系统菜单栏 `cx.set_menus`，Windows / Linux 窗口内菜单行 + `NativeMenu`；打开文件：菜单 / 拖到 Dock 图标与 Windows exe（argv、`on_open_urls`）/ 拖进窗口 `on_drop` / 最近打开；工作区外文件开成带「外部」标记的标签；`scripts/package-macos.sh` 打 `aiapp.app`） | `core/prefs.rs`、`workspace/mod.rs`、`app/files.rs`、`app/menu.rs`、`app/state.rs`、`app/shell.rs`、`app/workspace.rs`、`app/settings.rs`、`views/menu_bar.rs`、`views/workbench.rs`、`views/dev.rs`、`main.rs`、`scripts/package-macos.sh` |

### 大文件规则（重要）

`read_file` 单次最多返回约 **32k 字符**，但已支持按行分段读取：超过上限时返回
`[read_file] path：第 a-b 行 / 共 N 行` 的头尾信息，并在末尾给出下一次调用参数
（`{"path":"...","start_line":b+1}`，可选 `end_line`）；按提示翻页即可读全。

修改大文件优先用 `edit_file`（参数 `path` / `old_text` / `new_text` / 可选 `replace_all`）
做精确局部替换。`old_text` 必须与文件内容逐字符一致（含空白与换行），默认要求唯一匹配；
需要替换多处时传 `"replace_all": true`。

`write_file` 有防截断保护：若现有文件超过 32k 字符、新内容更短、且本轮尚未完整读过该文件，
写入会被拒绝并提示改用分段读取或 `edit_file`。因此不要用截断的读结果去整文件覆盖大文件。

新写 `.rs` 仍建议控制在 30k 字符以内；文件确实过大时按功能拆成模块目录（如 `app/`、`views/`、
`workspace/`），**不要用 `include!` 拼接片段**（旧的 `split-large-rs.py` 已删除）。

### 验证方式（重要）

**不要做无头渲染 / 像素级验证**：不要为了确认 UI 改动而跑快照场景（`--features snapshot`、`chat-stream` 等）、
不要渲染截图后逐像素比对、不要写临时的 `simulate_mouse_move` / 悬停探针 / 调试子命令去验证界面效果。

UI 改动的验证只做**编译检查**（`cargo check --offline`，必要时 `--all-targets` / `--features snapshot`），
然后由用户自己启动 app 目视确认；需要行为确认时优先写纯逻辑单元测试（不启动窗口/渲染）。
这样做是为了避免把 token 花在渲染调试上。

**release 构建不跑测试**：用户当前用的程序就是这个仓库构建出来的 release 产物
（`crates/desktop/target/release/aiapp-desktop`）。做 release 构建时**只构建，不跑 `cargo test`**：

```bash
cd crates/desktop && cargo build --release --offline
```

跑测试会重新编译大量测试二进制、占住 `target/` 目录锁并抢 CPU，拖慢或干扰正在运行的实例。
需要测试时单独跑 debug 版 `cargo test --offline`（不带 `--release`），并避免在用户正在使用期间长时间占用
`target/` 锁；release 产物由用户自己启动确认。

### 命令执行工具（`run_command`）

桌面端 AI 代理内置 `run_command`（`crates/desktop/src/agent/command_tools.rs`），参数为
`{"command": "..."}` 与可选 `timeout_secs`（默认 300，上限 300）。命令在 workspace 根目录以
非交互 shell 运行（stdin 关闭），用于运行构建、测试、lint 等验证命令（如
`cargo build --offline`、`cargo test --offline`）。权限门控：`ReadOnly` 权限以及 `Ask`/`Plan`
对话模式下工具不可用；`Ask`/`AutoEdit` 权限每次执行前请求确认；`FullAccess` 自动执行。
命令在独立进程组中启动，超时（最长 5 分钟）或取消会杀掉整个进程组（含 `cargo` 派生的
`rustc` 等子进程），读取输出的等待也有上限，因此命令结束后代理一定会拿到结果并继续下一步；
输出超过约 24k 字符时保留头尾并标注截断。

## 桌面端源码目录（`crates/desktop/src`）

一个文件夹 = 一个功能模块（与 `views/` 同样的组织方式），根目录只留 `main.rs` 和
`snapshot.rs`（`--features snapshot` 下的无头截图场景）：

| 目录 / 文件 | 内容 |
| --- | --- |
| `core/` | `prefs.rs`（偏好设置与启动参数）、`credentials.rs`（API key / SSH 密码） |
| `model/` | `api.rs`（OpenAI 兼容模型 API，非流式 / SSE 流式） |
| `agent/` | `mod.rs`（对话循环）、`file_tools.rs`、`command_tools.rs`、`capture.rs`（项目能力沉淀） |
| `chat/` | `mod.rs`（会话存储 `chat_store.json`）、`live.rs`（流式渲染状态） |
| `workspace/` | `mod.rs`（本地文件树读写）、`target.rs`（本地 / 远程统一目标）、`git.rs`、`fs_guard.rs` |
| `remote/` | `ssh.rs`（远程 Linux：连接测试、终端、浏览、端口转发） |
| `preview/` | `mod.rs`（按需创建的 WebView 预览窗口 + 本地静态服务器） |
| `ui/` | `mod.rs`（共享绘制原语）、`theme.rs`、`md.rs`、`i18n.rs` |
| `views/` | 各界面渲染函数（`normal.rs` / `dev.rs` / `chat.rs` / …） |
| `app/` | 根应用状态与动作，按职责再分子模块（见下表） |

`app/` 里每个子模块各写自己的 `impl App` 块，对外统一通过 `crate::app::*` 使用
（`app/mod.rs` 把各子模块 `pub(crate) use` 出来，因此路径与拆分前一致）：

| 文件 | 内容 |
| --- | --- |
| `state.rs` | `App` 结构体与配套状态类型（界面路由、运行时状态、常量） |
| `shell.rs` | `App::new` 构造装配、`Render` / `Drop`、窗口选项与外壳动作 |
| `settings.rs` | 偏好设置：主题 / 语言 / 模式与各类开关 |
| `models.rs` | 模型配置与凭据（模型列表、密钥存取、连通性测试） |
| `capture.rs` | 项目能力沉淀：快照、条目记账、撤销 / 忽略 / 重试、项目详情「能力」tab 的开关与删除 |
| `chat.rs` | 会话与消息输入：会话列表、草稿、搜索、删除 |
| `turn.rs` | 一次模型回合：启动、流式进度、收尾、自动重试 |
| `confirm.rs` | 待批准的写操作与需求确认 |
| `prompt.rs` | 模型请求上下文（system prompt + 历史消息拼装） |
| `team.rs` | 团队协作与群聊 |
| `project.rs` | 项目详情页与项目级动作 |
| `workspace.rs` | 工作区、文件树、标签页、终端、打开目录弹窗 |
| `files.rs` | 打开文件：菜单 / 拖放 / 命令行 / 最近打开（工作区外文件开成外部标签） |
| `menu.rs` | 菜单栏：`文件 / 编辑 / 视图 / 窗口 / 帮助` 的菜单模型、菜单动作与快捷键 |
| `git.rs` | Git 与 AI 补丁（状态、暂存、提交、推送） |
| `remote.rs` | 远程 SSH：主机配置、连接、远端终端、端口转发 |
| `preview.rs` | 预览服务与内置浏览器面板 |
| `tests.rs` | `app` 的单元测试 |

## Project Structure

- MoonBit packages are organized per directory; each directory contains a
  `moon.pkg` file listing its dependencies. Each package has its files and
  blackbox test files (ending in `_test.mbt`) and whitebox test files (ending in
  `_wbtest.mbt`).

- In the toplevel directory, there is a `moon.mod` file listing module
  metadata.

## Coding convention

- MoonBit code is organized in block style, each block is separated by `///|`,
  the order of each block is irrelevant. In some refactorings, you can process
  block by block independently.

- Try to keep deprecated blocks in file called `deprecated.mbt` in each
  directory.

## Tooling

- `moon fmt` is used to format your code properly.

- `moon ide` provides project navigation helpers like `peek-def`, `outline`, and
  `find-references`. See $moonbit-agent-guide for details.

- `moon info` is used to update the generated interface of the package, each
  package has a generated interface file `.mbti`, it is a brief formal
  description of the package. If nothing in `.mbti` changes, this means your
  change does not bring the visible changes to the external package users, it is
  typically a safe refactoring.

- In the last step, run `moon info && moon fmt` to update the interface and
  format the code. Check the diffs of `.mbti` file to see if the changes are
  expected.

- Run `moon test` to check tests pass. MoonBit supports snapshot testing; when
  changes affect outputs, run `moon test --update` to refresh snapshots.

- Prefer `assert_eq` or `assert_true(pattern is Pattern(...))` for results that
  are stable or very unlikely to change. For snapshot tests that record
  structured debugging output, derive `Debug` and use `debug_inspect`, rather
  than deriving `Show` for debugging. For solid, well-defined results (e.g.
  scientific computations), prefer assertion tests. You can use
  `moon coverage analyze > uncovered.log` to see which parts of your code are
  not covered by tests.
