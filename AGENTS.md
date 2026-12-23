# Project Agents.md Guide

> **Read first**: For the full project overview, see [README.md](./README.md) (any AI collaborator should start there).
>
> **重启后先读**：`docs/plans/pending-chat-streaming.md`（跨会话记忆 / 未完成的待办）。

This is a [MoonBit](https://docs.moonbitlang.com) project.

You can browse and install extra skills here:
<https://github.com/moonbitlang/skills>

## 跨会话记忆（待办交接）

每次开始工作前先看 `docs/plans/pending-chat-streaming.md`，里面记录了：

- 已完成的模块（不要再动）：`model_api.rs`、`agent.rs`、`chat.rs`、`chat_live.rs`、`git.rs`、`views/dev.rs`；
- 未完成的待办：`crates/desktop/src/app.rs` 与 `crates/desktop/src/views/chat.rs` 的流式对话补丁
  （补丁正文在 `docs/plans/chat-streaming-patch.md`）；
- 恢复步骤：先跑 `python3 scripts/split-large-rs.py`，再逐个读片段打补丁。
- **验证红线**：UI 改动只做编译检查，**不做无头渲染 / 像素级验证**；**release 构建只构建不跑测试**
  （用户用的就是这个仓库的 `target/release/aiapp-desktop`，详见下方「验证方式」）。

### 大文件规则（重要）

`read_file` 单次最多返回约 **32k 字符**，但已支持按行分段读取：超过上限时返回
`[read_file] path：第 a-b 行 / 共 N 行` 的头尾信息，并在末尾给出下一次调用参数
（`{"path":"...","start_line":b+1}`，可选 `end_line`）；按提示翻页即可读全。

修改大文件优先用 `edit_file`（参数 `path` / `old_text` / `new_text` / 可选 `replace_all`）
做精确局部替换。`old_text` 必须与文件内容逐字符一致（含空白与换行），默认要求唯一匹配；
需要替换多处时传 `"replace_all": true`。

`write_file` 有防截断保护：若现有文件超过 32k 字符、新内容更短、且本轮尚未完整读过该文件，
写入会被拒绝并提示改用分段读取或 `edit_file`。因此不要用截断的读结果去整文件覆盖大文件。

`scripts/split-large-rs.py`（`--check` / `--max 26000` / `PATH...`）仍作为可选的拆分整理工具保留：
它把大 `.rs` 拆成 `<stem>_parts/<stem>_N.rs` 并用 `include!` 包装原文件，原文件备份为 `*.rs.bak`。
新写 `.rs` 仍建议控制在 30k 字符以内。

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

桌面端 AI 代理内置 `run_command`（`crates/desktop/src/command_tools.rs`），参数为
`{"command": "..."}` 与可选 `timeout_secs`（默认 300，上限 300）。命令在 workspace 根目录以
非交互 shell 运行（stdin 关闭），用于运行构建、测试、lint 等验证命令（如
`cargo build --offline`、`cargo test --offline`）。权限门控：`ReadOnly` 权限以及 `Ask`/`Plan`
对话模式下工具不可用；`Ask`/`AutoEdit` 权限每次执行前请求确认；`FullAccess` 自动执行。
命令在独立进程组中启动，超时（最长 5 分钟）或取消会杀掉整个进程组（含 `cargo` 派生的
`rustc` 等子进程），读取输出的等待也有上限，因此命令结束后代理一定会拿到结果并继续下一步；
输出超过约 24k 字符时保留头尾并标注截断。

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
