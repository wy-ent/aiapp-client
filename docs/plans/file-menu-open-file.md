# 文件菜单与打开文件（菜单栏 + 拖到图标打开）

状态：已实现（界面稿：`~/.aiapp/artifacts/<项目>/aiapp-client/文件菜单与打开文件-v1.html`，
需求稿同目录 `文件菜单与打开文件-v1.md`）

## 背景

桌面端原来没有菜单栏，也没有「从应用外面把文件送进来」的入口：文件只能在代码页的文件树里
点开。需求是两份：把文件拖到图标上能打开、菜单栏里「文件 → 打开」能打开（Windows 也要能用）。

## 做了什么

### 菜单栏（`app/menu.rs`）

- 菜单模型一份：`文件 / 编辑 / 视图 / 窗口 / 帮助` 各一个 `Menu`（`MenuKind::build`），
  应用菜单 `aiapp`（关于 / 设置… / 退出）。
  - 文件：`打开文件…`、`打开文件夹…`、`最近打开 ▸`（当前没有时给一行灰掉的提示）、`保存`、`关闭标签页`。
  - 编辑：撤销 / 重做 / 剪切 / 复制 / 粘贴 / 全选，走 `MenuItem::os_action`（系统的编辑动作，输入框照常生效）。
  - 视图：`外观 ▸`（跟随系统 / 浅色 / 深色 / 深蓝色 / 护眼绿，当前项打勾）。
  - 窗口：最小化 / 缩放；帮助：关于 aiapp。
- **macOS**：`build_menus` 的结果推给系统菜单栏（`cx.set_menus`）。`menus_dirty` 置上后，渲染里
  `App::sync_menu_bar` 拍一份 `MenuSnapshot` 再排一轮推菜单（`sync_menu_bar` 要 `&mut gpui::App`，
  渲染里只有 `Context<App>`，所以用 `cx.spawn` + `AsyncApp::update` 推到下一轮）。
- **Windows / Linux**：没有系统菜单栏，`views/menu_bar.rs` 在窗口最上面画一条 26px 的菜单行
  （文件 / 视图 / 帮助），点开的是 `gpui_kit::component::native_menu::NativeMenu`
  （`NativeMenu::from(menu)`，Windows 是 Win32 菜单，Linux 走 GPUI 兜底绘制）。
- 菜单项的 action 都挂在根视图（`app/shell.rs::render`）的 `on_action` 上；
  快捷键在 `app/menu.rs::init_menu_key_bindings` 绑：macOS `cmd-o / cmd-shift-o / cmd-s / cmd-w / cmd-,`，
  其它平台 `ctrl-` 版本（用具体修饰键写死：`KeyBinding::new` 的 `Keystroke::parse` 不认 `secondary-`，会 panic）。

### 打开文件（`app/files.rs`）

四条路汇到 `App::open_path`：

1. 菜单「文件 → 打开文件… / 打开文件夹…」（`cx.prompt_for_paths`）。
2. 把文件拖到 Dock 图标（macOS `application:openURLs:` → `App::on_open_urls` → 解 file URL → 入队）。
3. 把文件拖到 exe / 快捷方式（Windows）、命令行给路径：`LaunchOptions::open_paths`（argv 位置参数）。
4. 把文件直接拖进窗口：根视图上的 `on_drop::<ExternalPaths>`（三个平台都可用）。
5. 菜单「最近打开」。

`open_path`：

- 目录 → `switch_workspace` 把该目录切成当前工作区（同「打开工作目录」）。
- 工作区**内**的文件 → 按相对路径走现有 `open_file`（文件树 / Git 状态对得上）。
- 工作区**外**的文件 → `OpenTab { external: true }`，`rel` 存绝对路径；读写走
  `workspace::read_external_file / write_external_file`（只认绝对路径，大小 / 二进制检查与工作区内同口径）。
- 打开后界面落在代码页 IDE（`enter_code_ide`：从别页过来走 `set_mode(Developer)`，`dev_tab = Workbench`，
  `activity = Code`，`code_view = Ide`）。
- 标签显示：外部标签只有文件名 + `外部` 小标；状态栏左侧多一段「外部文件 / 完整路径」。
- 出错（文件不存在 / 太大 / 二进制 / 远程项目里开本地文件）→ 提示写 `dev_notice` 与 `normal_notice`
  （用户可能还在 AI 页，两边都看得见），不切界面、不进「最近打开」。

### 数据

- `Prefs.recent_files: Vec<String>`（`#[serde(default)]`，老配置缺字段 = 空列表）：
  新的在前、去重、上限 `MAX_RECENT_FILES = 8`；记账走 `prefs::note_recent_file`，变了才落盘，
  并置 `menus_dirty`。
- `LaunchOptions.open_paths: Vec<PathBuf>`：argv 里不以 `-` 开头的位置参数（`args[0]` 是程序名，跳过）。

### 打包（macOS）

`scripts/package-macos.sh` 把 `target/release/aiapp-desktop` 组装成 `aiapp.app`：
`Info.plist` 声明 `CFBundleDocumentTypes`（`public.text` / `public.data` / `public.folder`）。
**没有 `.app` 包时 Dock 图标拖放不会生效**（LaunchServices 不知道裸二进制能接收文件），
但菜单栏、`on_drop`（拖进窗口）、命令行打开都照常可用。

## 改了哪些文件

| 文件 | 改动 |
| --- | --- |
| `core/prefs.rs` | `recent_files` + `note_recent_file` + `MAX_RECENT_FILES`；`LaunchOptions.open_paths`；单测 |
| `workspace/mod.rs` | `read_external_file` / `write_external_file`（抽出 `read_text_at` / `write_text_at`）；单测 |
| `app/state.rs` | `OpenTab.external` + `OpenTab::label` + `file_name_of`；`App.menus_dirty` |
| `app/files.rs` | 新增：打开路径 / 文件 / 文件夹、最近打开、挂起队列、`file_url_to_path` |
| `app/menu.rs` | 新增：菜单动作与快捷键、`MenuSnapshot`、`build_menus`、`sync_menu_bar`、设置 / 关于入口 |
| `views/menu_bar.rs` | 新增（非 macOS）：窗口内菜单行 + `NativeMenu` 弹出 |
| `app/shell.rs` | 渲染里消费打开队列、推菜单、挂 action / `on_drop`、Windows 菜单行包装 |
| `app/workspace.rs` | `save_active_tab` 支持外部标签；后台刷新跳过外部标签 |
| `views/workbench.rs` | 标签显示 `OpenTab::label()` + 「外部」小标 |
| `views/dev.rs` | 状态栏「外部文件 / 完整路径」一段 |
| `app/settings.rs` | 语言 / 外观变化时置 `menus_dirty` |
| `main.rs` | 注册菜单快捷键、`Application::on_open_urls`、启动参数入队 |
| `scripts/package-macos.sh` | 新增：组装 `aiapp.app`（Info.plist 文档类型） |
| `views/mod.rs`、`app/mod.rs` | 挂上新模块 |
| `snapshot.rs` | 无头截图场景的 `LaunchOptions` 构造补新字段 `open_paths` |

## 与界面稿的差异

- 界面稿里「最近打开」是 macOS 式子菜单；Windows / Linux 的窗口内菜单行走 `NativeMenu`
  （同样是子菜单，`NativeMenu::from(menu)` 直接用同一份 `Menu`），没有另画一套。
- 界面稿没画「把文件拖进窗口」：实现里顺手加了（`on_drop`，三个平台都能用），
  行为与拖到图标一致（文件 → 标签，文件夹 → 切工作区）。
- 编辑器标签上「外部」小标与状态栏路径段按界面稿实现，文案中英两版。

## 边界

- 一次拖进来最多连续开 `MAX_DROP_OPEN = 6` 个路径。
- 同一个文件重复打开：激活已有标签（按路径比较）。
- 远程工作区下打开工作区外的本地文件：给提示，不打开。
- Windows 拖到图标 = 第二个进程（没有做单实例转发），行为与「用 aiapp 打开」一致。

## 验证

- 单测：`LaunchOptions.open_paths` 解析、`recent_files` 去重 / 截断 / 缺字段兼容、
  外部文件读写与 `safe_join` 的边界、`file_url_to_path`（含中文与 Windows 盘符）、
  `workspace_rel`、菜单结构（文件菜单 / 最近打开 / 外观勾选 / 空列表提示 / 六列顺序）、
  快捷键串能解析。
- 编译：`cd crates/desktop && cargo check --offline --all-targets`、`cargo test --offline`（492 通过）。
  非 macOS 分支（`views/menu_bar.rs` 与渲染里的菜单行）临时把 `cfg` 打开在 macOS 上类型检查过。
- 目视确认：macOS 菜单栏六列、`⌘O` 弹面板、拖进窗口打开、`.app` 包拖 Dock 图标；
  Windows 窗口顶部菜单行「文件 / 视图 / 帮助」、拖文件到 exe 上打开。
