# 产物引用（消息内可点击预览）+ 预览面板附着 / 独立窗口切换 — 设计稿 v1

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端：`views/chat.rs`、`preview/mod.rs`、
> `preview/links.rs`（新）、`app/preview.rs`、`views/dev.rs`、`core/prefs.rs`）。
> 预览页：`/Users/peng/.aiapp/artifacts/aiapp-c931efe8/artifact-link-preview-dock-v1.html`
> （单文件、无外链、明暗两套）。
> 状态：**已实现**。3.4 / 3.5（预览面板附着 ↔ 独立窗口切换）见「九、实现情况」；
> 3.3（消息内产物引用 chip）见「十、实现情况」。

## 一、背景

设计稿先行规则要求把 `-vN.md` 与 `-vN.html` 一对文件落进项目产物目录
（`~/.aiapp/artifacts/<项目 slug>/aiapp-client/`），落盘后停手等用户说「实现」。
现在这两份文件在**聊天里只是纯文本**，用户提出两件事：

1. **消息里列出的设计稿文件点不开。** `ui/md.rs` 对 `[text](url)` 只保留 label、丢掉
   url，也没有点击命中；裸路径更没有任何入口。想看预览只能自己去侧边栏
   「浏览器 → 项目产物」里翻，或者把路径粘进浏览器 / Finder。
2. **预览只有一种摆法。** `BrowserPanel` 只能停靠在内容区右侧
   （`views/dev.rs::dock_browser`，宽 300–820，由 `prefs.browser_width` 记住）。窗口一窄
   或想一边看稿一边改对话，停靠栏就把对话挤没了；想放大看稿，又没法把它甩到另一块屏。

## 二、目标 / 非目标

**目标**

- 助手消息里出现的**产物文件**（`.html` 预览页、`.md` 设计稿）在正文下方渲染成一行
  「产物引用」chip，**点一下就打开预览**，不用记路径、不用去侧边栏找。
- 预览面板支持**附着（停靠主窗右侧）↔ 独立窗口**双向切换；切换保留标签页与当前页；
  偏好写进 `prefs`，下次点产物引用按偏好开。
- 缺失 / 已删除的产物明确置灰不可点，不让用户撞空。
- 渲染路径**零文件 IO**：识别是纯字符串匹配 + 记忆化，符合性能约束。

**非目标**

- 不做正文里每一处路径的内联可点击（只做「产物引用」行；markdown 链接语法行为不变）。
- 不做多个独立预览窗口：同一时刻只有一个预览，要么附着，要么一个独立窗。
- 不改 Vue（PC / Web）端：那端没有工作区、没有产物目录、没有 `browser_artifacts`；
  等有产物清单接口再补。
- 不改 WebView 复用策略：仍是一个 `gpui_webview::WebView` 服务面板里所有标签页。
- 不做「预览 ↔ 代码」对照、不做导出；本次只解决「点得开」和「摆得开」。

## 三、界面与布局设计（重点）

### 3.1 现有链路与本次插入点

| 环节 | 现在 | 本次 |
| --- | --- | --- |
| 消息正文 | `ui::md::render_markdown` | 不动 |
| 消息下方 | 无产物入口 | **新增**「产物引用」行（3.3） |
| 打开预览 | 侧栏「浏览器」列表 → `open_browser_artifact` | 同一入口改走 `open_artifact_anywhere`（按偏好路由） |
| 预览面板 | 只能附着（`dock_browser`） | 附着 / 独立窗口，strip 上一个按钮切换（3.4） |
| 偏好 | `browser_width` | 新增 `preview_detached`、`preview_window_w/h` |

### 3.2 浅 / 深色与沿用 token

沿用 `ui/theme.rs`，**不新增任何 hex**（`dark_equivalent` 的 `other => other` 会把没登记
的色原样透出，深色下会刺眼）：

| 用途 | token | 浅色 | 深色 |
| --- | --- | --- | --- |
| 页面底色 | `CANVAS` | `#F5F7FB` | `#0B1220` |
| 卡片 / 面板 / 输入框底 | `SURFACE` | `#FFFFFF` | `#111827` |
| 次级底（次 chip 底、strip 底） | `SURFACE_SOFT` | `#F8FAFC` | `#172033` |
| 描边 / 细分隔线 | `LINE` / `LINE_SOFT` | `#E2E8F0` / `#EEF2F7` | `#263244` / `#1C2638` |
| 正文 / 次 / 弱 / 最小字 | `INK` / `INK_2` / `INK_3` / `INK_4` | `#0F172A` / `#334155` / `#64748B` / `#94A3B8` | `#F1F5F9` / `#CBD5E1` / `#94A3B8` / `#64748B` |
| 主色（可点的东西：预览 chip、按钮 hover） | `BRAND` / `BRAND_600` / `BRAND_50` | `#2563EB` / `#1D4ED8` / `#EFF6FF` | `#3B82F6` / `#60A5FA` / `#172554` |
| 运行中状态点 | `GREEN` | `#10B981` | `#34D399` |
| 缺失产物 / 警示文案 | `INK_4` / `AMBER_INK` | `#94A3B8` / `#B45309` | `#64748B` / `#FCD34D` |
| 错误提示（dev_notice 已有） | `RED_50` / `RED_INK` | `#FEF2F2` / `#B91C1C` | `#3B1414` / `#FCA5A5` |

规则：**主色只给「能点的东西」**——预览 chip、切换按钮 hover、聚焦环；说明性文字一律
`INK` / `INK_3` / `INK_4`，与 `views/chat.rs` 现有卡片同款。圆角只用两档：`8`（chip、按钮）
与 `6`（tab / strip 小按钮）。

### 3.3 消息内「产物引用」行

位置：助手消息正文（`render_markdown`）**正下方**、`4px` 间距、与正文同宽；在已有的
`chat-other` / 提交动作行**上面**（顺序：正文 → 产物引用 → 动作行）。没有命中就整行不出现。

```
┌─ 助手消息 ────────────────────────────────────────────────────────────┐
│ [a]  已把设计稿落到产物目录，两份成对：                                │
│                                                                       │
│      产物                                                             │  ← 10.5 INK_4（小标题）
│      ┌─────────────────────────────────────┐                          │
│      │ (👁) artifact-link-preview-dock-v1.html  v1  (↗) │           │  ← 主 chip：BRAND_50 / BRAND
│      └─────────────────────────────────────┘                          │
│      ┌──────────────────────────────────┐                             │
│      │ (📄) artifact-link-preview-dock-v1.md  v1 │                      │  ← 次 chip：SURFACE_SOFT / LINE
│      └──────────────────────────────────┘                             │
│      点一下就能预览；⌥ 点击换个形式打开。                                │  ← 可选的一行 10.5 INK_3，仅当有产物时
└───────────────────────────────────────────────────────────────────────┘
```

规格（GPUI，`views/chat.rs` 新增 `render_artifact_links`）：

| 项 | 值 |
| --- | --- |
| 行 | `v_flex`，`gap(4)`，`pt(4)`，宽 100% |
| 小标题 | `10.5` `INK_4`；有 2 个以上 chip 时才显示，只有 1 个时不显示（省一行） |
| chip 排列 | `h_flex` + `flex_wrap`，`gap(6)` |
| chip 体 | 高 `26`（`compact` 24）、`rounded(8)`、`px(8)`、`gap(5)`、`border_1`、`items_center`、`cursor_pointer` |
| **主 chip**（`.html` 预览页） | `bg(BRAND_50)`、`border(BRAND)`、图标 `Eye` `12` `BRAND_600`、名称 `11.5` `BRAND_600`、尾图标 `ExternalLink` `11` `BRAND_600` |
| **次 chip**（`.md` 设计稿、其它产物） | `bg(SURFACE_SOFT)`、`border(LINE)`、图标 `FileText` `12` `INK_3`、名称 `11.5` `INK_2` |
| hover（主） | `border(BRAND_600)` + `bg(BRAND_50)` 保持，名称不换色 |
| hover（次） | `bg(BRAND_50)`、`border(BRAND_600)`、图标与名称转 `BRAND_600` |
| 按下 | `bg(BRAND_50)` + `border(BRAND_600)`，不做位移 |
| 聚焦环 | `Tab` 可达，`2px` `BRAND_600` 描边（`occlude` 之外的焦点样式沿用现有 `ui::icon_btn` 焦点处理） |
| **缺失态** | 边框虚线 `LINE`、`bg(SURFACE)`、图标 `FileX` `12` `INK_4`、名称 `INK_4`、`cursor_default`、无 hover 变化；点击弹一行 `dev_notice`：「文件已不存在：<name>」 / "File no longer exists: <name>" |
| 名称 | 只显示 **basename**（`artifact-link-preview-dock-v1.html`）；`max_w(240)` 溢出截断；完整相对路径（`aiapp-client/xxx-v1.html` 或绝对路径）放 tooltip |
| 版本徽标 | 文件名尾 `-vN` 抽成 `vN`，`10` `INK_4`，名称右侧 `gap(4)`；没有版号不显示 |
| 数量上限 | 最多 `8` 个，按正文出现顺序；超出时尾随「+N」（`10` `INK_4`） |
| 尾注 | 与 chip 行同行末尾，`10.5` `INK_3`：「点一下预览 · ⌥ 点击在独立窗口打开」（独立窗偏好时反过来写「⌥ 点击附着打开」） |

**交互**

- 单击 = 按偏好 `prefs.preview_detached` 打开：附着态 → 打开（或复用）右侧停靠面板并激活该
  产物标签；独立态 → 在独立窗口打开（已有独立窗则复用并激活）。
- `⌥`（macOS）/ `Alt`（Win / Linux）+ 单击 = **反向**打开一次（不改偏好）。
- hover 约 `400ms` → tooltip：`<相对路径>` + 第二行操作提示（文案见 3.6）。
- 键盘：`Tab` 聚焦 → `Enter` 等同单击 → `⌥Enter` 反向打开。

**识别规则（`preview/links.rs`，纯函数）**

- 名字来源：现有 `app.browser_artifacts`（`refresh_browser_lists` 已扫好、已排序，元素是相对
  产物目录的路径，如 `aiapp-client/xxx-v1.html`）。**渲染里不读目录、不 `stat`**。
- 命中方式：把清单里每个条目的「相对路径」和「basename」当**字面量**在正文里找；另外认以
  产物目录绝对路径开头的写法（`/…/artifacts/<slug>/…/<name>`），命中的都折回清单条目。
- 只认清单里真实存在的文件，所以正文里随手写的 `xxx-v1.html` 不会被做成链接、`Cargo.toml`
  这类普通文件名不会被误认。
- 清单没加载（`browser_lists_loaded == false`）→ 返回空，不触发扫描；远程工作区清单本身为空
  → 自动不出行。
- 结果按正文出现顺序、去重（同一条目只留一次）、截断到 8 条。

**性能**

- `preview::links::artifact_links(text: &str, artifacts: &[String]) -> Vec<String>`：纯字符串
  匹配，无 IO，好写单测。
- 结果记忆化在 `App` 上：`artifact_link_memo: HashMap<u64, Vec<String>>`，键 = 正文 hash
  （配合 `browser_lists_loaded` 代号），容量上限 `256`，超限整表清空；
  `refresh_browser_lists` 时清空。
- **流式正文不写 memo**（每帧内容都在变，写进去只会把表刷满）；只在已完成的消息上缓存。

### 3.4 预览面板：附着 ↔ 独立窗口

切换按钮放在 `BrowserPanel` 的 **tab strip 最右侧**，与现有 `X` 关闭按钮同一组
（`24×24`、`rounded(6)`、图标 `12`、`INK_3`、hover `bg(SURFACE)`，与 `preview-close` 完全同款）。

```
┌─ tab strip (h32, SURFACE_SOFT, border_b LINE) ─────────────────────────────────┐
│ [👁 xxx-v1.html ×] [📄 产物 ×] [＋]              [⧉]  [✕]                      │
└────────────────────────────────────────────────────────────────────────────────┘
                                                    ↑            ↑
                                        preview-dock-toggle   preview-close
```

| 当前形态 | 图标 | tooltip（中 / 英） | 点击后 |
| --- | --- | --- | --- |
| 附着（默认） | `AppWindow` | 在独立窗口打开 / Open in its own window | 搬到独立窗口 |
| 独立 | `PanelRight` | 附着回主窗 / Dock back into the window | 搬回右侧停靠栏 |

规格：`id = "preview-dock-toggle"`，与关闭按钮 `gap(4)`；独立窗口里同一个组件、同一个位置，
只是图标与 tooltip 相反（面板只有一套渲染代码，靠 `is_detached: bool` 决定图标）。
底部 footer 文案不变（`本地预览 · 自动刷新 · 关闭即释放`）；模式由按钮图标 + tooltip 表达，
不额外加文字，避免窄停靠栏（300 宽）里挤。

**切换语义（关键是「重建」，不是因为懒）**

| 切换 | 做什么 | 保留 | 不保留 |
| --- | --- | --- | --- |
| 附着 → 独立 | 取当前 `tabs` 的 `Vec<TabSpec>` 与 `active` 索引 → `cx.open_window` 开独立窗口（root view `PreviewWindow`，内含新建的 `BrowserPanel`，用这组 spec 初始化）→ 释放停靠面板（drop `app.browser`，其 WebView 随之释放） | 每个标签页的类型（产物 / 文档 / 预览 / 空白）、标题、地址；当前激活页 | 标签页前进后退历史、页面滚动位置、地址栏里没提交的半截输入 |
| 独立 → 附着 | 从独立窗口取同一份 `tabs` 快照 → `app.open_browser_spec` 逐个重建到停靠面板并激活原激活页 → 关掉独立窗口 | 同上 | 同上 |

- 为什么必须重建：`gpui_webview::WebView` 创建时就绑定了所在窗口的 native view 树，无法跨窗口
  迁移；因此切换 = 在新宿主里重建面板（`BrowserPanel::new(base, specs, window, cx)` + 设
  `active`）。这也是为什么「不保留历史 / 滚动」要提前写清楚。
- 偏好：**切换时就写** `prefs.preview_detached`（附着 → `false`，独立 → `true`）并走现有
  `save_prefs` 落盘；下次点产物引用或侧栏条目按它开。
- 独立窗口外观：系统标题栏 + 窗口装饰，标题「预览 — <当前标签标题>」；尺寸取
  `prefs.preview_window_w/h`（首次 `980×720`），关闭时写回；位置不记（居中，避免拔掉外接
  屏后窗口跑到屏幕外）。
- 独立窗口里按 strip 的 `✕` 或系统关窗 = 关掉预览、释放 WebView、`app.preview_window` 置空；
  `prefs.preview_detached` **保持 `true`**（下次仍按独立窗开）。
- 停靠栏宽度仍是 `prefs.browser_width`（300–820，可拖），独立窗口不参与这个宽度。

### 3.5 独立窗口长什么样

```
┌─ 预览 — artifact-link-preview-dock-v1.html ─────────────────────────────┐  ← 系统标题栏 28
│ [👁 xxx-v1.html ×] [＋]                              [▯]  [✕]           │  ← strip 32（▯ = 附着回主窗）
│ ┌──────────────────────────────────────────────────────────────────┐    │
│ │ ← → ↻   ┌─ 🌐 artifact://artifact-link-preview-dock-v1.html ───┐ │    │  ← toolbar 38
│ └──────────────────────────────────────────────────────────────────┘    │
│                                                                          │
│   稿纸（CANVAS 打底，SURFACE 卡片，圆角 12，阴影）                       │
│                                                                          │  ← content flex_1
│                                                                          │
│ ● 本地预览 · 自动刷新 · 关闭即释放                                        │  ← footer 30
└──────────────────────────────────────────────────────────────────────────┘
```

独立窗口只有面板本身（strip + toolbar + WebView + footer），没有主窗的侧栏 / 对话 / 顶栏；
最小尺寸 `720×480`（`size_range`），再小工具栏会挤。

### 3.6 状态与反馈一览

| 情形 | 表现 |
| --- | --- |
| 正文里没有命中产物 | 整行不出现，零占位 |
| 命中 1 个 | 只显示 chip 行，不显示「产物」小标题 |
| 命中 2 个以上 | 小标题「产物」+ chips；超出 8 个尾随「+N」 |
| 产物文件已删 / 改名 | 清单刷新后 chip 消失；旧消息按清单重算，不会残留灰 chip；万一缓存命中前点了 → 打开前校验不存在 → `dev_notice`「文件已不存在：<name>」并刷新清单清缓存 |
| 远程工作区 | 清单为空 → 不出行；`ensure_preview` 的既有提示不变 |
| 同一文件在正文里出现多次 | 只留一个 chip（按清单条目去重，保持首次出现顺序） |
| 独立窗已开时再点产物 chip | 复用现有独立窗，新建/激活对应标签，不新开窗口 |
| 独立窗被用户关掉 | 下次点按 `preview_detached` 重新开；`app.preview_window` 置空 |
| 停靠面板按 `✕` 关掉 | 行为与现在一致；`preview_detached` 不变 |
| 窄窗（宽度 < 900） | 停靠最小宽 300 不变；不做自动切换，只在切换按钮的 tooltip 里提示可独立（文案不变） |
| 流式回复中产物刚出现 | 正文每帧变化不写 memo；这一轮结束后 chip 行出现并进 memo |

### 3.7 文案（中 / 英）

| 位置 | 中文 | 英文 |
| --- | --- | --- |
| 小标题 | 产物 | Artifacts |
| chip tooltip（附着偏好） | `<相对路径>` / 点一下预览 · ⌥ 点击在独立窗口打开 | `<rel path>` / Click to preview · ⌥ click to open in its own window |
| chip tooltip（独立偏好） | `<相对路径>` / 点一下预览 · ⌥ 点击附着打开 | `<rel path>` / Click to preview · ⌥ click to open docked |
| 尾注行 | 点一下预览 · ⌥ 点击换个形式打开 | Click to preview · ⌥ click to open the other way |
| 切换按钮（附着态） | 在独立窗口打开 | Open in its own window |
| 切换按钮（独立态） | 附着回主窗 | Dock back into the window |
| 独立窗口标题 | 预览 — {title} | Preview — {title} |
| 缺失提示 | 文件已不存在：{name} | File no longer exists: {name} |
| 超出上限 | +{n} | +{n} |

## 四、数据结构与持久化（含向后兼容）

```rust
// core/prefs.rs —— 新增字段全部带 serde 默认值：老 prefs.json 不用迁移
#[serde(default)]
pub preview_detached: bool,          // 默认 false = 附着
#[serde(default = "default_preview_w")]
pub preview_window_w: f32,           // 980
#[serde(default = "default_preview_h")]
pub preview_window_h: f32,           // 720

// preview/links.rs（新）
pub fn artifact_links(text: &str, artifacts: &[String]) -> Vec<String>;
pub fn content_key(text: &str) -> u64;   // FNV-1a，够用且便宜

// preview/mod.rs
pub enum BrowserPanelEvent {
    CloseRequested,
    DetachRequested,                 // 附着态点了切换按钮：请宿主搬到独立窗
}
pub struct BrowserPanel { /* 现有字段 */ is_detached: bool }
// 独立窗口的 root view（preview/window.rs 或 preview/mod.rs 内）
pub struct PreviewWindow { panel: Entity<BrowserPanel>, /* 订阅 */ }
pub enum PreviewWindowEvent {
    DockBack { tabs: Vec<(TabSpec, bool)>, active: usize }, // bool = 是否激活
}

// app/state.rs
pub browser: Option<Entity<BrowserPanel>>,            // 现有：附着面板
pub preview_window: Option<WindowHandle<PreviewWindow>>, // 新增：独立窗句柄
pub artifact_link_memo: HashMap<u64, Vec<String>>,      // 新增：上限 256
```

- `TabSpec` 已有 `kind / title / url / address`，可直接当快照类型用，无需新增结构。
- 产物清单不新增持久化：仍由 `refresh_browser_lists` 扫描（`app.browser_artifacts`）。
- 老 `chat_store.json` 不动：chip 是渲染时算出来的，不写进消息数据。

## 五、接口 / 提示词改动

- **不改系统提示词、不改模型请求**：模型本来就被告知「把 `-vN.md` 与 `-vN.html` 成对放进
  产物目录」，这次只是让消息里出现的文件名变成可点的。
- 可选（**本版不做**，留作后续）：在 `app/prompt.rs` 的设计稿规则里补一句「稿子文件名请原样
  写在正文里（不要只写目录名）」，提高命中率。

## 六、边界与回滚点

| 边界 | 处理 |
| --- | --- |
| 产物被删 / 改名 | 见 3.6；打开前校验 + 提示 + 刷新清单 |
| 远程工作区 | 无本地产物目录，清单为空，自动不出行 |
| 没有工作区 / 空项目 | 同上，行为退化为现状 |
| 独立窗口在多屏 / 拔屏后 | 位置不记，每次居中弹；尺寸记宽高并夹到最小 720×480 |
| 停靠面板与独立窗同时存在 | 不允许：切换是「搬走」，两个状态互斥（`browser` 与 `preview_window` 至多一个非空） |
| 长时间挂着独立窗 | 与停靠面板同款：一个 WebView、按需释放；关窗即释放 |
| 回滚 | 三块互不耦合：① 产物引用行（`preview/links.rs` + `views/chat.rs` 一段）② 切换按钮 + 独立窗（`preview/mod.rs` + `app/preview.rs`）③ prefs 字段。任一块出问题可单独摘掉；老 `prefs.json` 因新增字段带 serde 默认值而不受影响 |

## 七、验证方式

- **单测（不启窗）**
  - `artifact_links`：裸 basename 命中、相对路径命中、绝对路径命中、清单外的 `foo.html` 不命中、
    `Cargo.toml` 这类普通名不误命中、重复只留一次、超过 8 条截断并计数、空清单返回空、
    中文句子夹文件名能命中。
  - memo：同内容二次查找命中、`refresh_browser_lists` 后失效、超过 256 条整表清空。
  - prefs：老 JSON（不含新字段）反序列化 → `preview_detached=false`、`980/720`；新 JSON 往返一致。
- **编译检查**：`cargo check --offline -p aiapp-desktop`；`cargo test --offline -p aiapp-desktop`。
- **手工（release 版）**
  - 点 chip：附着偏好下打开右侧停靠并激活对应标签；`⌥` 点击走独立窗。
  - 附着 → 独立 → 附着 来回切两次：标签页 / 地址不丢，WebView 不残留（`vmmap -summary PID` 看内存回落）。
  - 长对话滚动：`ps -o rss,pcpu -p PID` 确认 RSS 不随滚动上涨（memo 有上限）。
- 不做无头渲染 / 像素级验证（遵守仓库红线）。

## 八、后续可做（不在本版）

- Vue（PC / Web）端：需服务端提供产物清单接口后再补同款 chip。
- 正文内联路径可点击（要改 `ui/md.rs` 的链接命中）。
- 预览与对话并排对照、独立窗口位置记忆（多屏）。
- 设计稿规则里补一句「文件名原样写进正文」的提示词引导。

## 九、实现情况（本轮只做 3.4 / 3.5：附着 ↔ 独立窗口）

已落地在 `aiapp-client/crates/desktop`：

| 设计稿条目 | 实现 | 说明 |
| --- | --- | --- |
| `prefs.preview_detached / preview_window_w / preview_window_h` | ✅ `core/prefs.rs` | 默认 `false / 980 / 720`；老 prefs.json 缺字段走 `Prefs::default()`，无需迁移 |
| strip 最右的切换按钮（`preview-dock-toggle`） | ✅ `preview/mod.rs` | 附着态 `AppWindow` +「在独立窗口打开」，独立态 `PanelRight` +「附着回主窗」；`.tooltip(...)` 用 `gpui_kit::component::tooltip::Tooltip` |
| 附属事件 | ✅ 单一 `BrowserPanelEvent::ToggleDockRequested` | 设计稿写的是 `DetachRequested`；同一套渲染代码服务两种形态，所以合成一个「请换形态」事件，由宿主按自己身份决定动作 |
| 标签快照 | ✅ `PanelSnapshot { tabs, active }` + `BrowserPanel::snapshot()` | 重建面板用；保留标签的类型 / 标题 / 地址与激活页，不保留历史、滚动、半截地址 |
| 独立窗口 | ✅ `preview/window.rs::PreviewWindow` | 根视图只有一个面板；`render` 里 `set_window_title("预览 — <当前标签>")` |
| 独立窗句柄与事件 | ✅ `DetachedPreview { view, window: AnyWindowHandle, _subscription }` | 存 `Entity` 而不是 `WindowHandle<PreviewWindow>`：`gpui_kit::open_window` 的窗口根视图是 `Root`，`downcast` 不到 `PreviewWindow` |
| 切换语义 | ✅ `App::detach_preview` / `flush_preview_dock` | 附着 → 独立：取快照 → 丢停靠面板（WebView 释放）→ `open_window` 建独立窗；独立 → 附着：事件回调里没有主窗 `Window`，所以记 `preview_dock_pending`，下次主窗 `render` 里重建 |
| 偏好写盘 | ✅ 切换即写 | 附着 → 独立写 `true`；独立 → 附着写 `false`；用户手动关独立窗保持 `true` |
| 独立窗尺寸记忆 | ✅ `Rc<Cell<(f32, f32)>>` | `on_window_should_close` 里读 `window.bounds()` 回填，宿主写回 prefs（有变化才写）；位置不记，按主窗居中弹，最小 `720×480` |
| 打开入口按偏好路由 | ✅ `open_browser_spec` | `preview_detached == true` 时走 `open_spec_detached`（已开独立窗就加标签，没开就新开一个） |
| 互斥 | ✅ | `browser` 与 `preview_window` 至多一个非空；`close_preview_state`（切工作区 / 退出开发者模式）两边一起关 |
| 主窗关掉才退出 | ✅ `main.rs` | 原来 `on_window_closed(|cx, _| cx.quit())` 关任何窗都退出；改成只认主窗的 `WindowId` |
| 界面文案 | ✅ `views/dev.rs` | 顶栏 pill：独立时说「浏览器独立窗口」；状态栏：`预览 · 独立窗口` / `预览 · 已停靠` / `预览 · 未启动` |

本轮**未做**（见第三节 3.3 与原「八、后续可做」）：

- 3.3 的「产物引用」chip 行（`preview/links.rs`、`views/chat.rs` 的 `render_artifact_links`）—— 消息里点文件名直接开预览；
- 独立窗位置记忆（多屏）、Vue 端同步。

**改动文件**

- `crates/desktop/src/core/prefs.rs`：`preview_detached` / `preview_window_w` / `preview_window_h` + 单测
- `crates/desktop/src/preview/mod.rs`：`PanelSnapshot`、`BrowserPanel::new_with / snapshot / active_title`、`BrowserPanelEvent::ToggleDockRequested`、strip 上的切换按钮与 tooltip
- `crates/desktop/src/preview/window.rs`（新）：`PreviewWindow`、`PreviewWindowEvent`、`DetachedPreview`
- `crates/desktop/src/app/state.rs`：`preview_window` / `preview_opening` / `preview_dock_pending` / `preview_window_size`
- `crates/desktop/src/app/preview.rs`：`detach_preview` / `flush_preview_dock` / `close_detached_preview` / `reap_detached_preview` / `on_preview_window_event` / `persist_preview_window_size`；`open_browser_spec` 按偏好路由；`preview_open` / `preview_detached_open`
- `crates/desktop/src/app/shell.rs`：`App::new` 初始化新字段；`render` 里收尾（`reap_detached_preview`、`flush_preview_dock`）；`Drop` 落盘尺寸
- `crates/desktop/src/main.rs`：只有主窗关闭才 `quit`
- `crates/desktop/src/views/dev.rs`：顶栏 pill 与状态栏的「独立窗口」文案

**验证**：`cargo check --offline` 无警告；`cargo test --offline` → 323 passed / 0 failed（含新增 `preview_placement_defaults_to_docked_and_roundtrips`）。手工验收项（release）：附着 → 独立 → 附着来回切两次，标签页与当前页不丢；关独立窗不退出应用、`preview_detached` 保持 true；切回附着后再点侧栏产物仍按停靠栏开。

## 十、实现情况（3.3 消息内产物引用 chip）

本轮把 3.3 补上：助手消息正文里提到的产物文件名，在正文正下方渲染成一行可点的
chip，点一下直接开预览。

| 设计稿条目 | 实现 | 说明 |
| --- | --- | --- |
| 识别规则（纯函数、不读目录） | ✅ `preview/links.rs` | `artifact_links(text, artifacts)`：给产物清单建「相对路径 / basename」两张小表，再线性扫正文的路径 token 查表；认绝对路径（按 `/` 逐个后缀查），句末句号 trim 掉，markdown 记号（`` ` `` `[]()` `*`）不算 token 内容 |
| 版号 / 类型助手 | ✅ `preview/links.rs` | `basename`、`is_preview_page`（`.html`/`.htm` 是主 chip）、`version_badge`（`-vN` → `vN`）、`content_key`（FNV-1a 64） |
| 渲染缓存 | ✅ `App::artifact_link_memo` + `App::artifact_links_for` | `RefCell<HashMap<u64, Vec<String>>>`，键 = 正文内容键，上限 `MEMO_CAP = 256`（超限整表清空）；`refresh_browser_lists` 与切工作区时清空。渲染里只读 `&App`，所以用 `RefCell` |
| chip 行布局 | ✅ `views/artifact_links.rs::render_artifact_links` | 一个以上才显示「产物」小标题；`h_flex + flex_wrap + gap(6)`；超出 8 个尾随「+N」；非 compact 时尾注与 chip 同行末尾 |
| 主 / 次 chip | ✅ | 主 chip（`.html`）：`BRAND_50` 底 + `BRAND` 描边 + `Eye` + `BRAND_600` 名称 + `ExternalLink`；次 chip（`.md` 等）：`SURFACE_SOFT` 底 + `LINE` 描边 + `FileText` + `INK_2` 名称 |
| 名称与截断 | ✅ | 只显示 basename，`max_w(240)` + `text_ellipsis()`；完整相对路径与操作提示进 tooltip |
| hover | ⚠️ 部分 | hover 只改底色与描边（`BRAND_50` / `BRAND_600`），**不**把次 chip 的图标与名称转成 `BRAND_600`（那需要每个 chip 一个具名 group，窄面板里收益不抵复杂度）；按下不做位移 |
| 点击语义 | ✅ | 单击按 `prefs.preview_detached` 打开；⌥ / Alt 点击反向打开一次而不改偏好（`open_browser_artifact_with(name, flip)` → `open_browser_spec_in(spec, detached)`） |
| 入口重构 | ✅ `app/preview.rs` | `open_browser_spec` 拆出 `open_browser_spec_in(spec, detached)`；`open_browser_artifact` 委托 `open_browser_artifact_with(name, false, …)`，侧栏「项目产物」行为不变 |
| 缺失态 | ⚠️ 改动 | 只在清单里真实存在的条目才会出 chip，所以「虚线灰 chip」这一态实际不可达，**没有**做；改为打开前校验一次清单并重扫：命中不到就 `dev_notice`「文件已不存在：<name>」/ "File no longer exists: <name>"（`open_browser_artifact_with`） |
| 聚焦环 / Tab 可达 | ❌ 未做 | chip 是普通 `div().id(...)` 可点元素，没有加 `track_focus` 与 `on_key_down`；键盘操作本轮没做，沿用鼠标 + tooltip |
| 流式正文不写 memo | ✅ 自然满足 | chip 行只在已完成的 `msg.text` 上调用，流式渲染走另一条分支（`live_body`），不进缓存 |
| 远程工作区 / 无工作区 | ✅ | `browser_artifacts` 为空（远程工作区清单本就是空）→ `artifact_links_for` 直接返回空 → 整行不出现 |

**与设计稿的差异（3.3）**

1. 文件落点：chip 行放在**新文件** `views/artifact_links.rs` 而不是 `views/chat.rs` 内（`views/chat.rs` 已 200k+ 字符，接近大文件上限；接入点只是一次调用）。
2. 没做「虚线灰 chip」缺失态（不可达）与键盘聚焦环（见上表）。
3. hover 只换底色与描边，不换文字颜色；尾注落在 chip 行末尾（窄宽度自动折到下一行），不是单独一行。
4. tooltip 是单行「`<相对路径> · <操作提示>`」，没有分两行显示。
5. 产物清单的扫描时机：设计稿写「清单没加载就返回空、不触发扫描」，照那样做的话启动后直接打开旧对话看不到 chip（清单原先只在点开侧栏「浏览器」页、或一轮结束写出新稿时才扫）。实现改为在 `switch_target`（启动与换项目都走它）里**推一个后台任务扫一次** `refresh_browser_lists`；渲染路径仍然不读目录。

另外，`app/workspace.rs` 的 `switch_target` 那一次延迟扫描也属于 3.3 的改动（见上一段第 5 条）。

## 十一、补丁：启动后打开旧对话看不到 chip（产物清单没扫）

上面第 5 条把「启动扫一次产物清单」挂在 `switch_target` 上，实际**本地工作区启动
不走它**：`App::new` 里 `startup_key` 不是 `ssh://` 时是直接构造 `ws` 状态的，
`switch_target` 只在恢复远程项目时才调。结果重启后清单一直空（`browser_lists_loaded
== false`），旧对话里的产物 chip 一个都出不来，要等用户点开侧栏「浏览器」页才会出现。

- `app/shell.rs`：`App::new` 末尾补一次后台扫描 —— 本地启动（没有 `switch_target`）
  时 `cx.spawn` 跑 `refresh_browser_lists`，和 `switch_target` 里那段同款；恢复远程
  项目时照旧由 `switch_target` 自己扫，不重复。
- `views/dev.rs::chat_page` / `views/workbench.rs::ai_panel`：渲染前兜底 —— 清单没扫过
  就先扫一次 `refresh_browser_lists`（与 `views/dev.rs::browser_panel` 同一写法），
  任何入口（含 `--snapshot` 场景）首次进对话页都能立刻拿到清单。
- `preview/links.rs`：新增 `matches_artifacts_sitting_at_the_artifacts_folder_root`
  单测，锁住「产物直接躺在 `~/.aiapp/artifacts/<slug>/` 下、消息里写绝对路径」这种
  实际布局。渲染路径仍然不读目录、不 `stat`。

**改动文件（3.3）**

- `crates/desktop/src/preview/links.rs`（新）：`artifact_links` / `lookup` / `basename` / `is_preview_page` / `version_badge` / `content_key` / `MAX_LINKS` / `MEMO_CAP` + 7 个单测
- `crates/desktop/src/preview/mod.rs`：`pub mod links;`
- `crates/desktop/src/app/state.rs`：`artifact_link_memo: RefCell<HashMap<u64, Vec<String>>>`
- `crates/desktop/src/app/shell.rs`：`App::new` 初始化 `artifact_link_memo`
- `crates/desktop/src/app/preview.rs`：`artifact_links_for`、`open_browser_spec_in`、`open_browser_artifact_with`（含存在性校验与 `dev_notice`）；`refresh_browser_lists` 清缓存
- `crates/desktop/src/app/workspace.rs`：`load_target` 切工作区清 `browser_artifacts` 时同步清缓存；`switch_target` 里推一个后台任务调 `refresh_browser_lists`（启动后旧对话也能显示 chip）
- `crates/desktop/src/views/artifact_links.rs`（新）：`render_artifact_links` / `artifact_chip` / `chip_hint`
- `crates/desktop/src/views/chat.rs`：助手正文下方接入 chip 行（正文 → 产物引用 → 复制按钮）
- `crates/desktop/src/views/mod.rs`：`pub mod artifact_links;`

**验证**：`cargo check --offline` 无错误无警告；`cargo test --offline preview::` → 17 passed（含新增 7 条 `preview::links::tests::*`）。全量 `cargo test --offline` 当时有一处**他人并发改动**造成的失败（`agent::tests::command_detail_is_the_command_on_one_line`，与本次改动无关），不计入本次验证结论。

**手工验收（release 版）**

- 助手消息里出现 `xxx-v1.html` / `xxx-v1.md`：正文下方出现 chip 行；只有 1 个时不显示「产物」小标题。
- 单击 `.html` chip：按当前偏好（附着 / 独立窗口）打开预览并激活对应标签；再点同一个 chip 不新开窗口。
- ⌥ / Alt 点击：反向打开一次，偏好不变（再看侧栏「项目产物」的打开行为仍是原偏好）。
- 删掉产物文件后点击旧消息里的 chip：弹 `dev_notice`「文件已不存在：…」并重扫清单（该 chip 随后消失）。
- 正文里写 `Cargo.toml`、`foo.html` 不产生 chip；远程工作区不出现 chip 行。

## 十二、补丁：输入框下方「产物」列表点了没反应（独立窗没被带到前台）

现象：预览偏好在独立窗口（`prefs.preview_detached == true`）时，点输入框下方状态面板
「产物」页里的一行，独立预览窗其实已经开着，但这次点击看起来毫无反应。

两个原因叠在一起：

1. `app/preview.rs::open_spec_detached` 复用已开的独立窗时只调了 `view.open_or_focus_tab`
   （往面板里开 / 激活标签），**没有把窗口带到前台**。独立窗压在主窗后面时，用户看不到
   任何变化，观感就是「点了没反应」。新建独立窗那条路（`detach_preview`）同理，缺一次
   显式的 `activate_window`。
2. `BrowserPanel::open_tab` 每次都 `push_tab`：同一个产物被反复点，标签条会攒下一排
   地址完全相同的页（设计稿写的是「已有面板就复用并激活对应标签」，实现漏了复用）。

**改动**

- `preview/mod.rs`：新增 `BrowserPanel::open_or_focus_tab` —— 按地址查已有标签，命中就
  只 `switch_tab` 激活它（已经停在那一页时也照样 `cx.notify()`，独立窗靠这次重绘请求
  被唤起），否则才 `open_tab`。配套纯函数 `reusable_tab_index(tabs, address)`：地址完全
  相同才复用，空白页（`TabSpec::blank()` 地址是空串）不参与复用。
- `preview/window.rs`：`PreviewWindow::open_tab` → `open_or_focus_tab`（转到面板的新方法）。
- `app/preview.rs`：
  - `open_browser_spec_in` 停靠分支与 `open_spec_detached` 复用分支都改走 `open_or_focus_tab`；
  - 复用已开的独立窗时在同一个 `cx.update_window` 里补一次 `window.activate_window()`；
  - `detach_preview` 新建独立窗成功后补一次 `activate_window`；
  - `PreviewWindowEvent::DockBack`（独立 → 附着）补 `focus_main_window`，避免附着完还只
    剩主角是空屏的主窗。
- 单测：`preview::tests::reopening_the_same_address_reuses_its_tab`（同地址复用、空白页
  不复用、地址不在列表、空标签条四种情形）。

**验证**：`cargo check --offline` 无错误无警告；`cargo test --offline` → 471 passed /
0 failed / 1 ignored。

**手工验收**

- 独立窗口偏好下，点输入框下方「产物」列表的一行（或消息里的产物 chip）：独立窗被带到
  前台并停在该产物那一页；再点同一行不新开标签、不新开窗口。
- 停靠偏好下重复点同一个产物：右侧停靠栏只激活那一个标签，不叠同名标签。
- 独立窗里点「附着回主窗」：主窗回到前台，预览停在右侧停靠栏的原标签页。
