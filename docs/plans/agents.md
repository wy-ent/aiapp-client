# 自定义智能体 + 外部 CLI 智能体

设置 → 智能体 里可以新建多个智能体档案，对话的输入框选择器行多一枚「智能体」chip
（可用的界面稿：`~/.aiapp/artifacts/<项目 slug>/自定义智能体-v1.html`）。

## 两种运行方式

| 运行方式 | 谁在干活 | 可改的字段 |
| --- | --- | --- |
| 内置模型（`AgentKind::Model`） | 客户端自己的 agent 循环（`agent/mod.rs`），换一份系统提示、一张工具白名单、默认模型 / 权限 / 技能 | `prompt`（追加在内置系统提示之后）、`tools` + `tools_explicit`（工具白名单）、`model_id` / `model_name`、`permission`、`skills` + `skills_explicit` |
| 外部 CLI（`AgentKind::Cli`） | 本机命令行智能体（Codex、Claude Code…），每条消息交给子进程执行 | `cli.program` / `cli.args` / `cli.workdir` / `cli.env` / `cli.timeout_secs` / `cli.remember_session`，`prompt` 是随消息发过去的「附加说明」 |

内置的「通用助手」永远存在（`app/agents.rs::builtin_agent`，不在 `prefs.agents` 里），
字段不可改、不做白名单、系统提示一个字都不变。

## 数据与持久化

* `Prefs::agents: Vec<AgentProfile>`（`core/prefs.rs`，落在 `~/.config/aiapp/prefs.json`）。
  老数据缺 `agents` 字段 = 一个自定义档案都没有。
* `Conversation::agent_id: Option<String>`（`chat/mod.rs`，落在 `chat_store.json`）；
  `None` / 空 = 内置通用助手；存的 id 已删掉时回落到内置助手（`effective_agent`）。
* 标识色是 `prefs::AGENT_HUES` 里的色值（沿用 `ui::theme` 的色板，走 `ui::c` 映射，
  明暗两套都跟主题走）。
* 外部 CLI 的环境变量（`cli.env`）是 `KEY=VALUE` 列表，只存在 `prefs.json` 里、
  只传给这个子进程；不写进系统提示。

## 对话里切换（`App::set_conversation_agent`）

* 把选中的 id 写进 `conv.agent_id`，按对话保存，切换对下一条消息生效（正在跑的那一轮
  用出发时捕获的档案）。
* 模型型档案的默认值一并应用到这条对话：`model_id` / `model_name`（配置还在时）、
  `permission`（设了才覆盖）、`skills`（`skills_explicit` 时替换对话的技能）。
* CLI 型档案不动模型相关的字段：上下文 / 模型由 CLI 自己管，输入框上方那行改成
  「上下文由 <名字> 自己管理」+「模型：由 <名字> 自己决定」。

## 提示词与工具

* `app/prompt.rs::agent_prompt_context`：模型型档案在系统提示里多一段
  `Active agent for this chat: <名字> — <简介>` + 自定义提示词 + 工具白名单提示
  （`tools_explicit` 且名单非空时）。CLI 型档案不进系统提示（不走模型循环）。
* `agent/mod.rs::filter_tools`：每一轮重建工具定义后按 `allowed_tools` 过滤，
  白名单外的工具模型看不到。
* 白名单从 `App::agent_allowed_tools(conversation_id)` 来，沿着
  `run_with_live_permission_scoped` / `continue_after_*_scoped` 的参数传下去
  （`None` / 空 = 默认工具集）。
* `context_estimate_key` 把 `conv.agent_id` 也算进去，换智能体会重算上下文估算。

## 外部 CLI 的执行（`agent/cli.rs`）

* `locate(program)`：带 `/` 的直接看文件，否则扫 `PATH`；`detect(program)` 再跑一次
  `--version`（最多等 3 秒）取版本。
* `split_args(args)`：shell 风格的最小子集（单 / 双引号与反斜杠转义）。
* 参数里写 `{prompt}` 时替换成消息正文，否则把正文从 stdin 传进去。
* 工作目录：档案的 `cli.workdir`（展开 `~`）优先，留空用工作区根目录；远程工作区
  没有本地目录，只有显式填了工作目录才能跑。
* 输出：stdout / stderr 各一条读线程按行送回；stdout 的每一行作为
  `Progress::ToolOutput` 流式显示，最终 stdout（裁剪后）就是这条回复的正文。
* 失败：退出码非 0 时把 stderr 的尾巴（最多 2000 字）附在正文后面；超时
  （`timeout_secs`，默认 600 秒）由客户端杀掉子进程并说明；取消返回
  `api::REQUEST_CANCELLED`（和模型请求同一个约定）。
* `cli.remember_session`：把这条对话最近几轮记录（每条最多 1200 字，最多 8 条）附在
  当前请求前面一起发过去，CLI 不用重开会话也能接上上下文。

## 设置页（`views/agents.rs` + `app/agents.rs`）

* 开发者设置页 `SETTINGS_AGENTS = 10`、AI 页的设置 `NormalSettingsTab::Agents`，
  两个入口渲染同一个 `agents_page`。
* 左边列表：内置 / 自定义 / 外部 CLI 三组；外部 CLI 行按 `cli::locate` 实时标
  「已安装 / 未检测到」。
* 右边编辑器：文字字段在输入框里（名称 / 简介 / 系统提示 / 可执行文件 / 参数 /
  工作目录 / 环境变量 / 超时），其余（类型、标识色、模型、工具、权限、技能、多轮会话）
  直接改 `settings_agent_draft`；「保存」时才读输入框、写 `prefs` 并落盘。
* 新建 / 复制是草稿（还没进 `prefs`，`settings_agent_new = true`）；「删除」会把
  指向这个档案的对话全部回落成内置的通用助手（`ChatStore::drop_agent`）。

## 边界 / 回滚

* 老 `prefs.json` / `chat_store.json` 没有新字段：`serde(default)` 直接按「没有自定义
  档案、没选智能体」读，行为与改动前一致（内置通用助手的系统提示与工具集不变，
  有单测守着）。
* 外部 CLI 智能体只支持本地工作区；远程工作区里选了它、又没填工作目录时，那一轮
  直接给出说明文字而不是报错重试。
* 删掉档案后对话记录不动，只是 `agent_id` 清空；把 `prefs.agents` 清空即可整体回滚。
