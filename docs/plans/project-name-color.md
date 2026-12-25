# 侧栏项目名称配色（自动区分配色 + 自定义颜色）实现记录

> 范围：`aiapp-client/crates/desktop/src/{chat/mod.rs, ui/theme.rs, app/{state,shell,project}.rs,
> views/dev.rs}`
> 状态：已实现
> 界面稿：无（在已有 ⋮ 菜单里加一段色板与一个输入框，属小改动，按仓库口径不出界面稿）

## 背景

侧栏聊天列表按项目分组，每个分组的表头项目名都用同一个颜色（`INK` / `INK_2`）。项目一多
（总项目 + 好几个子项目）就分不清哪一组对话属于哪个项目，只能去读名字。

## 目标

1. 侧栏每个项目分组表头的**项目名称**都带上自己的颜色，几个项目一眼就能分开。
2. 没设过颜色的项目**自动配色**：按项目 key（工作目录路径 / `ssh://…`）散列到调色板里的
   一个颜色 —— 看起来是随机的，但同一个项目每次启动都是同一个颜色。
3. 颜色**可以自定义**：项目 ⋮ 菜单里有一段「项目名称颜色」，一排色点任选，还可以填
   任意 `#RRGGBB`；改完可以点「自动」退回自动配色。
4. 深色主题下不会因为颜色太深而看不清（自定义颜色可能是随手挑的深蓝）。

## 非目标

- 不改项目图标、胶囊、计数等其他颜色（表头里只有项目名的文字颜色换了）。
- 不支持渐变 / 透明度 / 主题色引用，只存一个 `0xRRGGBB`。
- 不改对话页页头副标题里的项目名（那是一整串拼好的文本，不拆）。
- 不改搜索结果行的项目名（同上，拼在 `项目 · N 处` 一串里）。

## 数据与持久化

`chat/mod.rs` 的 `Project` 新增一个字段（`#[serde(default)]`，老 `chat_store.json` 读进来
是 `None`，不需要迁移）：

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `color` | `Option<u32>` | 侧栏项目名称的颜色（`0xRRGGBB`）。`None` = 自动配色 |

`chat/mod.rs` 新增：

- `PROJECT_COLORS: &[u32]`：调色板 8 色（蓝 / 紫 / 粉 / 红 / 琥珀 / 黄绿 / 绿 / 青），色相
  彼此拉开，浅色与深色背景都看得清。
- `auto_project_color(key) -> u32`：FNV-1a 散列项目 key 取调色板下标。
- `parse_hex_color(text) -> Option<u32>`：认 `#RRGGBB` / `RRGGBB`（`#` 可省、两侧空白忽略），
  其他写法返回 `None`。
- `format_hex_color(hex) -> String`：`#RRGGBB`，回填输入框用。
- `Project::color_hex() -> u32`：用户设了就用它，否则 `auto_project_color(self.path)`。
- `ChatStore::set_project_color(path, color) -> bool`：设 / 清自定义颜色，项目不存在返回 `false`。

写盘走已有的 `mark_chat_dirty` 去抖后后台快照，没有新增同步写盘路径。

`ui/theme.rs` 新增 `project_ink(hex) -> Hsla`：浅色下原样画；深色下按 sRGB 近似亮度算，
亮度低于 150 的颜色朝白色混合到 150，保证名字在深色背景上看得清。**不走 `theme::color` 的
token 表** —— 项目颜色是数据不是 token，不该被 token 表的深色等价表改写。

## 界面与交互

- 侧栏分组表头（顶层项目与子项目一样）：项目名的文字颜色 = `theme::project_ink(color)`。
  当前项目的标识仍是名字右侧的蓝点与品牌色文件夹图标，不靠名字的颜色。
- 项目 ⋮ 菜单里新增一段「项目名称颜色」，放在「查看产物」与「删除项目」之间：
  - 标题行：左边 10.5px 灰字「项目名称颜色」，右边小字「自动」；自定义过颜色时「自动」是
    品牌色、可点，点一下清掉自定义色。
  - 色点：8 个 16px 圆点一排，当前用的那个（含自动配出来的那个）套一圈 `INK` 描边，
    其余套 `LINE` 描边、hover 变 `INK_3`。
  - 「自定义颜色…」一行（调色板图标 + 文案）：点开变成 `#RRGGBB` 输入框 + 「应用」按钮，
    回车等同应用；写法不合法时在下面用红字提示，颜色不变、输入框不收起。
  - 改完色点的菜单**不收起**，能连着试几个颜色；收起菜单或切到别的项目菜单时自定义输入
    框那段一并收起（`toggle_project_menu`）。
- 切色后侧栏立刻重绘（`cx.notify()`），不用重开 app。

## 边界与回滚点

- 项目已被删掉还在改色：`set_project_color` 返回 `false`，直接返回，不提示、不写盘。
- 自定义颜色的项目后来删了：`color` 字段随项目一起没了，没有额外清理。
- 两次启动同一项目：颜色相同（散列不是随机数）；用户改过色则永远以 `color` 为准。
- 回滚点：`Project::color` 带 `#[serde(default)]`，去掉字段后老数据仍能读；`project_ink`
  只在 `views/dev.rs` 一处用到，退回 `ui::tb(name, 12., if active {INK} else {INK_2}, …)` 即可。

## 验证方式

- 纯逻辑单测（不启动窗口）：`chat/mod.rs` 的 `a_project_without_a_color_falls_back_to_a_stable_auto_color`、
  `a_custom_project_color_wins_over_the_auto_one`、
  `project_colors_round_trip_through_json_and_parse_from_user_text`。
- 编译检查：`cargo check --offline`；界面部分按仓库红线不做无头渲染验证，由用户启动后目视确认。
- 全量单测：`cargo test --offline`。
