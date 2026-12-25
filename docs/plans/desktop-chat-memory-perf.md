# 桌面端对话页内存与卡顿优化方案

> 状态：**已实施**（2026-12-23 诊断；P0-1 / P0-2 / P0-4 / P0-5 / P1-1 / P1-2 / P1-3 / P2-1 已落地，
> P0-3 正文虚拟化按原计划留二期；**第二轮实测优化见文末「## 7. 第二轮」**；
> **第三轮「每轮任务结束卡一下」见「## 9. 第三轮」**）
> **还没做的事全部登记在文末「## 8. 待办清单」**（T1~T8，按收益排序；200MB 目标的缺口在 T1 / T3）
> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端 AI 对话页）
> 验证命令（在 `aiapp-client/crates/desktop` 下）：`cargo test --offline`、`cargo build --offline`
> 相关文档：`docs/plans/desktop-context-management.md`、`docs/plans/chat-streaming-patch.md`

## 实施摘要（2026-12-23）

| 项 | 状态 | 落地要点 |
| --- | --- | --- |
| P0-1 折叠面板默认收起 | ✅ | 只有 `ToolKind::Command` + 深度思考默认展开（见下） |
| P0-2 单条消息只渲染最近 K 轮 | ✅ | `VISIBLE_ROUNDS = 8` + `earlier_rounds_bar` 折叠条 |
| P0-3 正文虚拟化 | ⏳ 二期 | 未做，见该节「二期」说明；已登记为 **T1**（第 8 节） |
| P0-4 面板文本零拷贝 | ✅ | `render_thinking_panel` 改收 `&str`，只在 `if open` 内建 `SharedString` |
| P0-5 markdown 块级缓存 | ✅ | `BLOCK_CACHE`（1024），`Block: Clone` |
| P1-1 store 保存去抖 + 后台写 | ✅ | `mark_chat_dirty` 500ms 去抖 + 后台快照写 + 紧凑 JSON 流式写 |
| P1-2 流式 tick 去克隆 | ✅ | `Arc<LiveOutput>` + `LiveView`（带打字机偏移）+ `rounds: Arc<Vec<..>>` |
| P1-3 降 tick 频率 | ✅ | `REVEAL_TICK_MS` 16→33，`SPIN_TICK_MS` 50→100 |
| P2-1 清理 chat_live 累积状态 | ✅ | `panels`/`panel_scroll` 加容量上限 + 删死代码 |
| P2-2 上下文估算 memo | ✅ | 未改动，注意别回退 |

改动文件：`src/chat_live.rs`、`src/views/chat.rs`、`src/app.rs`、`src/md.rs`、`src/chat.rs`、`src/prefs.rs`、`src/views/dev.rs`。
`cargo test --offline` 170 passed（原 171，删掉 1 个死代码测试）；`cargo build --offline` 通过。

**尚未实测**：第 5 节的 RSS / footprint / CPU 指标需要在真实构建的 release 版上用
`vmmap` / `heap` / `sample` 复测（本次只做了编译 + 单测验证）。

## 0. 一句话结论

内存 500MB 和滑动卡顿**不是同一件事的两个表象，而是同一个根因**：
对话页每帧把整条对话（含 950 个工具面板、1052 个思考面板，**全部默认展开**）重新构建成元素树并
排版 —— 既烧 CPU（单核 98%），又让 GPUI 的每帧渲染缓冲和文本排版缓存按「最大一帧」的容量
长期常驻（那 78MB / 16MB / 33×1MB 的大块分配），RSS 就停在 500MB 下不来。
叠加第二个根因：流式期间每 2~3 秒在主线程把整个 13.4MB 的 store 重新 pretty 序列化 + 原子写。

---

## 1. 实测数据（2026-12-23 14:41，release 版 PID 73207，已跑 8 分 40 秒）

进程当时正在跑一个工具调用很多的回合（`chat_store.json` 在被持续写入）。

| 指标 | 值 | 复现命令 |
| --- | --- | --- |
| RSS | 596 MB | `ps -o rss,pcpu -p PID` |
| Physical footprint | 495 MB（峰值 **700 MB**） | `vmmap -summary PID \| head -20` |
| CPU | **98%**（主线程一直在 DisplayLink 里出帧） | `sample PID 3 -file /tmp/s.txt` |
| Malloc resident | 354 MB / 377k 个分配 | `vmmap -summary PID` |
| Malloc 单次大块 | **77.8MB×1、16MB×1、5MB×2、1MB×33** | `heap PID \| head -20` |
| leaks | 31602 处 / 28.9MB（含一个 16MB ROOT LEAK） | `leaks PID` |
| IOSurface（GPU 纹理） | 87 MB | `vmmap -summary PID` |

内存曲线：`vmmap` 连测 6 次（间隔 2 秒）footprint 恒为 495.3MB —— **只涨不落**，
这就是「跑完几轮对话后一直占着 500MB」的现象。

### 1.1 数据规模（`~/.config/aiapp/chat_store.json`，13.4 MB）

- 3 个项目 / 26 个对话 / 380 条消息
- **5333 个 round**、**5693 次工具调用**、2459 条 patch
- 文本量：reasoning **6.24 MB**、tool preview **1.74 MB**、正文 0.51 MB
- 最热的对话：**950 个工具面板 + 1052 个思考面板**
- 当前活跃对话：362 个工具面板 + 519 个思考面板（每帧要排版约 0.28 MB 文本）

### 1.2 保存频率

流式期间 `~/.config/aiapp/chat_store.json` 每 2~3 秒被整体重写一次：

```
for i in $(seq 1 20); do stat -f "%Sm" -t "%H:%M:%S" ~/.config/aiapp/chat_store.json; sleep 0.5; done | uniq -c
   4 14:42:50
   7 14:42:54
   3 14:42:57
```

每次 = 13.4MB 结构体 → `serde_json::to_string_pretty`（约 13~26MB 瞬时 String）→ 原子写，
**全部发生在 UI 线程**。

---

## 2. 根因分析

### 根因 A（主因）：对话页零虚拟化 + 所有折叠面板默认全展开

`views/chat.rs::render_messages`（`views/chat.rs:155`）每帧遍历 `conv.messages` 的全部消息，
每条 AI 消息遍历全部 `rounds`，每个 round 渲染：

- 思考面板：`views/chat.rs:385` → `chat_live::render_thinking_panel(key, round.reasoning.clone(), false, PANEL_DEFAULT_OPEN, cx)`
  - `PANEL_DEFAULT_OPEN = true`（`chat_live.rs:236`）→ **默认展开**
  - 展开时把整段 reasoning 交给 `SelectableText`（`chat_live.rs:575`），全部排版
- 工具面板：`views/chat.rs:433` → `chat_live::render_tool_panels` → `render_tool_panel`
  - `tool_panel_default_open()` 对**所有 kind 返回 true**（`chat_live.rs:242`）→ **默认展开**
  - 展开时把整段 `trace.preview` 交给 `SelectableText`（`chat_live.rs:812`），全部排版

对话页的滚动容器是普通 `overflow_y_scroll` div（`views/chat.rs:248`），
**没有任何裁剪/虚拟化** —— 950 个工具面板 + 1052 个思考面板全部进元素树、全部 layout、全部
shape 成 glyph。

后果链：

1. **CPU**：每帧 shape 约 0.28~1.4 MB 文本（30 万~140 万个 glyph），60fps 下就是
   20~90 MB/s 的文本排版。实测主线程 98%，`sample` 里 1242/1553 个采样落在 DisplayLink 出帧路径里。
2. **内存常驻**：GPUI 的 `Scene`（`gpui-0.3.0/src/scene.rs:53`）里
   `monochrome_sprites: Vec<MonochromeSprite>`、`quads: Vec<Quad>`、`paint_operations: Vec<PaintOperation>`
   是**跨帧复用、只 `clear()` 不 `shrink`** 的。某一帧发射了 70 万个 sprite，这个 Vec 的容量就
   永久停在 78MB 级别 —— 对应 `heap` 里那个 **77.8MB 单次分配**。
   `LineLayoutCache`（`gpui-0.3.0/src/text_system/line_layout.rs:669`）同时持有
   `previous_frame` + `current_frame` 两份 `WrappedLineLayout`（每个都带 `SharedString` 文本副本
   和全部 glyph 位置），对应 16MB 和那 33 个 1MB 块。
   > 说明：release 二进制被 strip，`sample` 的地址翻不出符号，上述归因是从结构体和分配尺寸推断的；
   > 实现后用第 5 节的验收命令复核即可确认。
3. **每帧的文字拷贝**：`round.reasoning.clone()`（`views/chat.rs:387`）→ 传给
   `render_thinking_panel(text: String)` → 再 `text.clone()` 给 `SelectableText::new`（`chat_live.rs:575`）
   → `SharedString::from(String)` 再分配一次。**每帧 3 份**。工具 preview 同样
   （`chat_live.rs:745` clone + `chat_live.rs:812` `to_string()`）。
4. **markdown 块级解析每帧重做**：`md.rs:395` `parse_blocks(text)` 每帧执行；行内解析已有
   `INLINE_CACHE`（2048 条），块级没有。
5. **每帧几百个 `ScrollHandle` 条目**：`chat_live.rs:442 panel_scroll_handle` 的 map 以
   `think-scroll-{conv}:m{i}:r{j}:think` 为 key，**跨对话永不清理**，5333+5693 个面板就是上万条。

### 根因 B：store 保存 O(全部数据) 且在主线程

`chat.rs:1862 save_store_to`：

```rust
let text = serde_json::to_string_pretty(store)?;   // 13.4MB 结构体 → 13~26MB 瞬时 String
crate::prefs::write_atomic(path, &text)            // 同步写盘 + rename
```

调用点 60+ 处，其中 `app.rs:2579` / `app.rs:2591` 就在**流式 16ms tick 循环里**
（计划更新 / 模式切换各存一次）。这解释了 2~3 秒一次的整库重写，以及主线程的卡顿毛刺
（输入框打字卡、滚动掉帧）。

### 根因 C：流式 tick 每 16ms 克隆整个 LiveTurn + 深比较

`app.rs:2520` 每 16ms 一轮；`app.rs:2526` `Some(guard.clone())` 克隆整份 `LiveTurn`
（含当前回合已累积的全部 reasoning/content/traces，最大可到 MB 级），
然后 `app.rs:2595` `this.chat_live.get(&cid) != Some(&output)` 再做一次**深比较**（`PartialEq`）。
revision 门控只挡得住「没新数据」的 tick，流式期间每个 tick 都有增量，等于全速克隆。

---

## 3. 优化清单（按收益/成本排序）

### P0-1　折叠面板默认收起（1 行改动，收益最大）　✅ 已实施

**文件**：`crates/desktop/src/chat_live.rs`

**最终策略（按用户决定）**：深度思考 + 命令执行展开，其余工具调用一律收起。

```rust
// chat_live.rs:236 —— 深度思考面板保持展开
pub const PANEL_DEFAULT_OPEN: bool = true;

// chat_live.rs:245 —— 只有命令执行展开
pub fn tool_panel_default_open(kind: crate::chat::ToolKind) -> bool {
    matches!(kind, crate::chat::ToolKind::Command)
}
```

折叠 / 展开的 kind 对照：

| 面板 | kind | 默认 |
| --- | --- | --- |
| 深度思考（含流式当前轮） | `render_thinking_panel` × 3 处调用 | 展开 |
| 命令执行 | `ToolKind::Command` | 展开 |
| 读取 / 列表 / 编辑 / 写入 / 计划 / 其他 | `Read` `List` `Edit` `Write` `Plan` `Other` | 收起 |
| 工具调用轨迹里的确认行 | `ToolKind::Confirm` | 收起（真正的确认卡片走 `views/chat.rs:1252` 的 `render_requirement_confirmation`，不受影响） |

- 折叠时 `render_thinking_panel` / `render_tool_panel` 已经只渲染 header（`if open { ... }`），
  不会 shape 正文，无需额外改动。
- **预期**：活跃对话每帧排版文本从 0.28 MB 降到约 5 KB（只剩正文 markdown 和 header），
  最热对话从 1.4 MB 降到约 10 KB。CPU 与 Scene 缓冲容量同步下降一个数量级。
- **已改的测试**：`chat_live.rs` 的 `tool_panels_default_by_kind` 重写为「Command 展开、
  其余收起；Command 首次点击收起、Read 首次点击展开」，覆盖全部 8 个 `ToolKind`。
  `panel_uses_default_until_toggled` 因 `PANEL_DEFAULT_OPEN` 仍为 `true` 无需改动。
- 这是行为变更，需在 PR 说明里写清「深度思考与命令执行默认展开，其余工具调用默认折叠、点击展开」。

### P0-2　单条消息内部：只展开最近 K 轮　✅ 已实施

**文件**：`crates/desktop/src/views/chat.rs`（`render_messages` 里 `for (round_index, round) in msg.rounds.iter().enumerate()`）

一条 AI 消息可能有几百个 round（最热对话 1052 轮分在 25 条消息里）。改成：

```rust
const VISIBLE_ROUNDS: usize = 8;                 // 只渲染最后 8 轮
let skip = msg.rounds.len().saturating_sub(VISIBLE_ROUNDS);
if skip > 0 {
    // 一行可点的「更早的 N 轮」折叠条，点击后把该消息的展开标记写进 chat_live 的 panels map
    body = body.child(earlier_rounds_bar(&conv_id, index, skip, cx));
}
for (round_index, round) in msg.rounds.iter().enumerate().skip(skip) { ... }
```

- 展开状态复用现有的 `chat_live::panel_open_with_default(&format!("rounds:{conv_id}:m{index}"), false)`，
  不用新增状态结构。
- 与 P0-1 叠加后，一帧里最多只有 8 轮 × (折叠 header + 展开的面板)。

**实施记录（2026-12-23）**：按上面的方案落地，`views/chat.rs` 新增 `const VISIBLE_ROUNDS: usize = 8`
和 `earlier_rounds_bar(key, hidden, open, cx)`（折叠时显示「更早的 N 轮 / 展开」，展开后显示「收起」，
点击走 `toggle_panel_with_default(key, false)`）。`skipped == 0` 的常见情况不做 `format!` 也不查
`panels`，避免每帧为每条消息白做一次字符串分配。展开后 `first_round = 0`，整条时间线重新渲染。

### P0-3　正文虚拟化（治本）　⏳ 二期（未做）

**文件**：`crates/desktop/src/views/chat.rs`

gpui-component 自带现成的虚拟化消息滚动组件（`gpui_kit::component::message_scroller`，
本 crate 已在用 `gpui_kit::component`）：

- `MessageScrollerState`：`new(item_count, cx)`、`splice(..)`、`append(n, cx)`、`reset(n, cx)`、
  `scroll_to_end(cx)`、`is_scrolled_up()`、`is_following_tail()`、`remeasure_items(range, cx)`
- `MessageScroller::new(id, state, |index, window, cx| -> AnyElement)`
  - 内部就是 GPUI 的 `list(...)`（可变行高虚拟列表，只渲染可视区 + 400px overdraw）
  - 自带尾部跟随、跳到底部按钮、滚动条，正好替掉现在 `sync_auto_scroll` 那套手写逻辑

改造要点：

1. `App` 新增 `pub chat_scroller: Entity<MessageScrollerState>`（在 `App::new` 里 `cx.new(...)`），
   切换对话 / 消息条数变化时 `reset` 或 `splice`。
2. `render_messages` 里把 `v_flex().overflow_y_scroll().track_scroll(&scroll)` 换成
   `MessageScroller::new("chat-page-messages", scroller.clone(), move |index, _w, cx| { ... })`，
   行渲染函数只负责**一条消息**（把现在 for 循环里的 body 抽成 `fn render_message(app, index, compact, cx)`）。
   - **实现注意**：行渲染闭包的签名是 `FnMut(usize, &mut Window, &mut gpui::App) -> E`，
     拿不到 `&mut Context<App>`。用 `WeakEntity<App>`（`cx.weak_entity()`）在闭包里
     `entity.update(cx, |app, cx| render_message(app, index, compact, window, cx))` 即可：
     `RenderOnce::render` 发生在 `window.draw` 阶段，根 view 的 render 已经返回、借用已释放。
     若遇到借用冲突，退路是行内只读 `WeakEntity::read(cx)` 的 `&App` 快照，点击用
     `window.defer(cx, ...)` 转发到下一帧。
3. 删除 `chat_live::sync_auto_scroll` / `scroll_handle` 的手写贴底逻辑（`chat_live.rs:306-330`），
   改用 `is_following_tail` + `scroll_to_end`。
4. 行高变化（展开面板、流式文本增长）时调 `remeasure_items(index..index+1, cx)`。
5. quick-jump rail（`user_positions`）改成用 `MessageScrollerState::scroll_to_item`。

- **预期**：元素树从数万级降到约 20 条消息级别；每帧排版量只和「可视区高度」有关，与对话长度脱钩。
- **风险**：滚动位置/贴底/查找高亮/跳转栏行为都要回归一遍；如果工期紧，**先做 P0-1 + P0-2 + P0-4
  就能拿到 90% 的收益**，P0-3 可以二期。

**二期说明（2026-12-23）**：本次未做。P0-1/P0-2/P0-4/P0-5 已经把「每帧要排版的文本量」
从与对话总长度成正比降到与「可视区 + 最近 8 轮」成正比，先拿到主要收益；虚拟化会动到
滚动贴底、quick-jump rail、对话内查找三处行为，留作独立一轮并单独回归。
（第二轮复测后确认：GPUI 侧那 90MB 的累积容量只能靠虚拟化压下去，已登记为**第 8 节的 T1**，
是剩余待办里的最高优先级。）

### P0-4　折叠面板不再克隆文本、不再重建 SharedString　✅ 已实施

**文件**：`crates/desktop/src/chat_live.rs`、`views/chat.rs`

- `render_thinking_panel(key: String, text: String, ...)` → 参数改 `text: SharedString`
  （`chat_live.rs:487`）。调用点 `views/chat.rs:387` 的 `round.reasoning.clone()` 改成
  `SharedString::from(round.reasoning.clone())` 仍然是一次拷贝 —— 更好的做法是在
  `AgentRound` 里存 `SharedString`（`chat.rs:523`），渲染时 `.clone()` 只加引用计数。
- `render_tool_panel`（`chat_live.rs:635`）：`chat_live.rs:745` 的 `trace.preview.clone()` 和
  `chat_live.rs:812` 的 `preview.to_string()` 合成一次 —— 直接传 `&trace.preview` 给
  `SelectableText::new(id, SharedString::from(preview))`，去掉中间那份 String。
- 面板 key 的 `format!("{conv_id}:m{index}:r{round_index}:think")` 等每帧都在分配新 String，
  可以接受（小），但 `render_tool_panels` 里的 `format!("{prefix}:{index}")` 可复用。

**实施记录（2026-12-23）**：比原方案再省一步 —— 不是把 `round.reasoning.clone()` 提前包成
`SharedString`，而是让 `render_thinking_panel(key, text: &str, ..)` 直接收借用，只有在
`if open { .. }` 分支里才 `SharedString::from(text)` 建一份；折叠面板对正文零成本（连一次
引用计数都不用动）。`copy_chip` 也改成收 `SharedString`，点击时才 `to_string()`。
`render_tool_panel` 的 `trace.preview.clone()` + `preview.to_string()` 合并成一次
`SharedString::from(trace.preview.as_str())`，`tool_preview_body` 直接收 `&SharedString`，
`SelectableText::new(body_id, preview.clone())` 只是引用计数 +1。

### P0-5　markdown 块级解析缓存　✅ 已实施

**文件**：`crates/desktop/src/md.rs`

`render_markdown` 里 `let blocks = parse_blocks(text);`（`md.rs:395`）每帧重解析。
照 `INLINE_CACHE`（`md.rs:340-350`）的样子加一个 `BLOCK_CACHE: ParseCache<Vec<Block>>`，
key 用 `cache_key(text)`（已有），容量 1024。`Block` 需要 `Clone`（现在应该已是）。

**实施记录（2026-12-23）**：`md.rs` 新增 `BLOCK_CACHE: ParseCache<Vec<Block>>`（容量 1024，
key 复用现有 `cache_key(text)` = `(hash, len)`），`render_markdown` 改走 `blocks_cached(text)`；
`Block` 补 `Clone`。块级与行内缓存互不影响（行内仍是 2048）。

### P1-1　store 保存去抖 + 后台线程 + 紧凑 JSON　✅ 已实施

**文件**：`crates/desktop/src/chat.rs`、`app.rs`

1. `save_store_to` 改用 `serde_json::to_string`（紧凑）→ 体积从 13.4MB 降到约 8MB，
   省掉 pretty 的缩进和换行；或直接 `serde_json::to_writer(BufWriter::new(file), store)`，
   完全不产生中间 String（最省）。
2. `App` 加 `chat_save_pending: bool` + 一个 500ms 去抖定时器：`mark_chat_dirty(cx)` 代替
   60 多处 `let _ = chat::save_store(&self.chat);`；定时器到点后 `cx.background_spawn`
   把 `serde_json` 序列化 + 写盘挪到后台线程（需要 `ChatStore: Clone` 或 `Arc` 快照；
   也可以只把 `&self.chat` 的序列化放后台，用 `Arc<ChatStore>` 双缓冲）。
3. **流式期间禁止保存**：删掉 `app.rs:2579` / `app.rs:2591` 两处 tick 循环里的 `save_store`
   （计划/模式变化只改内存，回合结束 `finish_agent_turn` 里统一存一次）。
4. 保存失败时保留 dirty 标记，下次再试。

- **预期**：消除流式期间每 2~3 秒的 13~26MB 瞬时分配和主线程写盘阻塞。

**实施记录（2026-12-23）**：

1. `chat.rs::save_store_to` 改为 `prefs::write_atomic_with` + `File` + `BufWriter` +
   `serde_json::to_writer`：**紧凑 JSON、流式写盘、不产生中间 String**（原 `to_string_pretty`
   要 13~26MB 瞬时 String）。`prefs.rs` 因此新增 `write_atomic_with`，`write_atomic` 复用它。
2. `App` 新增 `chat_save_dirty` / `chat_save_timer_active` + `mark_chat_dirty(cx)`：
   只置脏标记并 arm 一个 `CHAT_SAVE_DEBOUNCE_MS = 500` 的定时器（同一时刻只有一个）；
   定时器到点调 `flush_chat_save(cx)`，`self.chat.clone()` 快照后在 `cx.background_spawn`
   里序列化 + 写盘。写失败时把 `chat_save_dirty` 置回 true，下次变更重试。
3. 40 处 `let _ = chat::save_store(&self.chat)` / `&this.chat` / `&app.chat` 全部换成
   `mark_chat_dirty(cx)`；其中 `clear_active_conversation_unread`、
   `record_confirmation_answer`、`apply_remote_title` 三个方法原本没有 `cx`，已补
   `cx: &mut Context<Self>` 参数（调用点都有 `cx`）。
4. 流式 tick 循环里的两处 `save_store`（mode / plan 变化）**直接删掉**，回合结束
   `finish_agent_turn` 里统一 `mark_chat_dirty`。
5. `impl Drop for App`：若退出时仍有脏标记，同步 `chat::save_store` 落盘，覆盖 500ms 去抖窗口。

> 遗留：快照克隆 `self.chat.clone()` 仍在 UI 线程（一次 ~10-30ms，只在去抖到点时发生一次，
> 不再是流式期间每 2~3 秒一次）。若要彻底挪走，需要 `Arc<ChatStore>`，改动面大，未做。

### P1-2　流式 tick 不再整份克隆 + 深比较　✅ 已实施

**文件**：`crates/desktop/src/app.rs`

- `LiveOutput` 的 `rounds: Vec<AgentRound>` 在流式期间只增不改；每 tick 克隆它纯属浪费。
  改成 `Arc<LiveOutput>`：`live_slot: Arc<Mutex<Arc<LiveTurn>>>`，tick 只 `Arc::clone`
  （引用计数 +1），`chat_live: HashMap<String, Arc<LiveOutput>>`。
- `app.rs:2595` 的 `!= Some(&output)` 深比较改成比较 `revision`（`LiveTurn.revision` 已有），
  相等就跳过 insert + notify。
- 打字机 `LiveReveal::frame` 现在拿 `LiveOutput` by value 做 `truncate`；改成对
  `Arc` 里 `current_content/current_reasoning` 的**可见长度**单独记录（不要改原 buffer），
  渲染时传 `&text[..shown_bytes]` 切片即可，零拷贝。

**实施记录（2026-12-23）**：

- `LiveTurn.output` → `Arc<LiveOutput>`，`LiveOutput.rounds` → `Arc<Vec<AgentRound>>`；
  `apply_live_progress` 用 `Arc::make_mut` 做写时复制（克隆发生在 **agent 的后台线程**，
  不再在主线程），并且因为 `rounds` 也套了一层 `Arc`，每次流式增量只拷当前轮的
  `current_reasoning` / `current_content` / `current_traces`，不拷已经结束的几十轮。
- tick 侧新增 `LiveSnapshot`（`Arc::clone` + 小的 status/plan/mode/context），
  不再 `guard.clone()` 整份 `LiveTurn`。
- `LiveReveal::frame` 改成 `(&mut self, output: &LiveOutput) -> (usize, usize, bool)`：
  只算可见前缀的**字节长度**，不再 `truncate` 拷贝文本。`Typewriter::advance` 返回 `usize`。
- `App.chat_live: HashMap<String, LiveView>`，`LiveView { output: Arc<LiveOutput>,
  content_shown: usize, reasoning_shown: usize }`；`views/chat.rs` 用
  `visible_prefix(text, shown)` 切片渲染（带 char boundary 兜底）。
- 变更判断从 `!= Some(&output)`（深比较整个 LiveOutput）改成
  `!Arc::ptr_eq(..) || content_shown/reasoning_shown 变了`。
- `finish_agent_turn` / `interrupt_conversation` 通过 `unwrap_live(Arc<LiveOutput>)` 取回所有权
  （`Arc::try_unwrap`，仍有引用才克隆）。
- 顺带：`LiveOutput::is_empty()` 替代 `output != LiveOutput::default()` 的深比较。

**行为变化**：回合结束时交给 `finish_agent_turn` 的是**完整**输出（不再是被打字机截断的前缀），
`MAX_FLUSH_FRAMES` 用完时也不会丢尾巴文字。

### P1-3　降低 tick 频率 / 空闲不重绘　✅ 已实施

**文件**：`crates/desktop/src/chat_live.rs`、`app.rs`

- `REVEAL_TICK_MS = 16`（60fps）→ `33`（30fps），打字机肉眼无差别，CPU 减半。
- `SPIN_TICK_MS = 50` → `100`。
- 确认 `ensure_spin_ticker` 在 `spinner_running()` 为假时立刻停（现在逻辑正确），
  并确认没有别的路径在空闲时 `cx.notify()`（可加一个 debug 计数：每秒 notify 次数打日志）。

**实施记录（2026-12-23）**：`REVEAL_TICK_MS` 16 → 33（~30fps），`SPIN_TICK_MS` 50 → 100
（每秒 10 帧，转一圈仍是一秒）。空闲不重绘的确认（`ensure_spin_ticker` 在
`spinner_running()` 为假时立刻停）沿用原逻辑，未改。

### P2-1　清理 chat_live 的跨对话累积状态　✅ 已实施

**文件**：`crates/desktop/src/chat_live.rs`

- `panel_scroll: HashMap<String, ScrollHandle>`（`chat_live.rs:442`）：切换对话时按 `conv_id`
  前缀清理，或加容量上限（如 512 条，超了清空）。
- `panels: HashMap<String, bool>` 同样处理。
- 死代码：`streams`（`chat_live.rs:60`）/ `reset_live` / `push_content` / `push_reasoning` /
  `live_text` / `clear_live`（`chat_live.rs:90-131`）已不再被 app 调用（`grep` 只有测试引用），删掉。

**实施记录（2026-12-23）**：

- `panels` 加 `MAX_PANEL_STATES = 4096`、`panel_scroll` 加 `MAX_PANEL_SCROLLS = 1024`：
  写新 key 时若已满则整体 `clear()`（不按对话清理，省掉逐条记账；代价是丢掉若干记住的
  展开/收起状态，回到该 kind 的默认值）。
- 删掉死代码：`LiveStream` 结构、`LiveState.streams` 字段、`reset_live` / `push_reasoning` /
  `push_content` / `live_text` / `clear_live` 五个函数，以及只测它们的
  `live_buffers_accumulate_and_clear` 测试（171 → 170 passed）。

### P2-2　顺手：上下文估算的 memo 已做，别回退　✅ 保持

上一轮已加 `CONTEXT_ESTIMATE_CACHE`（`app.rs:6971`），key 覆盖对话文本/mode/permission/plan/
工作区根/项目记忆。改动 `render_messages` 时注意别把 `context_usage_stats` 重新变成每帧全量重建。

---

## 4. 实施顺序（2026-12-23 已按此顺序完成 1~4、6，第 5 项留二期）

1. ~~**P0-1 + P0-4 + P0-5**~~ ✅（纯删减/改默认值，行为可解释）
2. ~~**P1-1 + P1-3**~~ ✅（消掉写盘毛刺）
3. ~~**P0-2**~~ ✅（单条消息轮次折叠）
4. ~~**P1-2**~~ ✅（流式 tick 去克隆）
5. **P0-3**（1~2 天，虚拟化，需要回归滚动/贴底/查找/跳转栏）— **未做，留二期，已登记为 T1（第 8 节）**
6. ~~**P2-1 / P2-2**~~ ✅（收尾）

## 5. 验收标准与测量方法

| 指标 | 现在 | 目标 | 命令 |
| --- | --- | --- | --- |
| 空闲 RSS（打开最热对话，不流式） | ~495MB footprint | **< 200MB** | `vmmap -summary PID \| grep "Physical footprint"` |
| 流式峰值 footprint | 700MB | < 350MB | 同上（流式期间连测） |
| 空闲 CPU | — | < 5% | `ps -o pcpu -p PID` |
| 流式 CPU | 98% | < 40% | 同上 |
| Malloc 最大单块 | 77.8MB | < 8MB | `heap PID \| head -20` |
| store 写入次数（流式 30 秒） | ~12 次 | **0 次**（只在回合结束写 1 次） | `stat -f %m ~/.config/aiapp/chat_store.json` 轮询 |

手工回归：

- 打开最热的对话（`删除聊天并搜索对话内容`，950 工具面板）上下拖动 —— 应 60fps 不掉帧
- 流式输出时在输入框打字 —— 不应有卡顿毛刺
- 面板展开/收起、quick-jump rail、对话内查找、自动贴底、切换对话 —— 行为不变

## 6. 已排除的怀疑项（不用再查）

- `chat_store.json` 解析后的常驻内存只有 ~15-25MB（文本 8.5MB + 结构体开销），不是 500MB 的主因
- 文件树扫描有 `MAX_ENTRIES` / `MAX_DEPTH` 上限（`workspace.rs:83`），不是泄漏
- 终端输出有 `drain` 截断（`app.rs:1922`、`app.rs:5986`），不是泄漏
- `chat_live` 的流式 `streams` 缓冲已不被写入（`clear_live` 只在测试里），不是泄漏
- `md::INLINE_CACHE` 上限 2048 条，满了整体清空，不是泄漏
- 编辑器 tab / pending_writes / git diff 都是单份数据，量级在 KB~MB，不是主因

---

## 7. 第二轮（2026-12-23 傍晚，实测 322MB → 目标 200MB）

### 7.1 实测现状（用户的常驻实例，跑了几小时后）

| 项目 | 值 | 备注 |
| --- | --- | --- |
| Physical footprint | 322~379MB（峰值 477MB） | 第二轮开始时 |
| IOSurface | **87.9MB** | 3 × 29.1MB `CAMetalLayer Display Drawable`（窗口 3600×2066 设备像素），`gpui-fast-apple` 里 `setMaximumDrawableCount(3)` 写死 |
| Malloc Small | 180MB resident（live 约 137MB） | 碎片 72MB，另有 16MB「empty 但仍常驻」 |
| Malloc Large | 19MB live + 13.8MB empty | |
| IOAccelerator + owned graphics | 约 29MB | GPU 顶点/图集缓冲 |
| 僵尸/泄漏 | 仅 3MB | `leaks` 确认不是泄漏 |

对照组（同一份 `chat_store.json`，隔离 `AIAPP_CONFIG_DIR` 起一个**全新**进程）：
footprint 135~139MB，malloc live 42MB（其中对话库 ~25MB），即

> **「用久了多出来的 90~95MB」是累积项**，而不是启动就有的。

按分配大小做直方图 diff（fresh vs 用久了的进程）：多出来的主要是
一个 19.9MB 的整块（内容几乎全是 0，只有 20% 是浮点/坐标数据 → GPUI 渲染缓冲的
残留容量），以及 48KB×302、64KB×99、20~28KB×~450、128KB×21、1MB×5 等中等块。
这些块里**几乎不含文本**（全进程文本类字节只有 ~30MB，且抽查 40 段对话文本
在内存里只有 1 份，说明没有把聊天记录复制好几份）。

已排除/无效的方向：

- `malloc_zone_pressure_relief(NULL, 0)`（以及传 `malloc_default_zone()`）在本机
  macOS 上**实测返回 0、无任何效果**（最小 C 程序同样返回 0），所以「请系统归还空页」
  这条路在 macOS 走不通，相关代码没有留在仓库里。
- 系统 scroll-layer 缓存（`fast/layers`）有 `DROP_AFTER_FRAMES` 上限，不是累积源。
- `RecentShapes`（gpui-fast 的成形行缓存）有 2×16K glyph 上限（~1MB），不是累积源。

### 7.2 这一轮落地的改动

| 改动 | 文件 | 原因 / 实测 |
| --- | --- | --- |
| markdown 解析缓存加**字节预算**（inline 1MB / block 2MB），并在**切换对话时清空** | `ui/md.rs`、`app.rs::select_conversation` | 之前只有条数上限（2048 / 1024），一个会话里翻过的长回复和工具预览会攒下几十 MB 的解析树（都是 store 里文本的第二份拷贝） |
| `chat_store.json` 改用 **mmap + `from_slice`** 解析 | `chat/mod.rs::load_store_mapped` | 原来 `read_to_string` 会在堆上再放一份 17MB 的文件文本，释放后那块页面仍常驻；改映射后没有这份拷贝，速度与 `from_str` 相同（实测 171ms vs 流式 `from_reader` 571ms，所以没选流式） |
| 去抖保存**不再深拷贝整个 store** | `app.rs::flush_chat_save`、`chat::encode_store_into` / `write_encoded_store` | 原来每次保存都在 UI 线程 `self.chat.clone()`：约 7 万个字符串分配、25MB 抖动，释放后小对象区碎片长期留着。现在串行进一个可复用的 `chat_save_buf`（~17MB，按容量复用）后再交给后台线程写盘。实测 Malloc Small (empty) 16.7MB → 2.6MB |
| 「更早的 N 轮」改为**每次多展开 8 轮**（分页），不再一键展开整条时间线 | `views/chat.rs::earlier_rounds_bar`、`chat/live.rs`（`extra_rounds` / `reveal_earlier_rounds` / `reset_earlier_rounds`） | 一键展开一条 197 轮的回复会把上百个思考/工具面板塞进一帧，GPUI 的 Scene / SortScratch / 保留录制按「最大一帧」留容量（就是那个 19.9MB 整块的来源），之后整场会话都不下落 |

单测：`cargo test --offline` 260 passed（新增用例：缓存字节预算、清空缓存、
store 编码/复用缓冲、缺文件/空文件/坏 JSON 的加载回退、更早轮次分页）。
release 只构建验证：`cargo build --release --offline`。

### 7.3 还没做的（200MB 的差距主要在这里）

> 本节是第二轮结束时的现状记录；**可执行的待办清单已整理到第 8 节（T1~T7）**，
> 后续按 T1 → T6 → T2/T3 的顺序推进。

按上面的实测，窗口拉到 1800×1033 时仅 IOSurface 就 88MB，剩下的预算只有 ~112MB，
而现在「用久了」的非 GPU 部分约 290MB，其中：

1. **会话累积的 90MB 在 GPUI 侧**（Scene / SortScratch / 保留录制的「按最大一帧留容量」）。
   应用侧唯一能压的是「别渲染那么大的帧」——即 **P0-3 正文虚拟化**（用
   `gpui_kit::component::message_scroller` 替掉现在的 `overflow_y_scroll`，只渲染可视
   消息），这一步会动到滚动贴底、quick-jump rail、对话内查找三处行为，需要单独一轮
   回归。
2. `chat_store.json` 常驻 ~25MB（文本 17MB）。要再降只能按对话懒加载/落盘换出。
3. IOSurface 88MB 要降只能改 gpui-fast（`setMaximumDrawableCount`）或缩小窗口，
   不在本仓库范围。

### 7.4 复测方法（新版本起来后）

```bash
ps -o rss,pcpu -p $(pgrep -f target/release/aiapp-desktop | head -1)
vmmap -summary <PID> | grep -E "Physical footprint|IOSurface|Malloc Small|Malloc Large"
heap <PID> | grep "Sizes:"
```

想在不打扰主实例的前提下做对照，可用 `AIAPP_CONFIG_DIR=/tmp/xxx` 起隔离实例
（复制一份 `prefs.json` + `chat_store.json` 进去）。

---

## 8. 待办清单（未做，后续跟进）

> 这一节只记**还没做**的事（2026-12-23 第二轮结束时整理）。按收益排序，每条给出
> 现状 / 要做的事 / 涉及文件 / 验收方式。
> 200MB 目标（窗口 1800×1033，仅 IOSurface 就 88MB）还差约 100MB，**缺口主要在 T1 和 T3**。
> 已排除、不用再查的方向见第 6 节与 7.1 末尾（含实测无效的 `malloc_zone_pressure_relief`）。

| 编号 | 事项 | 预估收益 | 成本 | 状态 |
| --- | --- | --- | --- | --- |
| T1 | 正文虚拟化（原 P0-3，`message_scroller`） | **60~90MB**（GPUI 侧按「最大一帧」留的容量） | 中（1~2 天 + 三处行为回归） | 未开始（优先级最高） |
| T2 | IOSurface 88MB（`gpui-fast` 的 `setMaximumDrawableCount(3)`） | 最多 29MB（3 → 2） | 小，但**跨仓库** | 未开始 |
| T3 | `chat_store.json` 常驻 ~25MB → 按对话懒加载 / 换出 | 15~20MB | 大（存储层 + 60+ 调用点） | 未开始（建议等 T1 复测后再评估） |
| T4 | `chat_save_buf` 常驻 ~17MB 是否值得回收 | 0~17MB | 小 | 待实测 |
| T5 | 累积的「中等块」（48KB×302 等）来源定位 | 未知 | 中（需 `MallocStackLogging`） | 未开始（先做 T1 再看还在不在） |
| T6 | 新 release 复测，把第 7 节的改动量化 | — | 小 | **待做**（改动只有单测 + 构建验证） |
| T7 | 保存的序列化仍在 UI 线程（`encode_store_into` ~17MB） | ~~非内存，是卡顿~~ **实测只有 ~9ms，不是卡顿来源** | — | **已实测，不做**（见 §9.1） |
| T8 | 本地 `load_target`（打开 / 切换项目）仍是同步 git status + tree 扫描 | 非内存，是切换卡顿 | 小（照抄 `collect_local_refresh`） | 未开始（见 §9.3） |

### T1　正文虚拟化（原 P0-3）　优先级最高

**现状**：`views/chat.rs::render_messages`（`views/chat.rs:161`）仍是
`v_flex().overflow_y_scroll().track_scroll(&scroll)`（`views/chat.rs:251`）+ 全量遍历
`conv.messages`。第一轮 P0-1/P0-2 已经把「每条消息渲染多少轮」降下来了（`VISIBLE_ROUNDS = 8`
+ 折叠面板），第二轮又把「更早的 N 轮」改成分页（`views/chat.rs:1143 earlier_rounds_bar`、
`chat/live.rs` 的 `extra_rounds` / `reveal_earlier_rounds` / `reset_earlier_rounds`），
但**消息条数**仍然与对话长度成正比（活跃对话 380 条），所以只要有一帧渲染全部消息，
GPUI 的 Scene / SortScratch / 保留录制就按这一帧的容量永久留下（7.1 测到的 19.9MB 整块
+ 一批 20~128KB 中等块，正是这部分）。

**要做的事**（细节见第 3 节 P0-3 与它的「二期说明」）：

1. `App` 新增 `chat_scroller: Entity<MessageScrollerState>`，切换对话 / 消息条数变化处
   `reset` 或 `splice`（`app.rs::select_conversation`、发送、`finish_agent_turn`、
   删除/回滚消息等）。
2. `render_messages` 换成 `MessageScroller::new(id, state, |index, _w, cx| ..)`，把现在
   循环体抽成「渲染一条消息」的行函数。行闭包拿不到 `&mut Context<App>`，用
   `cx.weak_entity()` + `entity.update(cx, ..)`（备选：只读 `read(cx)` 快照 + 点击走
   `window.defer`）。
3. 删掉手写贴底逻辑：`views/chat.rs:240` 的 `chat::live::sync_auto_scroll(&scroll_key, &scroll, ..)`
   与 `chat/live.rs` 里的 `scroll_handle`（`:304`）/ `pin_scroll`（`:328`）/ `sync_auto_scroll`
   （`:423`），改用 `MessageScrollerState::is_following_tail` / `scroll_to_end`。
4. 行高变化后调 `remeasure_items(index..index+1, cx)`：展开/收起面板、点「再展开 8 轮」、
   流式文本增长、正文 markdown 变化。
5. quick-jump rail（`views/chat.rs:202` 的 `user_positions`，渲染处 `views/chat.rs:822`）
   改用 `scroll_to_item`；对话内查找高亮定位一起回归。

**涉及文件**：`views/chat.rs`、`chat/live.rs`、`app.rs`。

**验收**：最热对话打开后 footprint 与「全新进程」相差 < 20MB（对照见 7.1，现在差 90MB）；
`heap PID | grep "Sizes:"` 里最大的空块不再随会话增长；滚动贴底 / 跳转栏 / 对话内查找 /
面板展开收起行为不变；`cargo test --offline` 全绿。

### T2　IOSurface 88MB（跨仓库）

**现状**：窗口 3600×2066 设备像素，`gpui-fast-apple` 里 `setMaximumDrawableCount(3)` 写死，
三张 29.1MB 的 `CAMetalLayer Display Drawable`。应用侧无解。

**可选**：给 `gpui-fast` 打补丁把 drawable 数 3 → 2（省 29MB，需确认不会因 GPU 争用掉帧）；
或限制窗口最大尺寸 / 逻辑分辨率。不在本仓库，记在这里备查。

### T3　`chat_store.json` 按对话懒加载 / 换出

**现状**：`chat/mod.rs::load_store_from` / `load_store_mapped` 启动时把整份 17MB JSON 解析成
`ChatStore`（`chat/mod.rs:1627`，3 项目 / 26 对话），全量常驻约 25MB；保存时
`encode_store_into` 也要全量序列化。

**可选方案**：

- 拆成「索引 + 每对话一个文件」（`chat_store/index.json` + `chat_store/<conv_id>.json`）：
  启动只加载索引和当前对话，切换时按需加载 + LRU 换出。改动面：`ChatStore` 读写路径、
  `app.rs` 里大量 `chat.projects[i].conversations[j]` 访问、旧单文件迁移。
- 或保留单文件，自定义反序列化只解析「当前 + 最近 N 个对话」（复杂，收益相同）。

**风险**：碰整个存储层和 60+ 调用点，风险最大 —— 建议等 T1 复测后再决定要不要做。

### T4　`chat_save_buf` 常驻 ~17MB　待实测

`app.rs::flush_chat_save` 把序列化结果放进 `chat_save_buf` 并**保留容量**给下次保存，
这份 ~17MB 是常驻 anon 内存。

**先测**：`vmmap` 里 Malloc Large 的 resident 是否因这块多出十几 MB。若是，可在保存完成后
`buf.shrink_to(0)`（代价是每次保存重新申请 17MB，要确认不会反而留下
`Malloc Large (empty)` 常驻页）。

**验收**：保存前后 `heap PID | grep "Sizes:"` 的最大块大小对比。

### T5　「中等块」来源定位

7.1 的大小直方图 diff 里有 48KB×302、64KB×99、20~28KB×~450、128KB×21、1MB×5，
没定位到具体分配点（release 二进制被 strip）。

**方法**：`MallocStackLogging=1` 起进程后用 `malloc_history <PID> <addr>`，或用 Instruments
抓分配栈，确认是不是 `Scene` / `SortScratch` / `LineLayoutCache`。
**如果是，T1 做完自然会掉；先做 T1 再回来看这些块还在不在**，还在再单独处理。

### T6　复测（等重启到新版本后做）

第 7 节四处改动（markdown 缓存字节预算 + 切对话清空、store mmap 解析、去抖保存不深拷、
「更早的 N 轮」分页）**只做了单测（260 passed）和 release 构建，还没有在真实构建上复测**。

按 7.4 的命令，五个时间点各记一次 footprint / Malloc / IOSurface：启动后空闲 → 打开最热对话 →
上下滚一遍 → 跑一轮工具调用 → 切几次对话。数字填回 7.3 与本节 T1/T4。
（注意：用户当前跑的常驻实例内存是 322~379MB，复测要确认新版本是否已明显低于它。）

### T7　保存的序列化仍在 UI 线程　→ **已实测，不是卡顿主因（不做）**

怀疑它是因为 `flush_chat_save` 只把写盘挪到了后台。第三轮用仓库内的
`crates/desktop/tmp-bench/enc-bench`（同尺寸 14.3MB store）量了一次：
`serde_json::to_writer` 整份 store **9.3ms**、逐对话拆分合计 8.6ms（最大一条 1.97MB → 1.3ms）、
解析 18ms（`Value` 口径）。**9ms 不值得为它引入 `Arc<ChatStore>` 或切片序列化**，
所以这条按「实测不成立」关掉，结论留在 §9.1。

### T8　本地 `load_target` 仍是同步的

`app/workspace.rs::load_target` 对**远程**目标已经走 `spawn_remote_load`（后台快照），
但**本地**目标还在 UI 线程上直接跑 `git_status()` + `scan_tree()` + `first_openable_file()`。
反复切项目 / 切对话到别的项目时同样会卡一下（量级和第三轮修掉的回合结束卡顿接近：
一次 git status + 一次目录遍历）。照 §9.2 的 `collect_local_refresh` 那套改即可。本轮没做。

---

## 9. 第三轮：每轮任务结束卡一下（2026-12-23 晚）

用户反馈：「每次有对话任务结束，大概率客户端会卡一下」。这一轮只查**卡顿**（不是内存）。

### 9.1 实测：主因不在「保存序列化」，在每文件一次 `git diff`

怀疑顺序（先想后量）→ 仓库内实测（release，本机 M 系列）：

| 候选 | 实测 | 结论 |
| --- | --- | --- |
| `encode_store_into`（T7，14.3MB store） | **9.3ms**（逐对话合计 8.6ms，最大一条 1.97MB → 1.3ms） | **排除**（原估「几十 ms」偏大，见 T7） |
| `patches_from_status`：每个变更文件一次 `git diff`（空则再来一次 `--cached`） | 每次 `git diff` ≈ 13ms 进程开销；本仓库 **78 个变更文件** → 最多 156 次 ≈ **2.0s** | **主因**（回合结束写文件时必然走到） |
| `patches_from_status` 在 `refresh_git` 里还会再跑一遍（`update_ai_patches`） | 同上 ×2 | 主因（叠加） |
| `end_turn_bookkeeping`：检查点写盘 + 影分支 `read-tree / add / write-tree / commit-tree / update-ref` 五次 git | **64ms**（本仓库，单文件实测） | 次因 |
| `refresh_git`（本地同步）：`status` + `log` + `remote -v` + `version` + 树扫描 + 选中文件 `diff` + 补丁 | ≈100~150ms | 次因 |
| `end_turn_bookkeeping` / `git_commit_with` 等处的其它同步 git | 同上量级 | 次因 |
| markdown 解析缓存 / 渲染 | 已是缓存路径（第二轮） | 不是主因 |

关键点：`patches_from_status` 是对**整个仓库**的变更文件逐个 `git diff`，不只是这一轮改的那几个，
所以工作区越脏越慢（本例 78 个文件 ≈ 2s），而它就跑在 UI 线程上。

### 9.2 这一轮落地的改动

| 改动 | 文件 | 说明 |
| --- | --- | --- |
| 补丁统计改 `git diff --numstat` | `workspace/git.rs`（`numstat` / `parse_numstat` / `untracked_stats`）、`app/git.rs`（`local_patches_from_status`、`patches_from_status`） | 每个变更文件的 `+ / -` 行数从「每文件一~两次 git 进程」变成**两次** `--numstat`（工作区 + 索引）；未跟踪文件（`git diff` 里没有）改为**流式**数行，不再 `read_to_string`。远程工作区仍走逐文件 SSH diff（本来就在后台线程）。顺带修正一个老毛病：只有暂存改动的文件以前被 `diff` 的未跟踪兜底渲染成「整份文件全新增」，现在给的是真实行数 |
| 回合簿记（检查点 + 影分支提交）下沉后台 | `app/turn.rs`（`spawn_end_turn_bookkeeping`） | 五次 git 进程 + 检查点写盘全在 `background_spawn` 里跑，跑完 `cx.notify()` 一次；分支信息 / 检查点列表本来就是渲染时现读磁盘的 |
| 本地工作区刷新改后台快照（与远程同一套） | `app/workspace.rs`（`WorkspaceRefresh` / `collect_local_refresh` / `spawn_workspace_refresh` / `apply_workspace_refresh`）、`app/remote.rs`（`RemoteRefresh` → `WorkspaceRefresh`，删掉 `spawn_remote_refresh` / `apply_remote_refresh`） | `refresh_git` / `refresh_workspace` 现在都只**派发**后台快照（`git status` / `log` / `remote -v` / 树扫描 / 选中文件 diff / 补丁 / 干净标签页重读），回到 UI 线程再一次性 apply；`ws_refresh_seq` 防过期快照。`refresh_git` 的 20 多处调用点（暂存、提交、推送、切仓库、切侧边栏……）因此全部不再卡，而不只是回合结束那一处 |
| 回合结束不再同步算补丁 | `app/turn.rs` | 补丁随后台刷新一起回来，`apply_workspace_refresh` 里 `attach_patches_to_reply`（并补 `mark_chat_dirty`，否则补丁进不了 store）。用户中途切了项目时走 `spawn_offline_patch_summary`：只算补丁、不碰面板（与旧行为一致） |
| 提交后不再用旧状态猜提交信息 | `app/git.rs`（`git_commit_with`） | 原来 `refresh_git` 之后立刻 `regenerate_commit_message`，现在状态是异步回来的：交给 `apply_workspace_refresh` 在拿到新状态后生成 |
| 快照工具改用同步刷新 | `snapshot.rs` | `refresh_git` → `refresh_git_sync`（离屏截图紧接着就渲染，等不了后台任务） |

回合结束时的 UI 线程耗时：**~2000ms + 150ms → 只剩状态更新和几处 `cx.notify()`**。

单测（`cargo test --offline` **314 passed**，新增 3 条）：
`parses_numstat_output`（`-` 二进制行 / 空行 / 引号非 ASCII 路径）、
`numstat_matches_per_file_diffs`（真 git 仓库端到端，核对与逐文件 `diff_stats` 一致）、
`local_patch_summary_counts_untracked_and_staged_files`（工作区改动 / 暂存改动 / 未跟踪文件）。
release：`cargo build --release --offline` 通过。**需要在真实构建上复测**（跑一轮写文件的对话，
看任务结束那一下是否还卡）。

复测办法：跑一轮会写文件的对话，同时 `sample <PID> 3 | head -40` 看主线程是否还停在
`git` / `patches_from_status` / `flush_chat_save` 上；`ps -o rss,pcpu` 看无回归。

### 9.3 这一轮没做 / 留着

- **T8**：本地 `load_target`（打开 / 切换项目）仍是同步 `git_status()` + `scan_tree()`，
  影响「切项目」而不是「回合结束」。
- 保存序列化（T7）实测只有 ~9ms，**不做**。
- 有意的行为变化两处：① 只有暂存改动的文件，补丁行数从「整份文件当新增」改成真实行数；
  ② 补丁改为随后台刷新到达（晚几十到几百毫秒），且现在会写进 store。
