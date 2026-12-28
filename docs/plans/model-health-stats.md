# 模型健康统计（选模型列表 · 悬浮模型详情）— 设计稿 v2

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端：`model/health.rs`、
> `model/api.rs`、`views/chat.rs`）。
> 界面稿：`/Users/peng/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/model-health-stats-v2.html`
> （单文件、无外链、明暗两套、中文 / English、正常态、选中态）。
> v1（`model-health-stats-v1.html`）：同一份统计挂在「对话统计」面板里、全部对话合计。
> v2 把统计**按模型拆开**并搬到选模型列表，统计面板里那块已移除。
> 状态：**v2 已实现**（v1 的实现记录保留在文末「九、v1 的历史」）。

## 一、背景

模型健康（今天 / 本周 / 本月 × 超时 / 失败 / 限流）v1 是「全部对话合计」挂在对话统计
面板里：看得到总量，看不出**是哪个模型**在超时 / 被限流，也没法在换模型之前比较几个
模型。v2 把它拆到每个模型头上，挂到**选模型列表**（输入框上方的大模型下拉）里：

- 列表每行（每个模型）行尾一个健康点 —— 一屏就能同时看到多个模型的健康情况；
- 鼠标悬在那个模型名上，弹出「模型详情」卡，卡里是这个模型自己的 3×3 明细。

## 二、目标 / 非目标

**目标**

- 选模型列表每个模型行尾一个健康点：今天没有异常是一颗绿点；有异常按最严重的那类
  上色并带上今天的次数（失败 → 红，超时 / 限流 → 琥珀）。
- 悬浮模型名弹出「模型详情」卡：模型名 + 配置 / 上下文 / 思考强度 + 这个模型的模型
  健康（三列今天 / 本周 / 本月 × 三行超时 / 失败 / 限流，零值弱化）+ 顶部状态胶囊
  （`今日 N 次异常` / `今日正常`）+ 底部一行提示（`当前对话正在用` / `点一下切换到 X`）。
- 记账**按「配置 id + 模型名」**分开：同一份配置下开多个模型、或同一个模型名挂在不同
  配置（不同地址 / Key）上，各算各的。
- 数据仍按本地日期记账到 `~/.config/aiapp/model_health.json`，重启后仍在；跨天 / 跨周 /
  跨月不需要定时清零（三个窗口都是同一份按天记录的求和）。
- 失败路径上只更新内存 + 标脏，落盘由后台线程去抖完成；渲染每帧每个模型最多一次
  上锁求和，不读文件。

**非目标**

- 不做「成功率 / 请求总数」这类比率。
- 不按对话拆分（对话换了模型只影响后面几次请求记到谁头上；同一模型的数据是全对话合计）。
- 不改设置页的「请求限流」闸门（`model/rate_limit.rs`）；不把它记录的冷却事件算进来。
- 不改 Vue（PC / Web）端：那端没有这个下拉。

## 三、错误归类与记账点

一次失败的模型请求只记一类，按 **限流 > 超时 > 失败** 判定（`health::classify_error`）：

| 类别 | 判定 | 记到哪一列 |
| --- | --- | --- |
| 限流 | `api::is_rate_limit_error`（429 / `rate limit` / `TPM:` / 配额字样） | 限流 |
| 超时 | 文本含 `请求超时` / `timed out` / `timeout` / `http 504` / `status 504` | 超时 |
| 失败 | 其余失败（4xx、5xx、连接失败、空响应、解析失败……） | 失败 |
| — | 用户主动取消（`api::REQUEST_CANCELLED`） | 不记 |

记账点在 `model/api.rs` 的失败分支（每个实际发出的模型请求一拍一记，自动重试的每次
尝试各记一次）：`chat_completion_cancellable`、`stream_attempt`、`chat_completion_stream`。
都走一个本地小函数 `note_health(config, text)` → `health::note_error(&config.id,
&config.model, text)`：`config.model` 是这条对话实际发出去的模型名（
`model_config_for_conversation` 已经把它换成选中的那个）。

**记不到模型头上就不记**：`config.id` 为空（临时拼的配置）或 `config.model` 为空（还没
填模型名）时 `record` 直接跳过——这类失败产生不了任何模型的桶，也不会留下空记录。

连通性测试（`test_connection`）与列模型（`fetch_models`）不记。

## 四、数据结构与持久化

```json
{ "models": { "<配置 id>": { "hunyuan-turbo": {
    "20772": { "timeout": 1, "failure": 0, "rate_limit": 2 } } } } }
```

- 两层 key：配置 id → 模型名 → 天序号 → 当天三类次数。模型名里可能带 `/`（如
  `meta-llama/Llama-3`），所以不用分隔符拼成一个字符串当 key。
- 天序号是**本地日期**的 Unix 天序号（1970-01-01 = 0）；`local_day_number` 在 macOS /
  Linux 走 `libc::localtime_r`，其他平台退回 UTC。日期换算用 Hinnant 的
  `days_from_civil` / `civil_from_days`（`health.rs` 内，纯整数）。
- 三个窗口：今天 = `today`；本周一 = `today - weekday_monday_first(today)`（周一为一周
  起点）；本月 1 号 = `days_from_civil(年, 月, 1)`。`periods_in(days, today)` 从
  `min(month_start, week_start)` 扫到 `today`（≤ 38 条）——本周前几天可能落在上个月。
- **规模上限**：`KEEP_DAYS = 62`，`record`（只裁当前模型）与 `prune`（载入时全裁）都裁掉
  更早的日期；裁空了的模型整条丢掉，裁空的配置那一层也丢掉 → 已经删掉 / 不再用的模型
  不会一直留在文件里。
- **写盘**：`store()` 惰性初始化；`record` 只更新内存 + 标脏 + 确保后台线程在
  （`model-health-save`，进程内只起一个）；线程每 2 秒查一次脏标记，有改动就整体快照后
  `write_atomic_with` 原子替换。
- **从 v1 迁移**：v1 文件是 `{ "days": {...} }`（所有模型合计），那些次数分不到具体模型
  头上。载入时识别到这种格式就把原文件备份成 `model_health.json.v1.bak` 再从空记录开始
  （不硬塞给某个模型，避免数字是假的）。解析不了的文件仍备份成 `.corrupt.bak`。
- **离屏快照**（`prefs::is_ephemeral()`）：既不读也不写。
- 向后兼容：`HealthData` / `DayCounts` 都带 `#[serde(default)]`，缺字段照读。

## 五、界面

选模型列表（`views/chat.rs::render_tray` 的 `ChatTray::Model` 分支，宽 280 / 320px，
列表自身 `max_h(220)` 滚动）：

1. **行尾健康点** `model_health_badge(&periods.today)`：6px 圆点，今天全 0 为 `GREEN`；
   否则按最严重的一类上色——有 `failure` 用 `RED`，只有 `timeout` / `rate_limit` 用
   `AMBER`；异常数 > 0 时圆点右边跟今天的总次数（10px 半粗，`RED_INK` / `AMBER_INK`）。
   位置在模型名与选中勾（`Check`）之间。
2. **悬浮模型名 → 「模型详情」卡**（`model_detail_card`，`.tooltip(...)` +
   `Tooltip::element`，挂在模型名那个 div 上，256px 宽、8px 内边距、工具层渲染不受列表
   滚动裁剪）：
   - `Cpu` 图标 + 「模型详情」11px 半粗；
   - 模型名 12.5px 半粗；
   - 一行 10px `INK_3`：`配置名 · 上下文 128K · 思考 中`；
   - `LINE_SOFT` 分隔线；
   - `Activity` 图标 + 「模型健康」10.5px 半粗 + 右侧状态胶囊（`今日正常`
     `GREEN_50/GREEN_INK`；有异常 `AMBER_50/AMBER_INK`「今日 N 次异常」）；
   - 3×3 小表（`health_grid`）：列头今天 / 本周 / 本月右对齐，标签列 62px，三行
     `超时`（`AMBER` 点）/ `失败`（`RED`）/ `限流`（`VIOLET`），非零 10px 半粗 `INK_2`、
     零 10px `INK_4`；
   - 9.5px `INK_4` 提示行：当前在用的模型写「当前对话正在用」，其余写「点一下切换到 X」。
3. 对话统计面板里 v1 那块「模型健康」整块删掉（连分隔线），面板回到 v1 之前的四块内容。

文案全部走 `ui::i18n::tr` / `trf!`（中英两版）。沿用现有 token，不新增 hex。

## 六、性能

- 列表每行每帧一次 `health::snapshot(config_id, model)`：一次上锁 + 该模型 ≤ 38 条记录
  求和，`HealthPeriods` 是 9 个 u64 的 Copy；托盘关着就不算。
- 悬浮卡的内容在 `.tooltip(...)` 里现搭，参数是按值传的快照（`HealthPeriods` 是 Copy），
  卡片打开期间不再上锁、不再读文件。
- 失败路径（可能在后台模型线程上）只做「上锁 + 加一 + 标脏」，文件 IO 全在去抖线程。
- 常驻状态上限：模型数 × 62 条记录；裁空的模型会被扔掉；写盘线程常驻但只在脏时干活。

## 七、实现结果（v2）

改动文件：

- `crates/desktop/src/model/health.rs`：`HealthData { models: 配置 id → 模型名 → 天 → 次数 }`、
  `days_for(config_id, model)`、`record` / `prune` 改为按模型裁剪（裁空的模型与配置层丢掉）、
  `periods_in(&Days, today)` 接收单个模型的按天记录、`note_error(config_id, model, text)`、
  `snapshot(config_id, model)`；`parse_stored` 识别 v1 的 `{ "days": ... }` 合计格式 → 备份
  `model_health.json.v1.bak` 后从空记录开始。单测 11 个。
- `crates/desktop/src/model/api.rs`：新增 `note_health(config, text)`；8 处失败分支改调它。
- `crates/desktop/src/views/chat.rs`：删掉 `render_health_section` 与统计面板里的挂载；
  新增 `health_grid` / `model_health_badge` / `model_detail_card`；`health_row` 标签列 70 → 62px；
  模型行加健康点，模型名 div 加 `.id(("tray-model-name", index))` + `.tooltip(...)`。

与界面稿的差异：

- 稿里悬浮卡画在托盘左边带箭头；实际用的是 gpui 的 `.tooltip(...)`，位置由框架自动
  摆放（不会溢出窗口），也没有小箭头。
- 稿里胶囊在有异常时是琥珀色；实现里「今日有失败」也用琥珀色（与稿一致），没再细分红色。
- 稿里第 4 个画面画了「长模型名被省略」，实现沿用列表原有的省略规则（`overflow_hidden`
  + `whitespace_nowrap`），未额外改动。

## 八、验证

- `cargo check --offline` 通过。
- `cargo test --offline model::health`：11 passed（含按模型 / 按配置分开计数、空 id / 空模型名
  不记、裁剪裁空模型、跨月边界、v1 合计格式识别）。
- `cargo test --offline model::api`：14 passed。
- UI 改动按仓库红线只做编译检查，由用户启动 app 后打开模型下拉、悬停模型名目视确认。

## 九、v1 的历史（对话统计面板内 · 全部对话合计）

v1 把同一份统计挂在「对话统计」面板底部、按全部对话合计：`model_health.json` 是
`{ "days": {...} }`；`note_error(text)` 不带模型；面板里是 `render_health_section()`。
v1 的界面稿仍在 `model-health-stats-v1.html`，实现记录已由本文 v2 取代——v2 只改了
「统计的维度」和「挂的位置」，错误归类、三窗口求和、去抖落盘、离屏快照不写入这些口径
都没变。

