# 桌面端全局记忆设计稿

> 范围：`aiapp-client/crates/desktop`（GPUI 桌面端 AI 对话）
> 状态：已实现（2026-12-23）
> 关联：项目记忆（`views/project.rs` 的「项目记忆」标签）与 AI 团队（`Project::prompt_context`）

## 实现结果

- `chat/mod.rs`：`ChatStore` 新增 `global_memory: String`（`#[serde(default)]`）；新增
  `global_memory_context(&str)`（空 / 纯空白返回空串）与 `memory_context(global, project)`
  （全局记忆在前，项目片段在后）。
- `app.rs`：`project_prompt_context` 改名为 `memory_prompt_context`，返回
  `global + project.prompt_context()`；新增 `App::global_memory_input: Entity<TextareaState>`
  （启动时用 `default_value` 填入已保存内容）、`placeholder!` 中英文占位、`App::save_global_memory`
  （写 `chat.global_memory` + `mark_chat_dirty` + `dev_notice = 已保存全局记忆`）。
- `views/settings.rs`：导航「通用」组新增「全局记忆」（`settings-nav-memory`，`IconName::Brain`，
  `settings_selected == 8`），`global_memory_card` 复刻项目记忆编辑框（textarea 240px +
  「已保存 N 字符」+ 保存按钮 `global-memory-save`，保存后的字符数即时反映已落盘内容）。
- `views/project.rs`：「项目记忆」说明文字补一句「所有项目通用的约定请写在设置 → 全局记忆」。
- 单测：`chat::tests::global_memory_feeds_every_prompt_before_the_project_memory`、
  `chat::tests::global_memory_survives_an_old_store`。
- 差异：没有新增单独的保存成功提示控件（沿用项目记忆的「已保存 N 字符」+ `dev_notice`）；
  未做长度限制。

### 顺手修的（与全局记忆无关）

- `ui/split.rs`：`panel_width` / `is_resizing` 的 `cx` 是 gpui 的全局 `gpui_kit::App`（由
  `Context<App>` 解引用而来），不是 `crate::app::App`；补上 `use gpui_kit::*;` 导入（否则
  `Entity` / `App` 都不在作用域内，整个 crate 编译不过）。

## 背景

现在只有**项目记忆**：`chat::Project::memory`，每个项目一份，在「项目详情 → 项目记忆」里
编辑，通过 `Project::prompt_context()` 拼进 system prompt。

用户跨项目反复出现的偏好（例如「回答用中文」「改完先跑 cargo check」「提交信息用中文」）
目前只能在每个项目里重复填一遍。

## 目标

1. 新增**全局记忆**：一份文本，对所有项目、所有对话生效。
2. 编辑入口放在「设置」里，与项目记忆分开，避免和单个项目的约定混淆。
3. 与项目记忆互不覆盖：system prompt 里先给全局记忆，再给项目记忆，最后是 AI 团队。
4. 完全向后兼容：老的 `chat_store.json` 没有该字段时按空字符串处理。

## 数据模型

`chat::ChatStore`（持久化在 `~/.config/aiapp/chat_store.json`）新增一个字段：

```rust
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatStore {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub active_conversation: Option<String>,
    /// 全局记忆：用户跨项目保留的通用约定与偏好，写进每个对话的 system prompt。
    #[serde(default)]
    pub global_memory: String,
}
```

- 放在 `ChatStore` 而不是 `prefs.json`：与项目记忆同生命周期、同一次落盘（`mark_chat_dirty`
  的防抖写入），也避免给 `prefs.rs` 增加一个与对话强相关的字段。
- `#[serde(default)]` 保证旧库直接加载为空字符串。
- 不做长度上限，由用户自己控制；提示词里原样注入（与项目记忆一致）。

## 提示词注入

`chat/mod.rs` 新增纯函数：

```rust
/// 全局记忆的提示词片段。未填写时返回空串。
pub fn global_memory_context(memory: &str) -> String {
    let memory = memory.trim();
    if memory.is_empty() {
        return String::new();
    }
    format!("\nGlobal memory (notes the user keeps for all projects):\n{memory}\n")
}
```

`app.rs` 里原本的 `project_prompt_context(conversation_id)` 改名为 `memory_prompt_context`，
语义从「项目的记忆」扩展为「全局记忆 + 项目记忆 + AI 团队」：

```rust
fn memory_prompt_context(&self, conversation_id: &str) -> String {
    let mut context = chat::global_memory_context(&self.chat.global_memory);
    if let Some(project) = ... {
        context.push_str(&project.prompt_context());
    }
    context
}
```

调用点保持原来的 6 处（发送消息 / 续跑 / 上下文估算等）：
`estimate_conversation_context`、重试、发送、以及 `context_estimate_key` 的缓存键。
因为缓存键里已经带了这段文本，改全局记忆后上下文估算会自动失效重算。

顺序：全局记忆（稳定）→ 项目记忆 → AI 团队 → 权限/模式/计划（易变），
以尽量保住 provider 的前缀缓存。

## 界面与布局设计

### 入口位置

设置页左栏「通用」组新增一项「全局记忆 / Global memory」（`settings-nav-memory`，
`settings_selected == 8`，图标 `IconName::Brain`），排在「通用」组已有条目之后、其余分组
之前。选中态沿用导航项统一样式（`BRAND_50` 背景 + `BRAND_600` 文字 + semibold，
未选中 `INK_2` + hover `SURFACE_SOFT`），高度 34px、圆角 9、左右内边距 10、图标 15px，
与同组其他项完全一致，不做特殊化，保证左栏观感统一。

### 卡片结构（自上而下，单列，`max_w 820`）

复刻「项目记忆」卡片，复用 `ui::card()` + `card_header`，卡片内边距 15、子元素纵向
间距 10，与设置页其他卡片同呼吸感：

1. **标题行**（`card_header`）：标题「全局记忆 / Global memory」，13px `INK` bold；
   不右侧挂 hint，保持干净。
2. **说明文字**：11.5px `INK_3`，一至两行、口语化解释作用域与生效时机 ——
   「对所有项目生效的通用约定或偏好。保存后，新对话会把它一起发给模型；项目详情里的
   「项目记忆」会追加在这段内容之后。」
3. **多行输入区**：外层容器 `rounded 9` + `SURFACE` 底色 + 1px `LINE` 描边、`overflow_hidden`，
   内嵌 `Textarea`（`appearance(false)`、`bordered(false)`，高度 240px、内边距 10、
   字号 12px `INK`）。用「外层描边 + 内层无边框」的写法，避免双重边框，视觉上是一整块
   可点击的输入区域，与项目记忆输入框同款。占位文案：
   「记录对所有项目都适用的约定、术语或偏好，会随对话一起提供给模型…」
4. **底部操作行**（`h_flex`，gap 8、垂直居中）：
   左侧是 10.5px `INK_4` 的辅助信息「已保存 {chars} 字符 / {chars} characters saved」，
   中间 `flex_1` 撑开，右侧是 `ui::btn_primary`「保存」（`global-memory-save`）。
   把计数放左边、主按钮贴右，既与上方卡片右边界对齐，又让「保存」始终落在视觉动线终点。

### 交互与反馈

- 保存：`App::save_global_memory` 写入 `chat.global_memory`、`mark_chat_dirty` 落盘，
  并给出提示 `dev_notice = "已保存全局记忆" / "Global memory saved"`。
- 保存后「已保存 N 字符」随 `app.chat.global_memory` 变化即时刷新，是唯一的持久化反馈点，
  不额外做 toast / 弹窗，避免设置页出现第二个反馈源。
- 未保存的编辑内容只存在于输入框（`Entity<TextareaState>`），切走导航再回来不会丢，
  但不会自动落盘，必须点「保存」。
- 空态：不填时就是普通占位文案，不加空状态插画或额外提示。
- 切换语言时占位文案随 `placeholder!` 宏一起刷新（与项目记忆输入框同样的处理）。

### 相关页面文案

项目详情页「项目记忆」的说明文字补一句：全局记忆对所有项目生效，这里只写本项目特有的
约定 —— 让用户在两个入口之间不会填重。

## 兼容性 / 边界

- 全局记忆为空时，提示词里不出现 `Global memory` 段，请求与改动前完全一致。
- 删除项目不影响全局记忆；删除项目只清 `ChatStore.projects` 里的条目。
- 远程项目（`ssh://…`）同样通过对话生效，因为它不依赖本地路径。
- 只有点「保存」才写 `chat.global_memory` 并走 `mark_chat_dirty` 去抖落盘，编辑过程不写盘。
- 这段文本每次都进 system prompt，长度直接乘对话轮数，所以只支持人工编辑、不做自动膨胀，
  也不设硬性长度上限（若将来放开给模型自动追加，需要加字符上限 + 按行裁剪）。

## 验证

- 单测（`chat/mod.rs`）：`global_memory_context` 空串/纯空白返回空；非空包含 `Global memory`
  与原文；`ChatStore` 旧 JSON 反序列化后 `global_memory` 为空且再序列化可往返。
- 单测（`app.rs`）：`memory_prompt_context` 拼装顺序：全局记忆在项目记忆之前。
- 编译检查：`cd crates/desktop && cargo check --offline`、`cargo test --offline`（debug）。
  不跑 release 测试、不做无头渲染验证。
