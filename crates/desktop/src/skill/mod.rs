//! 技能目录：内置规则技能 + 本机技能目录（`~/.aiapp/skills/`）+ 项目分配的技能。
//!
//! 技能不再是「能力自动捆绑的一堆标签」，而是可以被用户用 `/` 引用的**做法**：
//!
//! * **内置规则技能**：客户端自带的地板（代码规则、逻辑优化规则、命名与边界…），
//!   不下载也能用；设计能力捆绑的那几条也在这里。
//! * **本机技能技能目录**：`~/.aiapp/skills/<id>/SKILL.md`（front-matter + 正文）
//!   或 `skill.json`，由用户自己放进来；解析失败的那条记进 `problems`，不静默消失。
//! * **项目分配的技能**：项目根目录 `aiapp.json` 里的 `skills: ["code-rules", …]`，
//!   在 `/` 候选里排最前；文件不存在等于「本项目没有分配技能」。
//! * **项目自己的技能**：`<项目根>/.aiapp/skills/<id>/SKILL.md`，由「项目能力沉淀」
//!   写进来（见 [`crate::agent::capture`]）；`.aiapp/skills/` 下的技能包自动属于
//!   本项目，不需要写 `aiapp.json`。远程项目的技能包在远端主机上，SSH 写 / 删 /
//!   扫一次的结果缓存在这里（见 [`remote_project_skills`]）。
//!
//! 候选弹层只在输入框变化时读它，所以本机目录的扫描结果按 (目录, 时间) 缓存，
//! 不会每敲一个字符就读一次盘。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::remote::ssh::RemoteSkillFile;
use crate::ui::i18n::tr;
use crate::ui::theme;
use crate::workspace::target::RemoteTarget;

/// 技能从哪来：决定 `/` 候选里的分组与来源徽标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillSource {
    /// 客户端内置的规则技能。
    Builtin,
    /// 本机技能目录里扫出来的技能包。
    Local,
    /// 项目配置（`aiapp.json` 的 `skills`）里分配给这个项目的技能。
    Project,
}

/// 一项技能：名字 + 一句说明 + 写进提示的做法说明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub desc: String,
    /// 写进提示的做法说明（引用它的那条用户消息末尾会带上）。
    pub instruction: String,
    pub source: SkillSource,
    /// 技能行的强调色（沿用 `ui::theme` 的色板，不新增色）。
    pub hue: u32,
}

impl Skill {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn desc(&self) -> &str {
        &self.desc
    }

    pub fn instruction(&self) -> &str {
        &self.instruction
    }

    /// 来源徽标文案（`内置规则 / 本机 / 本项目`）。
    pub fn source_label(&self) -> &'static str {
        match self.source {
            SkillSource::Builtin => tr("内置规则", "Built-in"),
            SkillSource::Local => tr("全局技能库", "Global library"),
            SkillSource::Project => tr("本项目", "This project"),
        }
    }
}

/// 内置技能表的一条（文案是 (中文, English) 两套，渲染时按当前语言取）。
struct BuiltinSkill {
    id: &'static str,
    name: (&'static str, &'static str),
    desc: (&'static str, &'static str),
    instruction: (&'static str, &'static str),
    hue: u32,
}

/// 内置规则技能表：不下载也能用的地板。前六条是**规则**（代码规则 / 逻辑优化 /
/// 命名与边界 / 函数拆分 / 性能自查 / 变更自查），接着四条是设计能力的做法，
/// 倒数第二条是排查线上问题时查库的做法：先找 MCP 数据库工具，没有才读 `.env`
/// 连接串直连，最后一条是给预览 WebView 注入脚本并取回结果的客户端做法（这两条
/// 不默认捆绑，`/` 引用或在下拉里勾上才生效）。
const BUILTIN_SKILLS: &[BuiltinSkill] = &[
    BuiltinSkill {
        id: "code-rules",
        name: ("代码规则", "Code rules"),
        desc: ("改代码前先读规则：风格、约定与禁区", "Read the rules first: style, conventions, red lines"),
        instruction: (
            "代码规则：改动前先读项目里既有的约定（AGENTS.md / README / 相邻代码），沿用它的风格与命名，不要引入新的写法；不确定的地方先看同目录的现有实现。",
            "Code rules: before changing anything, read the project's existing conventions (AGENTS.md / README / neighbouring code) and follow its style and naming instead of inventing a new one; when unsure, read the existing implementation in the same folder first.",
        ),
        hue: theme::BRAND,
    },
    BuiltinSkill {
        id: "logic-opt",
        name: ("逻辑优化规则", "Logic optimisation"),
        desc: ("合并重复分支、理顺条件与数据流", "Merge duplicate branches, straighten conditions and data flow"),
        instruction: (
            "逻辑优化规则：优先消除重复分支与嵌套，把条件收敛成单一出口，保持行为完全一致再动手；不要顺手改掉与本次需求无关的逻辑。",
            "Logic optimisation: remove duplicate branches and nesting, collapse conditions to a single exit, and only after behaviour is proven identical; do not rewrite logic unrelated to the request.",
        ),
        hue: theme::VIOLET,
    },
    BuiltinSkill {
        id: "naming",
        name: ("命名与边界", "Naming and boundaries"),
        desc: ("名字说清意图，边界条件显式处理", "Names state intent; edge cases handled explicitly"),
        instruction: (
            "命名与边界：名字说清意图而不是类型；空值、越界、并发与失败路径要显式处理，不要用默认值悄悄兜住。",
            "Naming and boundaries: names state intent rather than type; handle empty, out-of-range, concurrent and failing paths explicitly instead of silently defaulting them.",
        ),
        hue: theme::GREEN,
    },
    BuiltinSkill {
        id: "decompose",
        name: ("函数拆分", "Function decomposition"),
        desc: ("一个大函数拆成几件说得清的小事", "Split one big function into a few well-named jobs"),
        instruction: (
            "函数拆分：一个函数只做一件说得清的事，超过一屏就按「读 / 算 / 写」拆开，参数用结构体收拢，不要传一串布尔开关。",
            "Function decomposition: one function does one nameable job; past a screen, split it into read / compute / write, group parameters into a struct and avoid boolean flag chains.",
        ),
        hue: theme::AMBER_INK,
    },
    BuiltinSkill {
        id: "perf-review",
        name: ("性能自查", "Performance review"),
        desc: ("先看热路径与重复分配，再动手优化", "Look at hot paths and repeated allocation before optimising"),
        instruction: (
            "性能自查：先指出真正的热路径（每帧 / 每次请求 / 每次敲键都被调用到的地方）与重复分配，再决定要不要优化；没有量测数据就不要宣称变快。",
            "Performance review: name the real hot path (what runs per frame / per request / per keystroke) and repeated allocation before optimising; never claim a speed-up without a measurement.",
        ),
        hue: theme::RAIL,
    },
    BuiltinSkill {
        id: "self-review",
        name: ("变更自查", "Self review"),
        desc: ("交付前过一遍改动与风险", "Review the change and its risks before handing over"),
        instruction: (
            "变更自查：交付前过一遍改动，指出风险点与未覆盖的情况。",
            "Self review: go through the change before handing over and call out risks and uncovered cases.",
        ),
        hue: theme::VIOLET,
    },
    BuiltinSkill {
        id: "design-draft",
        name: ("设计稿产出", "Design drafts"),
        desc: ("先出 html 界面稿再谈实现", "Write the html UI mock before any code"),
        instruction: (
            "设计稿产出：文件名用用户的语言（中文用户出中文名，如 `导出面板-v1.html`；只有 `-vN` 版号与 `.html` 扩展名是 ASCII）。先写单文件 HTML 界面稿（示例数据写死在页面里、明暗两套），写完用 request_confirmation 弹出确认弹窗（选项：「开始实现」「确认需求」「不实现」），选「开始实现」后才进入实现；要不要另出 md 需求稿自己判断。",
            "Design drafts: name the file in the user's language (only the `-vN` suffix and the `.html` extension stay ASCII). Write a single-file HTML UI mock first (sample data hardcoded, light and dark variants), then call request_confirmation with the options 「开始实现」「确认需求」「不实现」; implementation starts only after 开始实现 is picked. A markdown requirements note is optional, your own call.",
        ),
        hue: theme::VIOLET,
    },
    BuiltinSkill {
        id: "design-preview",
        name: ("效果预览", "Effect preview"),
        desc: ("生成可点击的 html 预览页，点开才显示", "Generate a clickable html preview page, opened on click"),
        instruction: (
            "效果预览：把设计稿落成可点击的 html 预览页，稿子在对话里点一下才打开，不自动抢用户的界面。",
            "Effect preview: turn the draft into a clickable html preview page; the user clicks it in the chat to open it — the client never switches the screen onto it by itself.",
        ),
        hue: theme::BRAND,
    },
    BuiltinSkill {
        id: "layout",
        name: ("页面布局", "Layout"),
        desc: ("栅格、间距与信息层级", "Grid, spacing and hierarchy"),
        instruction: (
            "页面布局：明确栅格、间距与信息层级，给出具体尺寸而不是形容词。",
            "Layout: pin down grid, spacing and information hierarchy with concrete sizes rather than adjectives.",
        ),
        hue: theme::GREEN,
    },
    BuiltinSkill {
        id: "palette",
        name: ("配色方案", "Color system"),
        desc: ("主色、中性色与状态色", "Primary, neutral and state colors"),
        instruction: (
            "配色方案：给出主色、中性色与状态色（成功 / 警告 / 错误），并说明对比度。",
            "Color system: give primary, neutral and state colors (success / warning / error) and state their contrast.",
        ),
        hue: theme::AMBER,
    },
    BuiltinSkill {
        id: "db-query",
        name: ("数据库排查", "Database troubleshooting"),
        desc: (
            "优先用 MCP 工具查库，没有 MCP 才读 .env 直连：默认只读、不回显凭据",
            "Prefer a database MCP tool; fall back to the .env URL: read-only by default, no secrets echoed",
        ),
        instruction: (
            "数据库排查：先找现成的 MCP 数据库工具——看本轮可用工具里有没有 MCP 数据库 server 提供的查询 / 执行工具\
             （postgres / mysql / sqlite / clickhouse 等，工具名或说明里带 mcp、sql、query、database），\
             也看一眼项目或用户配置里的 MCP 配置（`.mcp.json`、`.aiapp/mcp.json`、`~/.aiapp/mcp.json`）。\
             有就用它查，并在回答里说一句「用 MCP 查的」；只有确实没有 MCP 数据库工具时，才回落到下面的直连做法。\
             直连：连接串从环境变量或项目根 `.env` 的 `DATABASE_URL=` 读（值里 `#` 之后是注释，先切掉），\
             直接用 `psql \"$DATABASE_URL\"` 连，让 libpq 自己解析 URI——不要用 sed 拆密码再 `export PGPASSWORD`，\
             也不要把连接串 / 密码 echo 出来或写进临时脚本。查询默认只读：\
             `PGOPTIONS='-c default_transaction_read_only=on -c statement_timeout=15000' psql \"$DATABASE_URL\" -A -F'|' -c \"…\"`；\
             写库前先把 SQL 与影响范围讲清楚、等用户明确同意，写的时候才关掉只读。\
             表结构先查 `information_schema.columns`；结果先 `count(*)` 再加 `limit`，不要 `select *` 全表。\
             `.env` 里有多个库（主库 / 中金库…）时先确认要连的是哪一个，不要猜。\
             命令被安全拦截时换合规写法，不要要求绕开黑名单。",
            "Database troubleshooting: first look for a ready-made MCP database tool — check the tools available this turn for query / execute tools exposed by an MCP database server (postgres / mysql / sqlite / clickhouse …, tool name or description containing mcp, sql, query or database), and check the MCP configuration in the project or user config (`.mcp.json`, `.aiapp/mcp.json`, `~/.aiapp/mcp.json`). If one exists, use it and say so in the reply (\"queried via MCP\"); only when there is genuinely no MCP database tool, fall back to the direct path below. Direct: read the connection string from the environment or `DATABASE_URL=` in the project's `.env` (strip the `#` comment that follows the value), then connect with `psql \"$DATABASE_URL\"` so libpq parses the URI — do not split the password with sed and `export PGPASSWORD`, and never echo the URL / password or write them into a temp script. Queries are read-only by default: `PGOPTIONS='-c default_transaction_read_only=on -c statement_timeout=15000' psql \"$DATABASE_URL\" -A -F'|' -c \"…\"`; before any write, spell out the SQL and its blast radius and wait for the user's explicit agreement, switching read-only off only then. Look up columns via `information_schema.columns` first; `count(*)` and add a `limit` instead of `select *` on the whole table. When `.env` holds several databases (primary / secondary …), confirm which one before connecting rather than guessing. If a command is blocked by the safety check, rewrite it compliantly instead of asking for the blocklist to be lifted.",
        ),
        hue: theme::AMBER_INK,
    },
    BuiltinSkill {
        id: "webview-inject",
        name: ("WebView 注入脚本", "WebView script injection"),
        desc: (
            "给预览 WebView 注入脚本、取回页面数据（gpui-webview / wry 的做法）",
            "Inject a script into the preview WebView and read page data back (gpui-webview / wry recipe)",
        ),
        instruction: (
            "WebView 注入脚本：aiapp-client/crates/desktop 的预览面板用 gpui-webview 1.1.0（依赖 wry 0.57），\
             做「选元素 / 读页面 / 操作页面」时按这个来：动手前先读 `src/preview/mod.rs` 里 `WebView::build` 的调用点。\
             1) 构建时注入与收消息——`gpui_webview::WebView::build(builder, window, cx)` 直接收 `wry::WebViewBuilder`，\
             可以先 `wry::WebViewBuilder::new().with_initialization_script(js).with_ipc_handler(|req| …)` 再传进去，\
             页面里用 `window.ipc.postMessage(...)` 发回 Rust（初始化脚本每次导航自动生效）；\
             2) 运行时执行——`WebView::raw()` 给出 `&wry::WebView`，有 `evaluate_script(&str)` 与\
             `evaluate_script_with_callback(js, |String|)`（返回值序列化成 JSON 字符串送进 callback，\
             callback 是 `Fn(String) + Send + 'static`）；\
             3) desktop 这个 crate 目前没有异步通道依赖，callback 的结果要自己转回 GPUI 的 UI 线程（加一个通道或轮询）；\
             4) 大 payload（含 outerHTML）走 IPC 时自己做截断；\
             5) 高亮 / 拾取层必须画在页面内，不要用 GPUI 浮层——原生子视图盖不住。",
            "WebView injection: the preview panel in aiapp-client/crates/desktop uses gpui-webview 1.1.0 (wry 0.57). \
             Recipe for element picking / reading / driving a page — start by reading the `WebView::build` call site in \
             `src/preview/mod.rs`. 1) Inject and receive at build time: `gpui_webview::WebView::build(builder, window, cx)` \
             takes a `wry::WebViewBuilder`, so build it with \
             `wry::WebViewBuilder::new().with_initialization_script(js).with_ipc_handler(|req| …)` first; the page posts back \
             with `window.ipc.postMessage(...)` (the init script re-runs on every navigation). \
             2) Run at runtime: `WebView::raw()` yields `&wry::WebView`, which has `evaluate_script(&str)` and \
             `evaluate_script_with_callback(js, |String|)` (the return value arrives as a JSON string; the callback is \
             `Fn(String) + Send + 'static`). 3) The crate has no async channel dependency today, so hop the callback result \
             back onto the GPUI UI thread yourself (add a channel or poll). 4) Truncate large payloads (outerHTML) before \
             sending them over IPC. 5) Draw the highlight / picker overlay inside the page: GPUI overlays cannot cover the \
             native child view.",
        ),
        hue: theme::BRAND,
    },
];

fn builtin_skill(entry: &BuiltinSkill) -> Skill {
    Skill {
        id: entry.id.to_string(),
        name: tr(entry.name.0, entry.name.1).to_string(),
        desc: tr(entry.desc.0, entry.desc.1).to_string(),
        instruction: tr(entry.instruction.0, entry.instruction.1).to_string(),
        source: SkillSource::Builtin,
        hue: entry.hue,
    }
}

/// 按 id 找一项内置技能。
pub fn builtin(id: &str) -> Option<Skill> {
    BUILTIN_SKILLS
        .iter()
        .find(|entry| entry.id == id)
        .map(builtin_skill)
}

/// 全部内置技能（`/` 候选的「内置规则」分组）。
pub fn builtin_all() -> Vec<Skill> {
    BUILTIN_SKILLS.iter().map(builtin_skill).collect()
}

/// 本机技能目录：`~/.aiapp/skills/`（测试用 `AIAPP_SKILLS_DIR` 指到临时目录）。
pub fn skills_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIAPP_SKILLS_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    crate::core::prefs::home_dir().join(".aiapp").join("skills")
}

/// 本机技能目录的扫描结果：技能 + 解析失败的目录名（用于候选层底部示警）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalScan {
    pub skills: Vec<Skill>,
    pub problems: Vec<String>,
}

/// 项目自己的技能目录：`<root>/.aiapp/skills/`（沉淀函数写这里，删掉即回到现状）。
pub fn project_skills_dir(root: &Path) -> PathBuf {
    root.join(".aiapp").join("skills")
}

/// 扫描本机技能目录（按目录内容缓存 2 秒，避免每次敲键都读盘）。
pub fn local_skills() -> LocalScan {
    let dir = skills_dir();
    cached_scan(&LOCAL_CACHE, dir, SkillSource::Local)
}

/// 扫描一个项目自己的技能目录（`<root>/.aiapp/skills/`）。缓存键含目录的修改时间：
/// 别的线程（agent 线程）刚写完一个新技能包，这边下一次调用就能看到，
/// 不必等 2 秒 TTL 过去。
pub fn project_skills(root: &Path) -> LocalScan {
    cached_scan(&PROJECT_CACHE, project_skills_dir(root), SkillSource::Project)
}

/// 项目 key 是不是远程项目（`ssh://<host>/<dir>`）。
pub fn is_remote_project_key(key: &str) -> bool {
    key.starts_with("ssh://")
}

/// 项目自己的技能包：`project_key` 是本地项目根（扫 `<根>/.aiapp/skills/`）或远程项目
/// key（`ssh://<host>/<dir>`，读 SSH 扫一次的缓存）。
pub fn project_skills_for(project_key: &str) -> LocalScan {
    if is_remote_project_key(project_key) {
        return remote_project_skills(project_key);
    }
    project_skills(Path::new(project_key))
}

/// 远程项目的技能包在远端主机上，本地读不到：SSH 扫一次的结果按项目 key 缓存在这里
/// （远端工作区刷新 / 打开项目详情时扫，沉淀写入与撤销时增量改）。
static REMOTE_PROJECT_SKILLS: OnceLock<Mutex<HashMap<String, LocalScan>>> = OnceLock::new();

fn remote_cache() -> &'static Mutex<HashMap<String, LocalScan>> {
    REMOTE_PROJECT_SKILLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 远程项目的项目 key：`ssh://<host_name>/<dir>`（与 `WorkspaceTarget::project_key` 一致）。
fn remote_project_key(target: &RemoteTarget) -> String {
    target.project_key()
}

/// 缓存的远程项目技能包；还没扫过就是空的。
pub fn remote_project_skills(key: &str) -> LocalScan {
    remote_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(key).cloned())
        .unwrap_or_default()
}

/// 这个远程项目的技能包扫过没有（区分「扫过但没有技能」与「还没扫过」）。
pub fn remote_project_skills_loaded(key: &str) -> bool {
    remote_cache()
        .lock()
        .map(|cache| cache.contains_key(key))
        .unwrap_or(false)
}

/// 记下远程项目的技能包列表（SSH 扫完写进来）。
pub fn cache_remote_project_skills(key: &str, scan: LocalScan) {
    if let Ok(mut cache) = remote_cache().lock() {
        cache.insert(key.to_string(), scan);
    }
}

/// 把远端取回的技能包文件（`SKILL.md` / `skill.json`）解析成技能列表：一个目录一份技能，
/// `SKILL.md` 优先于 `skill.json`；两份都解析不出来就在 `problems` 里点名。
fn parse_remote_skill_files(files: &[RemoteSkillFile]) -> LocalScan {
    let mut scan = LocalScan::default();
    let mut ids: Vec<&str> = Vec::new();
    for file in files {
        if !ids.iter().any(|id| *id == file.id.as_str()) {
            ids.push(file.id.as_str());
        }
    }
    for id in ids {
        let markdown = files
            .iter()
            .find(|file| file.id == id && file.file == "SKILL.md")
            .and_then(|file| parse_skill_md(id, &file.content));
        let json = || {
            files
                .iter()
                .find(|file| file.id == id && file.file == "skill.json")
                .and_then(|file| parse_skill_json(id, &file.content))
        };
        match markdown.or_else(json) {
            Some(skill) => scan.skills.push(Skill {
                source: SkillSource::Project,
                ..skill
            }),
            None => scan.problems.push(id.to_string()),
        }
    }
    scan
}

/// 扫远端项目自己的技能包（一次 SSH）并写进缓存。
pub fn scan_remote_project_skills(target: &RemoteTarget) -> Result<LocalScan, String> {
    let files = crate::remote::ssh::read_remote_skill_files(
        &target.host,
        target.password.as_deref(),
        &target.dir,
    )?;
    let scan = parse_remote_skill_files(&files);
    cache_remote_project_skills(&remote_project_key(target), scan.clone());
    Ok(scan)
}

/// 远端项目的技能包：缓存里没有就先扫一次。扫不到（连不上 / 主机配置没了）就当没有，
/// 不让技能列表把对话带崩。（没扫成不写缓存，下次调用还会再试。）
pub fn ensure_remote_project_skills(target: &RemoteTarget) -> LocalScan {
    let key = remote_project_key(target);
    if remote_project_skills_loaded(&key) {
        return remote_project_skills(&key);
    }
    scan_remote_project_skills(target).unwrap_or_default()
}

/// `SKILL.md` 的正文：front-matter（`name` / `description`）+ 做法说明。本地写盘与
/// 远端写盘共用同一份格式。
pub fn skill_md_text(name: &str, desc: &str, body: &str) -> String {
    format!(
        "---\nname: {}\ndescription: {}\n---\n{}\n",
        one_line(name),
        one_line(desc),
        body.trim()
    )
}

/// 技能包目录名 / 远端路径里的一个片段：空的、带路径分隔符或 `.` 开头的一律不收。
fn validate_skill_id(id: &str) -> Result<&str, String> {
    let id = id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.starts_with('.') {
        return Err(crate::trf!("无效的技能包名：{id}", "Invalid skill id: {id}"));
    }
    Ok(id)
}

/// 写一个远端项目自己的技能包：`<远端目录>/.aiapp/skills/<id>/SKILL.md`，写完更新缓存。
pub fn write_remote_project_skill(
    target: &RemoteTarget,
    id: &str,
    name: &str,
    desc: &str,
    body: &str,
) -> Result<(), String> {
    let id = validate_skill_id(id)?;
    let rel = format!(".aiapp/skills/{id}/SKILL.md");
    let text = skill_md_text(name, desc, body);
    crate::remote::ssh::write_remote_file(
        &target.host,
        target.password.as_deref(),
        &target.dir,
        &rel,
        &text,
    )?;
    // 远端项目的技能列表是缓存来的：写完不更新，`/` 候选与项目详情还是旧列表。
    let skill = Skill {
        id: id.to_string(),
        name: one_line(name),
        desc: one_line(desc),
        instruction: body.trim().to_string(),
        source: SkillSource::Project,
        hue: theme::VIOLET,
    };
    if let Ok(mut cache) = remote_cache().lock() {
        let scan = cache.entry(remote_project_key(target)).or_default();
        scan.skills.retain(|existing| existing.id != id);
        scan.problems.retain(|problem| problem != id);
        scan.skills.push(skill);
    }
    Ok(())
}

/// 删掉远端项目的一个技能包目录，删完更新缓存。
pub fn remove_remote_project_skill(target: &RemoteTarget, id: &str) -> Result<(), String> {
    let id = validate_skill_id(id)?;
    crate::remote::ssh::remove_remote_skill_dir(
        &target.host,
        target.password.as_deref(),
        &target.dir,
        id,
    )?;
    if let Ok(mut cache) = remote_cache().lock() {
        if let Some(scan) = cache.get_mut(&remote_project_key(target)) {
            scan.skills.retain(|skill| skill.id != id);
            scan.problems.retain(|problem| problem != id);
        }
    }
    Ok(())
}

/// 技能目录扫描缓存：`(目录, 目录修改时间, 写入时刻, 代号, 扫描结果)`。
type ScanCache = RefCell<Option<(PathBuf, Option<SystemTime>, Instant, u64, LocalScan)>>;

thread_local! {
    static LOCAL_CACHE: ScanCache = const { RefCell::new(None) };
    static PROJECT_CACHE: ScanCache = const { RefCell::new(None) };
}

/// 缓存代号：`invalidate()` 自增一次，之前缓存的扫描结果就不再算命中。
static CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 技能缓存失效：写 / 删过技能包之后调用。只清当前线程（UI 线程）的缓存；别的
/// 线程靠目录修改时间 + TTL 自己失效。
pub fn invalidate() {
    CACHE_EPOCH.fetch_add(1, Ordering::Relaxed);
}

fn cached_scan(cache: &'static std::thread::LocalKey<ScanCache>, dir: PathBuf, source: SkillSource) -> LocalScan {
    const TTL: Duration = Duration::from_secs(2);
    let stamp = dir_stamp(&dir);
    let epoch = CACHE_EPOCH.load(Ordering::Relaxed);
    let hit = cache.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(path, at_stamp, at, built_at, _)| {
                *path == dir
                    && *at_stamp == stamp
                    && *built_at == epoch
                    && at.elapsed() < TTL
            })
            .map(|(_, _, _, _, scan)| scan.clone())
    });
    if let Some(scan) = hit {
        return scan;
    }
    let scan = scan_dir(&dir, source);
    cache.with(|slot| {
        *slot.borrow_mut() = Some((dir, stamp, Instant::now(), epoch, scan.clone()));
    });
    scan
}

/// 目录的修改时间（读不到就是 `None`），用来判断缓存还新不新鲜。
fn dir_stamp(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).ok()?.modified().ok()
}

/// 扫一个技能目录：每个子目录是一个技能包，认 `SKILL.md` 与 `skill.json`。
pub fn scan_local_dir(dir: &Path) -> LocalScan {
    scan_dir(dir, SkillSource::Local)
}

fn scan_dir(dir: &Path, source: SkillSource) -> LocalScan {
    let mut scan = LocalScan::default();
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        // 目录不存在就等于「还没有技能」，不算错误。
        return scan;
    };
    let mut dirs: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    for path in dirs {
        let id = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if id.is_empty() || id.starts_with('.') {
            continue;
        }
        match load_skill_dir(&id, &path, source) {
            Some(skill) => scan.skills.push(skill),
            None => scan.problems.push(id),
        }
    }
    scan
}

/// 读一个技能包目录：`SKILL.md`（front-matter + 正文）优先，其次 `skill.json`。
fn load_skill_dir(id: &str, dir: &Path, source: SkillSource) -> Option<Skill> {
    let md = dir.join("SKILL.md");
    if let Ok(raw) = std::fs::read_to_string(&md) {
        if let Some(skill) = parse_skill_md(id, &raw) {
            return Some(Skill {
                source,
                ..skill
            });
        }
    }
    let json = dir.join("skill.json");
    if let Ok(raw) = std::fs::read_to_string(&json) {
        if let Some(skill) = parse_skill_json(id, &raw) {
            return Some(Skill {
                source,
                ..skill
            });
        }
    }
    None
}

/// 解析 `SKILL.md`：开头的 `---` 包起来的是 front-matter（`key: value`），
/// 剩下的正文当做法说明（front-matter 里给了 `instruction` 就用它）。
fn parse_skill_md(id: &str, raw: &str) -> Option<Skill> {
    let mut name = String::new();
    let mut desc = String::new();
    let mut instruction = String::new();
    let mut body = String::new();
    let mut lines = raw.lines().peekable();
    if lines.peek().map(|line| line.trim() == "---").unwrap_or(false) {
        lines.next();
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed == "---" {
                break;
            }
            if let Some((key, value)) = trimmed.split_once(':') {
                let value = value.trim().trim_matches('"').trim_matches('\'').to_string();
                match key.trim() {
                    "name" => name = value,
                    "description" | "desc" => desc = value,
                    "instruction" => instruction = value,
                    _ => {}
                }
            }
        }
    } else {
        // 没有 front-matter：整份文件都是正文。
        body.push_str(raw);
    }
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    let body = body.trim().to_string();
    if instruction.is_empty() {
        instruction = body.clone();
    }
    if name.is_empty() && desc.is_empty() && instruction.is_empty() {
        return None;
    }
    if name.is_empty() {
        name = id.to_string();
    }
    if desc.is_empty() {
        desc = first_line(&instruction);
    }
    Some(Skill {
        id: id.to_string(),
        name,
        desc,
        instruction,
        source: SkillSource::Local,
        hue: theme::VIOLET,
    })
}

/// 解析 `skill.json`：`{"name": "", "description": "", "instruction": ""}`。
fn parse_skill_json(id: &str, raw: &str) -> Option<Skill> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let text = |key: &str| -> String {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let name = text("name");
    let desc = {
        let desc = text("description");
        if desc.is_empty() { text("desc") } else { desc }
    };
    let instruction = text("instruction");
    if name.is_empty() && desc.is_empty() && instruction.is_empty() {
        return None;
    }
    let instruction = if instruction.is_empty() { desc.clone() } else { instruction };
    let name = if name.is_empty() { id.to_string() } else { name };
    let desc = if desc.is_empty() { first_line(&instruction) } else { desc };
    Some(Skill {
        id: id.to_string(),
        name,
        desc,
        instruction,
        source: SkillSource::Local,
        hue: theme::VIOLET,
    })
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut out: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        out.push('…');
    }
    out
}

/// 按 id 找一项技能：内置表 → 本机技能目录（项目分配只是筛选，技能包本身还在
/// 本机目录或内置表里，所以这里不需要项目上下文）。
pub fn lookup(id: &str) -> Option<Skill> {
    if let Some(skill) = builtin(id) {
        return Some(skill);
    }
    local_skills()
        .skills
        .into_iter()
        .find(|skill| skill.id == id)
}

/// 带项目上下文的查找：项目自己的技能（`<项目 key>/.aiapp/skills/`）优先，其次内置表，
/// 最后本机技能目录。`project_key == None` 时与 [`lookup`] 一致。
pub fn lookup_in(project_key: Option<&str>, id: &str) -> Option<Skill> {
    if let Some(key) = project_key {
        if !key.trim().is_empty() {
            if let Some(skill) = project_skills_for(key)
                .skills
                .into_iter()
                .find(|skill| skill.id == id)
            {
                return Some(skill);
            }
        }
    }
    lookup(id)
}

/// 写一个本地项目自己的技能包：`<root>/.aiapp/skills/<id>/SKILL.md`
/// （front-matter `name` / `description` + 正文）。写完让扫描缓存失效。
/// 远程项目的技能包走 [`write_remote_project_skill`]。
pub fn write_project_skill(
    root: &Path,
    id: &str,
    name: &str,
    desc: &str,
    body: &str,
) -> Result<PathBuf, String> {
    if is_remote_project_key(&root.to_string_lossy()) {
        return Err(tr(
            "远程项目的技能包要写到远端，不能写本地目录",
            "A remote project's skill belongs on the remote host, not a local folder",
        )
        .to_string());
    }
    let id = validate_skill_id(id)?;
    let dir = project_skills_dir(root).join(id);
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let path = dir.join("SKILL.md");
    let text = skill_md_text(name, desc, body);
    std::fs::write(&path, text).map_err(|err| err.to_string())?;
    invalidate();
    Ok(path)
}

/// 删掉一个项目自己的技能包（`<root>/.aiapp/skills/<id>` 整个目录）。目录不存在
/// 也算删成功（撤销时可能已经被删过了）。
pub fn remove_project_skill(root: &Path, id: &str) -> Result<(), String> {
    if id.trim().is_empty() || id.contains('/') || id.contains('\\') || id.starts_with('.') {
        return Err(format!("invalid skill id: {id}"));
    }
    let dir = project_skills_dir(root).join(id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    // 目录空了就把 `.aiapp/skills` 也收掉（`.aiapp` 里可能还有别的东西，留给它）。
    let _ = std::fs::remove_dir(project_skills_dir(root));
    invalidate();
    Ok(())
}

/// front-matter 的一行值：去掉换行（换行会破坏 `key: value` 的解析）。
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 项目分配给这个项目的技能 id（`<root>/aiapp.json` 的 `skills` 数组）。
pub fn project_skill_ids(root: &Path) -> Vec<String> {
    let path = root.join("aiapp.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(list) = value.get("skills").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if let Some(id) = item.as_str() {
            let id = id.trim();
            if !id.is_empty() && !out.iter().any(|existing| existing == id) {
                out.push(id.to_string());
            }
        }
    }
    out
}

/// 合并后的技能目录：`/` 候选与引用解析都读它。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    /// 本项目自建 → 本项目分配 → 内置规则 → 本机技能，按 id 去重。
    pub skills: Vec<Skill>,
    /// 解析失败 / 找不到的技能（候选层底部示警）。
    pub problems: Vec<String>,
}

/// 组装技能目录：本项目自建的技能包排最前，其次本项目分配，接着内置规则，最后
/// 本机技能目录。`project_key` 是本地项目根或远程项目 key（`ssh://host/dir`）。
pub fn catalog(project_key: Option<&str>) -> SkillCatalog {
    let mut catalog = SkillCatalog::default();
    let mut seen: Vec<String> = Vec::new();
    if let Some(key) = project_key {
        if !key.trim().is_empty() {
            // 项目自己的技能包（`<root>/.aiapp/skills/`，远程项目是 SSH 缓存）：
            // 自动属于本项目，排在 aiapp.json 分配的技能之前。
            let own = project_skills_for(key);
            for skill in own.skills {
                seen.push(skill.id.clone());
                catalog.skills.push(skill);
            }
            catalog.problems.extend(own.problems);
            // 分配技能写在 `<root>/aiapp.json`：远程项目读不到这份文件，跳过这一段。
            if !is_remote_project_key(key) {
                for id in project_skill_ids(Path::new(key)) {
                    if seen.iter().any(|existing| existing == &id) {
                        continue;
                    }
                    match lookup(&id) {
                        Some(mut skill) => {
                            skill.source = SkillSource::Project;
                            seen.push(skill.id.clone());
                            catalog.skills.push(skill);
                        }
                        None => catalog.problems.push(id),
                    }
                }
            }
        }
    }
    for skill in builtin_all() {
        if seen.iter().any(|id| id == &skill.id) {
            continue;
        }
        seen.push(skill.id.clone());
        catalog.skills.push(skill);
    }
    let local = local_skills();
    for skill in local.skills {
        if seen.iter().any(|id| id == &skill.id) {
            continue;
        }
        seen.push(skill.id.clone());
        catalog.skills.push(skill);
    }
    catalog.problems.extend(local.problems);
    catalog
}

/// `/` 出现在开头或空白 / 左括号 / 逗号之后才算技能引用（`https://…` 不算）。
pub fn skill_starts_at(chars: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let prev = chars[index - 1];
    prev.is_whitespace() || matches!(prev, '(' | '（' | '[' | '【' | '，' | ',' | '：' | ':' | '、')
}

/// 输入框里正在敲的那个 `/`：文本以 `/<查询>` 结尾时返回 `/` 的字符下标与查询串
/// （用于弹出技能候选）；没有正在敲的 `/` 返回 `None`。
///
/// 紧跟 `@` 的 `/`（`@src/app/` 这种路径）不算技能触发。
pub fn skill_ref_query(text: &str) -> Option<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = chars.len();
    while index > 0 {
        let ch = chars[index - 1];
        if ch == '/' {
            let start = index - 1;
            if !skill_starts_at(&chars, start) {
                return None;
            }
            let query: String = chars[start + 1..].iter().collect();
            if query.chars().any(char::is_whitespace) {
                return None;
            }
            return Some((start, query));
        }
        if ch.is_whitespace() {
            return None;
        }
        index -= 1;
    }
    None
}

/// 从一条消息里解析出用 `/技能名` 引用到的技能 id（去重、按出现顺序）。
///
/// 技能名可能带空格 / 中文：优先按目录里的整名匹配（长名优先），其次取到下一个
/// 空白前；解析不到 id 的引用保留在正文里、直接跳过。
pub fn extract_skill_refs(text: &str, catalog: &[Skill]) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '/' || !skill_starts_at(&chars, index) {
            index += 1;
            continue;
        }
        let rest: String = chars[index + 1..].iter().collect();
        let mut matched: Option<&Skill> = None;
        let mut matched_len = 0usize;
        for skill in catalog {
            let name = skill.name.trim();
            if name.is_empty() || !rest.starts_with(name) {
                continue;
            }
            // 名字后面得是空白 / 标点 / 结尾，不能是 `代码规则X` 这种半截。
            let after = rest[name.len()..].chars().next();
            let boundary = match after {
                None => true,
                Some(ch) => !(ch.is_alphanumeric() || ch == '-' || ch == '_'),
            };
            if boundary && name.chars().count() > matched_len {
                matched = Some(skill);
                matched_len = name.chars().count();
            }
        }
        if let Some(skill) = matched {
            if !out.contains(&skill.id) {
                out.push(skill.id.clone());
            }
            index += 1 + matched_len;
            continue;
        }
        // 不是技能名：跳过这一段（到下一个空白前）。
        let mut end = index + 1;
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        index = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_has_the_rule_skills() {
        for id in [
            "code-rules",
            "logic-opt",
            "naming",
            "decompose",
            "perf-review",
            "self-review",
        ] {
            let skill = builtin(id).unwrap_or_else(|| panic!("{id} should exist"));
            assert_eq!(skill.id, id);
            assert!(!skill.name().trim().is_empty(), "{id} needs a name");
            assert!(!skill.desc().trim().is_empty(), "{id} needs a desc");
            assert!(
                !skill.instruction().trim().is_empty(),
                "{id} needs an instruction"
            );
            assert_eq!(skill.source, SkillSource::Builtin);
        }
        assert!(builtin("nope").is_none());
    }

    #[test]
    fn db_query_skill_keeps_the_safe_troubleshooting_practice() {
        let skill = builtin("db-query").expect("db-query should exist");
        assert_eq!(skill.source, SkillSource::Builtin);
        let instruction = skill.instruction();
        for needle in [
            "MCP",
            "DATABASE_URL",
            "default_transaction_read_only=on",
            "information_schema.columns",
        ] {
            assert!(
                instruction.contains(needle),
                "db-query instruction should mention {needle}"
            );
        }
        // MCP 在前、`.env` 直连在后：先找现成的 MCP 数据库工具，没有才回落。
        let mcp_at = instruction.find("MCP").expect("instruction mentions MCP");
        let url_at = instruction
            .find("DATABASE_URL")
            .expect("instruction mentions DATABASE_URL");
        assert!(
            mcp_at < url_at,
            "db-query should try MCP before falling back to DATABASE_URL"
        );
        // 不默认捆绑进任何能力：只在 `/` 引用或在下拉里勾上时生效。
        for capability in [
            crate::chat::Capability::Design,
            crate::chat::Capability::Code,
            crate::chat::Capability::Plain,
        ] {
            assert!(!capability.skill_ids().contains(&"db-query"));
        }
    }

    #[test]
    fn webview_inject_skill_keeps_the_client_recipe() {
        let skill = builtin("webview-inject").expect("webview-inject should exist");
        assert_eq!(skill.source, SkillSource::Builtin);
        let instruction = skill.instruction();
        for needle in [
            "with_initialization_script",
            "with_ipc_handler",
            "window.ipc.postMessage",
            "evaluate_script_with_callback",
            "WebView::raw()",
        ] {
            assert!(
                instruction.contains(needle),
                "webview-inject instruction should mention {needle}"
            );
        }
        // 客户端专属做法，不默认捆绑进任何能力：只在 `/` 引用或在下拉里勾上时生效。
        for capability in [
            crate::chat::Capability::Design,
            crate::chat::Capability::Code,
            crate::chat::Capability::Plain,
        ] {
            assert!(!capability.skill_ids().contains(&"webview-inject"));
        }
    }

    #[test]
    fn scans_local_skill_packages_and_reports_broken_ones() {
        let dir = temp_dir("skills-ok");
        let good = dir.join("pdf-export");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("SKILL.md"),
            "---\nname: PDF 导出\ndescription: 导出 PDF\n---\n先读模板再改样式。\n",
        )
        .unwrap();
        let json = dir.join("chart-rules");
        std::fs::create_dir_all(&json).unwrap();
        std::fs::write(
            json.join("skill.json"),
            r#"{"name":"图表规则","description":"图表配色","instruction":"先定轴再定色"}"#,
        )
        .unwrap();
        let broken = dir.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("SKILL.md"), "").unwrap();

        let scan = scan_local_dir(&dir);
        assert_eq!(scan.skills.len(), 2, "two packages parse");
        assert_eq!(scan.problems, vec!["broken".to_string()]);
        let pdf = scan.skills.iter().find(|s| s.id == "pdf-export").unwrap();
        assert_eq!(pdf.name, "PDF 导出");
        assert_eq!(pdf.desc, "导出 PDF");
        assert!(pdf.instruction.contains("先读模板"));
        assert_eq!(pdf.source, SkillSource::Local);
        let chart = scan.skills.iter().find(|s| s.id == "chart-rules").unwrap();
        assert_eq!(chart.name, "图表规则");
        assert_eq!(chart.instruction, "先定轴再定色");

        // 目录不存在 = 本机还没有技能，不算错误。
        let missing = scan_local_dir(&dir.join("nope"));
        assert!(missing.skills.is_empty());
        assert!(missing.problems.is_empty());
    }

    #[test]
    fn project_config_assigns_skills() {
        let root = temp_dir("project-skills");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("aiapp.json"),
            r#"{"skills":["code-rules","logic-opt","code-rules",""]}"#,
        )
        .unwrap();
        assert_eq!(
            project_skill_ids(&root),
            vec!["code-rules".to_string(), "logic-opt".to_string()]
        );
        // 没有配置文件就是没分配。
        assert!(project_skill_ids(&root.join("nope")).is_empty());
    }

    #[test]
    fn project_skill_packages_are_written_scanned_and_removed() {
        let root = temp_dir("project-packages");
        std::fs::create_dir_all(&root).unwrap();
        // 一开始没有 `.aiapp/skills/`：等于这个项目没有自建技能。
        assert!(project_skills(&root).skills.is_empty());

        let path = write_project_skill(
            &root,
            "uniapp-request",
            "uniapp 请求封装",
            "统一走 utils/request",
            "先封装 request，再在页面里调用。",
        )
        .expect("skill written");
        assert!(path.exists());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.starts_with("---\nname: uniapp 请求封装\n"));
        assert!(raw.contains("统一走 utils/request"));

        let scan = project_skills(&root);
        assert_eq!(scan.skills.len(), 1);
        let skill = &scan.skills[0];
        assert_eq!(skill.id, "uniapp-request");
        assert_eq!(skill.name, "uniapp 请求封装");
        assert_eq!(skill.desc, "统一走 utils/request");
        assert!(skill.instruction.contains("先封装 request"));
        assert_eq!(skill.source, SkillSource::Project);

        // 带项目根的查找找得到它，不带根的查找找不到（它不属于全局技能库）。
        let key = root.to_string_lossy().into_owned();
        assert!(lookup_in(Some(key.as_str()), "uniapp-request").is_some());
        assert!(lookup("uniapp-request").is_none());

        // 目录里已经有本项目自建的技能：目录里排最前，且归 Project。
        let catalog = catalog(Some(key.as_str()));
        assert_eq!(catalog.skills.first().map(|s| s.id.as_str()), Some("uniapp-request"));
        assert_eq!(catalog.skills[0].source, SkillSource::Project);
        assert!(catalog.skills.iter().any(|s| s.id == "code-rules"));

        // 删掉技能包：目录跟着没了，查找也找不到。
        remove_project_skill(&root, "uniapp-request").expect("skill removed");
        assert!(!root.join(".aiapp/skills/uniapp-request").exists());
        assert!(project_skills(&root).skills.is_empty());
        assert!(lookup_in(Some(key.as_str()), "uniapp-request").is_none());
        // 删不存在的技能、或带路径的 id：不静默吞掉非法 id。
        assert!(remove_project_skill(&root, "nope").is_ok());
        assert!(remove_project_skill(&root, "../escape").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_ref_query_reads_the_partial_slash() {
        assert_eq!(skill_ref_query("/"), Some((0, String::new())));
        assert_eq!(skill_ref_query("/代码"), Some((0, "代码".to_string())));
        assert_eq!(
            skill_ref_query("先看一下 /code-r"),
            Some((5, "code-r".to_string()))
        );
        // 敲了空格就不再是候选输入。
        assert_eq!(skill_ref_query("/代码规则 "), None);
        // 网址里的 `//` 不触发。
        assert_eq!(skill_ref_query("https://aiapp.dev"), None);
        // 路径里的 `/` 也不触发。
        assert_eq!(skill_ref_query("@src/app/"), None);
        assert_eq!(skill_ref_query("普通文本"), None);
    }

    #[test]
    fn extract_skill_refs_matches_names_in_the_catalog() {
        let catalog = builtin_all();
        let refs = extract_skill_refs("按 /代码规则 和 /逻辑优化规则 看一下", &catalog);
        assert_eq!(refs, vec!["code-rules".to_string(), "logic-opt".to_string()]);
        // 重复引用只记一次。
        assert_eq!(
            extract_skill_refs("/代码规则 再看 /代码规则", &catalog),
            vec!["code-rules".to_string()]
        );
        // 不存在的技能：跳过，不报错。
        assert!(extract_skill_refs("/不存在的技能 看一下", &catalog).is_empty());
        // 网址不算引用。
        assert!(extract_skill_refs("看 https://example.com/x", &catalog).is_empty());
        // 名字后面紧跟别的字不算命中。
        assert!(extract_skill_refs("/代码规则X", &catalog).is_empty());
    }

    #[test]
    fn remote_project_skills_come_from_the_ssh_scan_cache() {
        // 远端项目（`ssh://host/dir`）：技能包读 SSH 扫描缓存，不读本地目录。
        // （用独有的项目 key：技能缓存是进程级的，别和别的测试撞上。）
        let key = "ssh://dev-box/home/dev/skill-cache-test";
        assert!(project_skills_for(key).skills.is_empty());
        assert!(!remote_project_skills_loaded(key));

        let files = vec![
            RemoteSkillFile {
                id: "req".to_string(),
                file: "SKILL.md".to_string(),
                content: "---\nname: 请求封装\ndescription: 统一走 utils/request\n---\n统一走 utils/request\n".to_string(),
            },
            // 同一目录里的 skill.json 被 SKILL.md 压过一头，不重复成两份技能。
            RemoteSkillFile {
                id: "req".to_string(),
                file: "skill.json".to_string(),
                content: "{\"name\":\"旧的\",\"instruction\":\"旧的\"}".to_string(),
            },
            RemoteSkillFile {
                id: "broken".to_string(),
                file: "SKILL.md".to_string(),
                content: "---\n---\n".to_string(),
            },
        ];
        let scan = parse_remote_skill_files(&files);
        assert_eq!(scan.skills.len(), 1);
        assert_eq!(scan.skills[0].id, "req");
        assert_eq!(scan.skills[0].name, "请求封装");
        assert_eq!(scan.skills[0].source, SkillSource::Project);
        assert!(scan.problems.contains(&"broken".to_string()));

        cache_remote_project_skills(key, scan);
        assert!(remote_project_skills_loaded(key));
        assert_eq!(project_skills_for(key).skills.len(), 1);

        // 带项目 key 的查找按 id 找得到远端技能；不带 key 找不到（它不属于全局技能库）。
        assert!(lookup_in(Some(key), "req").is_some());
        assert!(lookup_in(None, "req").is_none());
        // `/` 候选里它排在前面，并且归本项目；aiapp.json 分配（本地文件）在远程项目跳过。
        let catalog = catalog(Some(key));
        assert_eq!(catalog.skills.first().map(|s| s.id.as_str()), Some("req"));
        assert_eq!(catalog.skills[0].source, SkillSource::Project);
        assert!(catalog.skills.iter().any(|s| s.id == "code-rules"));
        // 远程项目 key 传给本地写盘函数：直接拒，不会在本地建出 `ssh:/...` 目录。
        assert!(write_project_skill(Path::new(key), "req", "请求封装", "d", "b").is_err());
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        dir.push(format!("aiapp-skill-test-{tag}-{nanos}"));
        dir
    }
}
