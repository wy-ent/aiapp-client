# 项目里的子项目（多仓库工作区下单独开聊某个仓库）实现记录

> 范围：`aiapp-client/crates/desktop/src/{chat/mod.rs, app/{state,shell,project,workspace}.rs,
> views/dev.rs, workspace/git.rs}`
> 状态：已实现
> 界面稿：`~/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/project-subproject-v1.html`

## 背景

开发者模式里一个「项目」就是一个工作目录。多仓库工作区（根目录本身不是 git 仓库，下面有
`aiapp-client/`、`aiapp-lib/`、`aiapp-os/` 这样的多个仓库）打开后只有一个项目条目，
对话的 cwd 是整个工作区根，想只改其中一个仓库时没有「在总项目下开一个子项目」的入口。

## 目标

1. 多仓库工作区的总项目下可以打开它的某个仓库作为**子项目**，子项目有自己的项目 key
   （仓库路径），对话、终端、Git、产物、项目记忆 / 团队 / 权限全部按子项目走。
2. 侧栏聊天列表仍按项目分组展示：子项目缩进列在总项目分组的对话下面，
   折叠总项目时子项目一起收起；子项目自己可以再折叠 / 展开。
3. 总项目 ⋮ 菜单与分组末尾新增「打开子项目…」入口，弹窗列出工作区里扫到的仓库。
4. 子项目的 ⋮ 菜单把「删除项目」换成「关闭子项目」：只收起侧栏入口，对话留在总项目下，
   在「打开子项目」里再打开即恢复。

## 非目标

- 不做子项目里再套子项目（子项目自己就是一个仓库，它的子文件夹属于它）。
- 不改会话的存储归属：子项目的对话仍存在子项目（仓库路径）名下，只是侧栏按总项目分组展示。
- ~~远程项目（`ssh://`）不提供子项目入口~~ —— 已支持，见下方「远程项目的子项目」一节。
- 不动普通模式（`views/normal.rs` 没有项目列表）。

## 数据与持久化

`chat/mod.rs` 的 `Project` 新增两个字段（`#[serde(default)]`，老 `chat_store.json` 读进来是
`None` / `false`，不需要迁移）：

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `parent` | `Option<String>` | 挂在哪个总项目下（总项目的 `path`）。`None` = 顶层项目 |
| `closed` | `bool` | 关掉的子项目：数据都在，只在侧栏与搜索里隐藏 |

`ChatStore` 新增：

- `sidebar_projects() -> Vec<&Project>`：顶层项目（`parent` 为空，或父项目已经不在了 ——
  孤儿按顶层显示，不能从侧栏消失）。
- `sub_projects(parent) -> Vec<&Project>`：挂在 `parent` 下的子项目，跳过 `closed`。
- `attach_sub_project(parent, child) -> bool`：挂上去 / 重开（`closed` 置回 `false`）；
  拒绝自己挂自己、拒绝成环、两边必须都存在。
- `close_sub_project(child) -> bool`：只置 `closed = true`。
- `parent_name_of(path) -> Option<&str>`：对话页页头面包屑用。

已有方法的调整：

- `remove_project(path)`：删总项目连带删掉 `parent == path` 的子项目（否则子项目成孤儿），
  换默认 `active_conversation` 时跳过已关闭的子项目。
- `search_conversations`：跳过 `closed` 的子项目（侧栏里看不到的对话，搜索结果也不能带过去）。

`Project` 新增 `is_sub_project()` / `is_closed_sub_project()` 两个小判定。

## 界面与交互

1. **侧栏**（`views/dev.rs`）
   - `ProjectSnapshot` 增加 `collapsed` / `menu_open` / `active` / `subs` / `unopened_repos`，
     快照改由 `project_snapshot(project, &SidebarState, subs, unopened)` 生成。
   - 循环体的表头与对话行抽成 `project_group_header(project, nested, index, cx)` 与
     `project_conversation_rows(project, nested, …)`，`nested = true` 时：
     表头 `ml(20px)`、名字后多一个「子项目」胶囊、图标换成 `GitBranch`、不放拉群按钮
     （在 ⋮ 菜单里）；对话行 `ml(26px)`；「暂无对话」「更多 N 条」多缩进 20px。
   - 总项目分组末尾：`unopened_repo_count > 0` 时出 `open_subproject_row`（「打开子项目」）。
   - 子项目在总项目折叠时一起隐藏。
2. **⋮ 菜单**（`project_menu_card(path, nested, unopened_repos, cx)`）
   - 总项目：「打开子项目…」排在「拉群协作」下面（右侧小字是还能打开的仓库数），
     其余保持原样。
   - 子项目：「删除项目」换成「关闭子项目」（`theme::INK_2`，不标红 —— 不删任何东西）。
   - `project_menu_row` 增加 `hint: Option<String>` 参数。
3. **弹窗**（`subproject_dialog`，宽 `540px`，与「打开工作目录」弹窗同款）
   - 列出 `discover_repos` 扫到的仓库：图标 + 相对路径 + 「分支 · N 条对话」；
     已打开的标「已打开」（`brand50 / brand600` 胶囊），其余是「打开」主按钮。
   - 底部：「打开其他目录…」（打开原有的打开工作目录弹窗，目录会被提回顶层项目）+「取消」。
4. **对话页页头**（`chat_page`）
   - 子项目对话：标题旁加「子项目」胶囊；副标题里的项目名写成 `总项目 › 子项目`
     （单聊 / 群聊 / 普通对话三种副标题都用这个 `project_label`，普通对话后面仍跟仓库路径）。
   - 侧栏搜索结果行的项目名同样写成 `总项目 › 子项目`。

## App 侧动作（`app/project.rs`）

- `refresh_repo_candidates()`：扫一遍顶层本地项目的 `discover_repos`（去掉 `rel` 为空的根
  仓库），路径在缓存里规范化一次。调用点：`App::new`、`switch_target`（切 / 开项目）、
  `delete_project`。**侧栏每帧只读缓存**（`unopened_repo_count` 只做字符串比较），不读盘。
- `unopened_repo_count(parent)`：缓存里还没挂成「打开的子项目」的仓库数。
- `open_subproject_dialog(parent)` / `close_subproject_dialog()`：弹窗开 / 关（打开时现扫一次，
  顺带取每个仓库的分支名 `git::branch_name`）。
- `open_subproject(path)`：`ensure_project` 落地 → `attach_sub_project` 挂到总项目下 →
  展开总项目 → `switch_to_project_key` 切过去（复用现有的切项目链路，cwd / 终端 / Git / 产物
  全部跟着走）→ 设 `dev_notice`。
- `close_sub_project(path)`：标记关闭 → 清折叠 / 展开状态、关掉它的项目详情页 →
  若关的正是当前项目就切回总项目 → 设 `dev_notice`。
- `delete_project(path)`：连带子项目一起清（折叠状态、项目详情页、当前项目改选）。

`app/workspace.rs` 的 `switch_workspace`（明确的「打开工作目录」）会把该目录**提回顶层项目**：
清掉 `parent` 与 `closed`，免得开了子项目之后再单独打开同一目录时它还在侧栏里隐身。

`workspace/git.rs` 新增 `branch_name(repo) -> String`（`rev-parse --abbrev-ref HEAD`，
detached 时退回短 hash，读不到就是空串），只在弹窗打开时对每个仓库调一次。

## 与界面稿的差异

- 界面稿里折叠的总项目表头有「子项目 2」胶囊：实现里没加这个胶囊（避免表头在 288px 宽的
  侧栏里放 5 个胶囊挤掉项目名），折叠后子项目一并不显示，展开即见。
- 弹窗底部原稿是「浏览其他目录…」：实现文案改成「打开其他目录…」，行为是关掉弹窗并打开原有
  的「打开工作目录」弹窗（新目录作为顶层项目打开）。
- 子项目关闭后对话不再显示在侧栏里（保留在 `chat_store.json`，在「打开子项目」里能看到
  仓库后面还挂着「N 条对话」，再打开即恢复），没有把对话挪进总项目的列表。

## 验证

- `cargo check --offline`（`crates/desktop`）通过。
- `cargo test --offline` 全绿（426 passed）。
- 新增单测（远程支持）：`remote/ssh.rs` 的
  `parse_repo_branches_keeps_branches_and_drops_noise`、
  `remote_repo_branch_command_reports_repo_and_branch_in_one_pass`（`sh -c` 实跑命令，
  有 git 时连带验分支名）；`chat/mod.rs` 的
  `a_remote_sub_project_nests_only_under_a_project_on_the_same_host`；
  `app/tests.rs` 的 `remote_sub_project_keys_round_trip_through_host_and_dir`。
- 新增单测（`chat/mod.rs` tests）：`a_sub_project_nests_under_its_parent_project`、
  `removing_a_parent_project_takes_its_sub_projects_along`、
  `a_sub_project_without_its_parent_shows_up_as_a_top_level_project`、
  `search_skips_closed_sub_projects`。
- UI 改动按仓库红线只做编译检查，未做无头渲染验证。

## 远程项目的子项目（后续补充）

远程项目（`ssh://<host>/<dir>`）同样可以打开子项目：远程主机上的多仓库工作区，
把某个仓库挂在总项目下单独开聊。入口、侧栏嵌套、页头面包屑、关闭子项目全部与本地
一致，差别只在「仓库从哪儿扫」「子项目的 key 怎么写」。

### 数据

- 子项目的 key 是 `ssh://<host>/<总目录>/<rel>`（`app::remote_subproject_key`，
  与 `RemoteTarget::project_key` 同一个写法）；项目条目带 `RemoteProjectRef`
  （主机名 + 远端子目录），切换时由 `target_for_project_key` 还原连接。
- `app/remote.rs` 新增 `split_remote_project_key`：`ssh://<host>/<dir>` 拆回主机名与
  远端目录，`~/…` 目录**原样保留**（`parse_remote_project_key` 只认绝对路径，`~` 目录
  要退回 chat store 里的项目条目；子项目 key 靠它拆回 `dir`）。
- `chat::attach_sub_project` 增加一条约束：**子项目只能挂在同一台机器上的总项目下**
  （`chat::remote_host_of(parent) == remote_host_of(child)`），跨主机、本地与远程混挂
  都挂不上。
- `chat_store.json` 不加字段，老数据不用迁移。

### 动作

- `refresh_repo_candidates(cx)`：本地项目照旧现扫；远程顶层项目**推后台线程**跑
  `ssh::list_remote_repos`，扫完填进 `repo_candidates`（`repo_candidates_scanning`
  记着正在扫的 key，切项目不重复连；结果回来时项目已被删 / 已不是顶层就作废）。
  扫不到（连不上 / 里面没有仓库）也是空列表，侧栏不出「打开子项目」入口，别的照常。
- `open_subproject_dialog`：远程总项目不再现扫 —— 弹窗先出「扫描中」，后台跑一次
  `ssh::list_remote_repos_with_branches`（仓库 + 分支一次往返），回来再填候选；
  失败把原因放进 `subproject_error` 显示在列表区；`subproject_scan_seq` 保证弹窗关了 /
  换总项目后回来的旧结果作废。
- `open_subproject`：远程总项目下的仓库走 `ensure_remote_project`（按 key 拆回主机名 +
  远端子目录，主机名必须和总项目一致）再 `attach_sub_project`，其余流程与本地一致。
- 「打开远程工作目录」显式打开的目录同样**提回顶层项目**（`switch_remote_workspace`
  与 `open_dir_and_close` 的 `ssh://` 分支清掉 `parent` / `closed`），与本地
  `switch_workspace` 同一条规则。
- `delete_project`：删掉正开着「打开子项目」弹窗的总项目时，弹窗跟着关掉。

### SSH 层

- `ssh::remote_repo_branch_command(dir)` / `parse_repo_branches` /
  `list_remote_repos_with_branches`：一个 SSH 往返同时拿到「仓库相对路径 + 当前分支」
  （远端本机对每个仓库跑一次 `git rev-parse`，detached HEAD 退回短 hash，读不到分支
  就是空串）。仓库发现规则、排序（浅的在前、套在别的仓库里的不单列）与
  `remote_repo_command` / `parse_repo_paths` 共用 `order_repo_rels`。

### 界面

- 「打开子项目」弹窗：远程总项目副标题写明远程主机名；列表区三态（扫描中 / 扫描失败
  的红色原因 / 没有可打开的仓库）。
- 侧栏：远程子项目用地球图标 + 「子项目」胶囊（`远程` 胶囊仍只在顶层项目上）；
  折叠、计数、⋮ 菜单、关闭子项目与本地子项目一致。

### 与界面稿的差异

- 这次没有另出界面稿：弹窗与侧栏都是已有界面，改动是同一套界面上补「扫描中 /
  扫描失败 / 远程主机」三处文案与状态，属于小改动。

## 回滚点

- `chat/mod.rs`：`Project::{parent, closed}` 两个字段与 `ChatStore` 的子项目方法。
- `app/project.rs`：「子项目」小节（`refresh_repo_candidates` 到 `close_sub_project`）。
- `views/dev.rs`：`ProjectSnapshot` / `SidebarState` / `project_snapshot`、三个侧栏渲染函数、
  `project_menu_card` / `project_menu_row` 的 `hint`、`subproject_dialog` 与它在 `render` 里
  的挂载、对话页页头的 `project_label` / 子项目胶囊。
- 老数据不需要回滚：不写 `parent` 的项目就是顶层项目。
- 远程支持的回滚点：`remote/ssh.rs` 的 `REPO_LINE` / `remote_repo_branch_command` /
  `parse_repo_branches` / `list_remote_repos_with_branches`；`chat::remote_host_of` 与
  `attach_sub_project` 的主机校验；`app/remote.rs` 的 `split_remote_project_key`；
  `app/project.rs` 的 `remote_subproject_key` / `spawn_remote_repo_scan` 与子项目小节；
  `app/workspace.rs` 的 `switch_remote_workspace` / `open_dir_and_close` 提回顶层；
  `app/state.rs` 的 `subproject_loading` / `subproject_error` / `subproject_scan_seq` /
  `repo_candidates_scanning`；`views/dev.rs` 的 `subproject_dialog` 参数与三态。
