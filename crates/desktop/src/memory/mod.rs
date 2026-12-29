//! 记忆：虚拟员工的经验库。一条记忆一个 Markdown 文件，文件是**真相源**；
//! 命中次数与分数放在一份独立的、可丢弃的索引里（`~/.aiapp/memory_index.json`）。
//!
//! 两层目录（与项目的 `.aiapp/skills/`、`~/.aiapp/skills/` 一个路数）：
//!
//! * 用户级：`~/.aiapp/employees/<员工键>/memory/` —— 这位员工自己的经验，
//!   跟着人走，不进仓库（开源客户端最怕把会话里的内部信息提交出去）；
//! * 项目级：`<项目根>/.aiapp/memory/employees/<员工键>/` —— 这位员工在这个项目里
//!   的经验，可以随仓库给团队共享，用户自己往里放文件也会被读到。
//!
//! 文件里没写 id 的（用户手写）用文件名当 id；正文里出现口令 / 密钥一律拒收
//! （[`has_secret`]）—— 记忆是明文的，删一条记忆就该等于忘掉一件事。
//!
//! 自进化的三个闭环都落在这一层：命中统计（[`record_hits`]）、按相关性选入提示
//! （[`select_for_prompt`]）、衰减与淘汰（[`score`] / [`sweep`] / [`archive_entry`]）。
//! 归档只是把文件挪进 `archive/`，不删除。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ui::i18n::tr;

/// 一条记忆是哪一类。`lesson` 是「踩过的坑 / 被纠正过的事」，员工独有。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryKind {
    /// 硬约束（必须 / 不要）。
    Rule,
    /// 事实 / 偏好。
    #[default]
    Memory,
    /// 经验教训（员工踩过的坑）。
    Lesson,
}

impl MemoryKind {
    pub fn id(self) -> &'static str {
        match self {
            MemoryKind::Rule => "rule",
            MemoryKind::Memory => "memory",
            MemoryKind::Lesson => "lesson",
        }
    }

    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "rule" => Some(MemoryKind::Rule),
            "memory" | "experience" | "note" => Some(MemoryKind::Memory),
            "lesson" | "pitfall" => Some(MemoryKind::Lesson),
            _ => None,
        }
    }

    /// 提示里与界面上的一行标签。
    pub fn label(self) -> &'static str {
        match self {
            MemoryKind::Rule => tr("规则", "Rule"),
            MemoryKind::Memory => tr("经验", "Experience"),
            MemoryKind::Lesson => tr("教训", "Lesson"),
        }
    }
}

/// 一条记忆。`title` 是它在提示与列表里的那一行，`text` 是正文。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: String,
    pub kind: MemoryKind,
    pub title: String,
    pub text: String,
    /// 触发词：用户这句话里出现它，这条记忆才更容易被选中。
    pub tags: Vec<String>,
    /// 创建时间（毫秒时间戳）。
    pub created_at: u64,
    /// 来源：对话 id，或 `user`（手写）。
    pub source: String,
    /// 自动沉淀的（不是用户手写的）。
    pub auto: bool,
    /// 这条取代了哪一条（被取代的那条已经归档）。
    pub supersedes: String,
    /// 属于哪位员工（员工键，见 [`employee_key`]）；空表示不是员工记忆。
    pub employee: String,
}

impl MemoryEntry {
    /// 写进提示里的那一行：`[规则] 不要给这个项目引入新的 UI 库`。
    pub fn prompt_line(&self) -> String {
        let line = if self.title.trim().is_empty() {
            self.text.lines().next().unwrap_or_default().trim()
        } else {
            self.title.trim()
        };
        format!("[{}] {}", self.kind.label(), line)
    }
}

/// 内置员工的 id（`chat::BUILTIN_MEMBERS`）：这些 id 在每个项目里都叫同一个名字，
/// 所以它们映射到固定的员工键 —— 默认员工跨项目共享记忆（「这位前端工程师越用越懂
/// 你」），而不是 A 项目和 B 项目的「前端工程师」共用一份只有 id 相同的记忆。
const BUILTIN_MEMBER_IDS: &[&str] = &["pm", "ux", "fe", "data"];

/// 员工 id → 记忆目录用的员工键。内置员工是 `builtin-<id>`；自定义员工是它自己的
/// id（去掉不安全字符）。认不出的空 id 落到 `unknown`（不写盘，只用于读）。
pub fn employee_key(member_id: &str) -> String {
    let id = member_id.trim();
    if id.is_empty() {
        return "unknown".to_string();
    }
    if BUILTIN_MEMBER_IDS.iter().any(|builtin| *builtin == id) {
        return format!("builtin-{id}");
    }
    let mut out = String::new();
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed
    }
}

/// 员工记忆的根目录：`~/.aiapp/employees/`（测试用 `AIAPP_EMPLOYEES_DIR` 指到临时目录）。
pub fn employees_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIAPP_EMPLOYEES_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    crate::core::prefs::home_dir().join(".aiapp").join("employees")
}

/// 用户级目录：`~/.aiapp/employees/<员工键>/memory/`。
pub fn user_memory_dir(key: &str) -> PathBuf {
    employees_dir().join(key).join("memory")
}

/// 项目级目录：`<项目根>/.aiapp/memory/employees/<员工键>/`。
pub fn project_memory_dir(key: &str, project_root: &Path) -> PathBuf {
    project_root
        .join(".aiapp")
        .join("memory")
        .join("employees")
        .join(key)
}

/// 归档目录：同层的 `archive/`（扫描只扫一层，归档的不会被注入）。
fn archive_dir(dir: &Path) -> PathBuf {
    dir.join("archive")
}

/// 新条目的 id：`mem_<毫秒时间戳的 36 进制>_<4 位随机>`。带随机尾巴是因为同一个
/// 毫秒里可能连写两条，而且多台机器 / 多个团队成员的目录合并进同一个仓库时，
/// 计数器（`cap_<seq>` 那种）必定撞车。
pub fn new_entry_id(now_ms: u64) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tail = (nanos ^ (seq << 13)) % 0xFFFF;
    format!("mem_{:x}_{:04x}", now_ms, tail & 0xFFFF)
}

// ---------------------------------------------------------------- 文件读写

/// 一条记忆的文件名：`<id>.md`。id 里带路径分隔符或 `.` 开头的一律不收。
fn entry_path(dir: &Path, id: &str) -> Option<PathBuf> {
    let id = id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.starts_with('.') {
        return None;
    }
    Some(dir.join(format!("{id}.md")))
}

/// 一行里的换行与多余空白压平（front-matter 的每个值都是一行）。
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 一条记忆写成 Markdown：front-matter + 正文。
pub fn entry_markdown(entry: &MemoryEntry) -> String {
    let tags = entry
        .tags
        .iter()
        .map(|tag| one_line(tag))
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = String::from("---\n");
    out.push_str(&format!("id: {}\n", one_line(&entry.id)));
    out.push_str(&format!("kind: {}\n", entry.kind.id()));
    out.push_str(&format!("title: {}\n", one_line(&entry.title)));
    if !tags.is_empty() {
        out.push_str(&format!("tags: {tags}\n"));
    }
    out.push_str(&format!("created_at: {}\n", entry.created_at));
    if !entry.source.trim().is_empty() {
        out.push_str(&format!("source: {}\n", one_line(&entry.source)));
    }
    out.push_str(&format!("auto: {}\n", entry.auto));
    if !entry.employee.trim().is_empty() {
        out.push_str(&format!("employee: {}\n", one_line(&entry.employee)));
    }
    if !entry.supersedes.trim().is_empty() {
        out.push_str(&format!("supersedes: {}\n", one_line(&entry.supersedes)));
    }
    out.push_str("---\n\n");
    out.push_str(entry.text.trim());
    out.push('\n');
    out
}

/// 读一份记忆文件。没有 front-matter 的（用户手写的）整份当正文，标题取第一行。
fn parse_entry(fallback_id: &str, raw: &str) -> Option<MemoryEntry> {
    let mut entry = MemoryEntry {
        id: fallback_id.to_string(),
        kind: MemoryKind::Memory,
        ..MemoryEntry::default()
    };
    let mut body = String::new();
    let mut lines = raw.lines().peekable();
    if lines.peek().map(|line| line.trim() == "---").unwrap_or(false) {
        lines.next();
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed == "---" {
                break;
            }
            let Some((key, value)) = trimmed.split_once(':') else {
                continue;
            };
            let value = value.trim().trim_matches('"').trim_matches('\'').to_string();
            match key.trim() {
                "id" if !value.is_empty() => entry.id = value,
                "kind" => {
                    if let Some(kind) = MemoryKind::from_id(&value) {
                        entry.kind = kind;
                    }
                }
                "title" => entry.title = value,
                "tags" => {
                    entry.tags = value
                        .split([',', '，', ';'])
                        .map(|tag| tag.trim().to_string())
                        .filter(|tag| !tag.is_empty())
                        .collect();
                }
                "created_at" => entry.created_at = value.parse().unwrap_or(0),
                "source" => entry.source = value,
                "auto" => entry.auto = value.eq_ignore_ascii_case("true"),
                "employee" => entry.employee = value,
                "supersedes" => entry.supersedes = value,
                _ => {}
            }
        }
    }
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    // 没有 front-matter 的文件：上面那段 `for` 把整份文件都收进了 `body`
    // （第一段循环没跑过），这里不用再补。
    let body = body.trim().to_string();
    entry.text = body;
    if entry.text.trim().is_empty() && entry.title.trim().is_empty() {
        return None;
    }
    if entry.title.trim().is_empty() {
        entry.title = entry
            .text
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .chars()
            .take(60)
            .collect();
    }
    // id 不安全（手写文件里写了怪值）时退回文件名。
    if entry_path(Path::new("."), &entry.id).is_none() {
        entry.id = fallback_id.to_string();
    }
    Some(entry)
}

/// 扫描一个记忆目录（只看一层 `.md`，`archive/` 不读）。
pub fn list_entries(dir: &Path) -> Vec<MemoryEntry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<MemoryEntry> = Vec::new();
    for item in read_dir.filter_map(|item| item.ok()) {
        let path = item.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let raw = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(entry) = parse_entry(&stem, &raw) {
            entries.push(entry);
        }
    }
    // 新的在前：同一批里后写的那条通常更相关。
    entries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    entries
}

/// 一位员工的全部生效记忆：项目级在前（更贴近眼前这个仓库），用户级在后。
/// `project_root` 是 `None`（远程项目 / 还没绑定项目）时只有用户级。
pub fn employee_entries(key: &str, project_root: Option<&Path>) -> Vec<MemoryEntry> {
    let mut out: Vec<MemoryEntry> = Vec::new();
    if let Some(root) = project_root {
        out.extend(list_entries(&project_memory_dir(key, root)));
    }
    for entry in list_entries(&user_memory_dir(key)) {
        if out.iter().any(|existing| existing.id == entry.id) {
            continue;
        }
        out.push(entry);
    }
    out
}

/// 写一条记忆到目录（`mkdir -p` 后整份覆盖）。
pub fn write_entry(dir: &Path, entry: &MemoryEntry) -> Result<PathBuf, String> {
    let path = entry_path(dir, &entry.id)
        .ok_or_else(|| crate::trf!("无效的记忆 id：{}", "Invalid memory id: {}", entry.id))?;
    std::fs::create_dir_all(dir).map_err(|err| {
        crate::trf!("创建记忆目录失败：{err}", "Could not create the memory folder: {err}")
    })?;
    std::fs::write(&path, entry_markdown(entry)).map_err(|err| {
        crate::trf!("写入记忆失败：{err}", "Could not write the memory file: {err}")
    })?;
    Ok(path)
}

/// 归档一条记忆：把文件挪进 `archive/`（不删除）。找不到就是 `Ok(false)`。
pub fn archive_entry(dir: &Path, id: &str) -> Result<bool, String> {
    let Some(from) = entry_path(dir, id) else {
        return Ok(false);
    };
    if !from.is_file() {
        return Ok(false);
    }
    let archive = archive_dir(dir);
    std::fs::create_dir_all(&archive).map_err(|err| {
        crate::trf!("创建归档目录失败：{err}", "Could not create the archive folder: {err}")
    })?;
    let to = archive.join(format!("{id}.md"));
    std::fs::rename(&from, &to).map_err(|err| {
        crate::trf!("归档失败：{err}", "Could not archive the memory: {err}")
    })?;
    Ok(true)
}

/// 从归档里还原一条记忆（`archive/<id>.md` 挪回来）。
pub fn restore_entry(dir: &Path, id: &str) -> Result<bool, String> {
    let Some(to) = entry_path(dir, id) else {
        return Ok(false);
    };
    let from = archive_dir(dir).join(format!("{id}.md"));
    if !from.is_file() {
        return Ok(false);
    }
    std::fs::rename(&from, &to).map_err(|err| {
        crate::trf!("还原失败：{err}", "Could not restore the memory: {err}")
    })?;
    Ok(true)
}

/// 归档目录里的记忆（界面上的「已归档」）。
pub fn archived_entries(dir: &Path) -> Vec<MemoryEntry> {
    list_entries(&archive_dir(dir))
}

// ---------------------------------------------------------------- 索引与分数

/// 一条记忆的使用情况：命中次数、最近一次用到的时间、用户是否确认过。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub hits: u32,
    #[serde(default)]
    pub last_used_at: u64,
    #[serde(default)]
    pub confirmed: bool,
}

/// 索引文件：员工键 → 记忆 id → 使用情况。纯派生数据，丢了从 md 文件重建即可。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    #[serde(default)]
    employees: HashMap<String, HashMap<String, Usage>>,
}

/// 索引文件路径：`~/.aiapp/memory_index.json`（测试用 `AIAPP_MEMORY_INDEX` 指到临时文件）。
pub fn index_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AIAPP_MEMORY_INDEX") {
        let path = PathBuf::from(path);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    crate::core::prefs::home_dir()
        .join(".aiapp")
        .join("memory_index.json")
}

/// 索引文件的进程内串行化：agent 线程与界面线程都会改它。
static INDEX_LOCK: Mutex<()> = Mutex::new(());

fn load_index() -> IndexFile {
    let raw = std::fs::read_to_string(index_path()).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

/// 改索引：读 → 改 → 写，整段串行。写失败不报给调用方（命中统计丢了不影响干活）。
fn with_index(change: impl FnOnce(&mut IndexFile)) {
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut index = load_index();
    change(&mut index);
    let path = index_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string(&index) {
        let _ = std::fs::write(&path, raw);
    }
}

/// 一位员工的全部使用情况（读不到就是空的）。
pub fn usage_of(key: &str) -> HashMap<String, Usage> {
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    load_index().employees.remove(key).unwrap_or_default()
}

/// 记一次命中：这一轮把这几条记忆喂给了这位员工。
pub fn record_hits(key: &str, ids: &[String], now_ms: u64) {
    if ids.is_empty() {
        return;
    }
    with_index(|index| {
        let bucket = index.employees.entry(key.to_string()).or_default();
        for id in ids {
            let usage = bucket.entry(id.clone()).or_default();
            usage.hits = usage.hits.saturating_add(1);
            usage.last_used_at = now_ms;
        }
    });
}

/// 用户确认过某条记忆（手动加的，或点过「记住」）。
pub fn mark_confirmed(key: &str, id: &str) {
    with_index(|index| {
        let bucket = index.employees.entry(key.to_string()).or_default();
        bucket.entry(id.to_string()).or_default().confirmed = true;
    });
}

/// 一条记忆现在的分数：命中越多、最近用过、用户确认过就越高。
///
/// 时间衰减用 30 天半衰期：`last_used_at`（没有就用 `created_at`）越久远，那一份
/// 加分越少 —— 长期没人用的记忆会慢慢沉下去，被 [`sweep`] 归档。
pub fn score(entry: &MemoryEntry, usage: Option<&Usage>, now_ms: u64) -> f32 {
    const HALF_LIFE_MS: f32 = 30.0 * 24.0 * 3600.0 * 1000.0;
    let usage = usage.cloned().unwrap_or_default();
    let last = if usage.last_used_at > 0 {
        usage.last_used_at
    } else {
        entry.created_at
    };
    let age = now_ms.saturating_sub(last) as f32;
    let decay = 0.5_f32.powf(age / HALF_LIFE_MS);
    let hits = (usage.hits.min(20) as f32) * 0.15;
    let confirmed = if usage.confirmed { 0.5 } else { 0.0 };
    let hand_written = if entry.auto { 0.0 } else { 0.25 };
    1.0 + hits + decay + confirmed + hand_written
}

/// 这条记忆与用户这句话有多相关：命中触发词最值钱，其次是正文里出现了这句话的
/// 词。没有任何命中就是 `0.0`（分数高的老记忆仍会补位，见 [`select_for_prompt`]）。
pub fn relevance(entry: &MemoryEntry, query: &str) -> f32 {
    let query = query.to_lowercase();
    if query.trim().is_empty() {
        return 0.0;
    }
    let mut out = 0.0;
    for tag in &entry.tags {
        let tag = tag.trim().to_lowercase();
        if tag.chars().count() >= 2 && query.contains(&tag) {
            out += 3.0;
        }
    }
    for token in query.split_whitespace() {
        if token.chars().count() >= 2 && entry.text.to_lowercase().contains(token) {
            out += 1.0;
        }
    }
    out
}

/// 按预算挑出要塞进提示的记忆：先按「相关性 + 分数」排序，再按条数上限与字符预算
/// 装满。没被这句话命中的高分记忆照样会补进剩下的位置 —— 这就是「常驻」条目，
/// 不会因为这一句话没提到就被忘掉。
pub fn select_for_prompt(
    entries: &[MemoryEntry],
    query: &str,
    usage: Option<&HashMap<String, Usage>>,
    now_ms: u64,
    limit: usize,
    char_budget: usize,
) -> Vec<MemoryEntry> {
    if entries.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut ranked: Vec<(f32, &MemoryEntry)> = entries
        .iter()
        .map(|entry| {
            let usage = usage.and_then(|map| map.get(&entry.id));
            (relevance(entry, query) + score(entry, usage, now_ms), entry)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.created_at.cmp(&a.1.created_at))
    });
    let mut picked: Vec<MemoryEntry> = Vec::new();
    let mut used = 0usize;
    for (_, entry) in ranked {
        if picked.len() >= limit {
            break;
        }
        let cost = entry.prompt_line().chars().count() + 1;
        if used + cost > char_budget && !picked.is_empty() {
            continue;
        }
        used += cost;
        picked.push(entry.clone());
    }
    picked
}

/// 超过上限（或太久没人用）时，把分数最低的那些挪进 `archive/`。返回归档了几条。
///
/// `max_entries` 是生效条数上限（0 = 只看 `max_idle_ms`）；`max_idle_ms` 是「多久
/// 没被用到就归档」（0 = 只看条数）。**归档不删除**，用户在界面上一键还原。
pub fn sweep(
    dir: &Path,
    key: &str,
    max_entries: usize,
    max_idle_ms: u64,
    now_ms: u64,
) -> usize {
    let entries = list_entries(dir);
    if entries.is_empty() {
        return 0;
    }
    let usage = usage_of(key);
    let mut ordered: Vec<(f32, MemoryEntry)> = entries
        .iter()
        .map(|entry| (score(entry, usage.get(&entry.id), now_ms), entry.clone()))
        .collect();
    ordered.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.created_at.cmp(&b.1.created_at))
    });
    let mut archived = 0usize;
    let overflow = ordered.len().saturating_sub(max_entries);
    for (index, (_, entry)) in ordered.iter().enumerate() {
        let too_old = max_idle_ms > 0 && {
            let last = usage
                .get(&entry.id)
                .map(|usage| usage.last_used_at)
                .filter(|at| *at > 0)
                .unwrap_or(entry.created_at);
            now_ms.saturating_sub(last) > max_idle_ms
        };
        // 分数高的（排在后面）不因为条数超了一点就被砍：只有落在最低那一段才归档。
        let over_limit = index < overflow;
        if !too_old && !over_limit {
            continue;
        }
        if archive_entry(dir, &entry.id).unwrap_or(false) {
            archived += 1;
        }
    }
    archived
}

// ---------------------------------------------------------------- 写入口

/// 一次「记住」的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RememberOutcome {
    /// 新写了一条。
    Created(MemoryEntry),
    /// 已经有同文的了（`id` 是那一条）。
    Duplicate(String),
}

/// 落一条员工记忆：校验敏感信息与长度 → 同文去重 → 同标题不同文时取代旧的
/// （旧的归档，新的记 `supersedes`）→ 写盘。
///
/// 长度上限与项目能力沉淀一致（200 字）：记忆是给下一轮提示用的，不是文档。
pub const ENTRY_CHAR_LIMIT: usize = 200;

pub fn remember_employee(
    key: &str,
    scope_dir: &Path,
    kind: MemoryKind,
    title: &str,
    text: &str,
    tags: &[String],
    source: &str,
    auto: bool,
    now_ms: u64,
) -> Result<RememberOutcome, String> {
    let title = one_line(title);
    if title.chars().count() > 80 {
        return Err(tr("标题太长（最多 80 字）", "The title is too long (80 characters max)").to_string());
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(tr("正文是空的", "The text is empty").to_string());
    }
    let text: String = if text.chars().count() > ENTRY_CHAR_LIMIT {
        let mut clipped: String = text.chars().take(ENTRY_CHAR_LIMIT - 1).collect();
        clipped.push('…');
        clipped
    } else {
        text
    };
    if let Some(needle) =
        crate::agent::capture::secret_pattern(&text).or_else(|| crate::agent::capture::secret_pattern(&title))
    {
        return Err(crate::trf!(
            "看起来含有敏感信息（{needle}），记忆是明文存的，不会写进去",
            "This looks like a secret ({needle}); memories are stored in plain text, so it was not written"
        ));
    }
    let normalize = |raw: &str| crate::chat::normalize_capture_text(raw);
    let existing = list_entries(scope_dir);
    if let Some(same) = existing
        .iter()
        .find(|entry| normalize(&entry.text) == normalize(&text))
    {
        return Ok(RememberOutcome::Duplicate(same.id.clone()));
    }
    // 同标题不同正文：新的一条取代旧的（旧的归档，能还原）。
    let supersedes = existing
        .iter()
        .find(|entry| normalize(&entry.title) == normalize(&title))
        .map(|entry| entry.id.clone())
        .unwrap_or_default();
    let entry = MemoryEntry {
        id: new_entry_id(now_ms),
        kind,
        title,
        text,
        tags: tags
            .iter()
            .map(|tag| one_line(tag))
            .filter(|tag| !tag.is_empty())
            .collect(),
        created_at: now_ms,
        source: source.to_string(),
        auto,
        supersedes: supersedes.clone(),
        employee: key.to_string(),
    };
    write_entry(scope_dir, &entry)?;
    if !supersedes.is_empty() {
        let _ = archive_entry(scope_dir, &supersedes);
    }
    if auto {
        // 自动沉淀的条目由用户事后确认：先不设 confirmed，等用户在界面上点「记住」。
    } else {
        mark_confirmed(key, &entry.id);
    }
    Ok(RememberOutcome::Created(entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-memory-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(id: &str, title: &str, text: &str, tags: &[&str], created_at: u64) -> MemoryEntry {
        MemoryEntry {
            id: id.to_string(),
            kind: MemoryKind::Memory,
            title: title.to_string(),
            text: text.to_string(),
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            created_at,
            source: "conv1".to_string(),
            auto: true,
            supersedes: String::new(),
            employee: "builtin-fe".to_string(),
        }
    }

    #[test]
    fn builtin_ids_map_to_stable_employee_keys() {
        assert_eq!(employee_key("fe"), "builtin-fe");
        assert_eq!(employee_key("pm"), "builtin-pm");
        // 自定义员工的 id 原样（只清掉不安全字符）。
        assert_eq!(employee_key("emp_Qa-1"), "emp_qa-1");
        assert_eq!(employee_key("../evil"), "evil");
        assert_eq!(employee_key(""), "unknown");
    }

    #[test]
    fn entry_round_trips_through_markdown() {
        let mut original = entry("mem_1", "先看 .env", "端口在 .env 里的 8080", &["env", "端口"], 1_700_000_000_000);
        original.kind = MemoryKind::Lesson;
        original.source = "conv_ab".to_string();
        original.supersedes = "mem_0".to_string();
        let raw = entry_markdown(&original);
        let parsed = parse_entry("fallback", &raw).expect("parses back");
        assert_eq!(parsed.id, "mem_1");
        assert_eq!(parsed.kind, MemoryKind::Lesson);
        assert_eq!(parsed.title, "先看 .env");
        assert_eq!(parsed.text, "端口在 .env 里的 8080");
        assert_eq!(parsed.tags, vec!["env".to_string(), "端口".to_string()]);
        assert_eq!(parsed.source, "conv_ab");
        assert_eq!(parsed.supersedes, "mem_0");
        assert!(parsed.auto);
    }

    #[test]
    fn hand_written_files_without_front_matter_are_readable() {
        let parsed = parse_entry("note-1", "客户表在 db/customers.sql\n别改字段名").expect("parses");
        assert_eq!(parsed.id, "note-1");
        assert_eq!(parsed.kind, MemoryKind::Memory);
        assert_eq!(parsed.title, "客户表在 db/customers.sql");
        assert!(parsed.text.contains("别改字段名"));
    }

    #[test]
    fn entries_are_listed_newest_first_and_archived_ones_drop_out() {
        let dir = temp_dir("list");
        write_entry(&dir, &entry("mem_a", "A", "a", &[], 10)).unwrap();
        write_entry(&dir, &entry("mem_b", "B", "b", &[], 20)).unwrap();
        let listed = list_entries(&dir);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, "mem_b");
        assert!(archive_entry(&dir, "mem_b").unwrap());
        assert_eq!(list_entries(&dir).len(), 1);
        assert_eq!(archived_entries(&dir).len(), 1);
        assert!(restore_entry(&dir, "mem_b").unwrap());
        assert_eq!(list_entries(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relevance_prefers_tag_hits_and_scores_decay_with_idle_time() {
        let tagged = entry("mem_1", "列表页虚拟滚动", "一屏 500 行会掉帧", &["列表页", "性能"], 0);
        let other = entry("mem_2", "别装新 UI 库", "样式跟着 theme 走", &["依赖"], 0);
        assert!(relevance(&tagged, "客户列表页太卡了") > relevance(&other, "客户列表页太卡了"));
        assert_eq!(relevance(&other, "客户列表页太卡了"), 0.0);

        let day = 24 * 3600 * 1000u64;
        let now = 100 * day;
        let usage = Usage { hits: 4, last_used_at: now, confirmed: false };
        let fresh = score(&tagged, Some(&usage), now);
        let stale = score(&tagged, None, now);
        assert!(fresh > stale, "hit + recent use must score above an idle entry");
        let older = score(&entry("mem_3", "x", "y", &[], 0), None, now + 30 * day);
        assert!(older < 1.5, "a never-used entry decays toward the base score");
    }

    #[test]
    fn select_for_prompt_respects_limit_and_budget_and_fills_with_strong_entries() {
        let entries: Vec<MemoryEntry> = (0..6)
            .map(|index| {
                entry(
                    &format!("mem_{index}"),
                    &format!("经验 {index}"),
                    "正文",
                    &["列表页"],
                    1000 + index,
                )
            })
            .collect();
        let now = 1000 + 10;
        let picked = select_for_prompt(&entries, "客户列表页太卡", None, now, 3, 500);
        assert_eq!(picked.len(), 3);
        // 预算很小的时候至少给出第一条。
        let tiny = select_for_prompt(&entries, "客户列表页太卡", None, now, 3, 4);
        assert_eq!(tiny.len(), 1);
    }

    #[test]
    fn remember_employee_dedupes_supersedes_and_refuses_secrets() {
        let dir = temp_dir("remember");
        let now = 1_700_000_000_000;
        let first = remember_employee(
            "builtin-fe", &dir, MemoryKind::Lesson, "先看 .env", "端口在 .env 里", &["env".into()], "conv1", true, now,
        )
        .unwrap();
        let RememberOutcome::Created(created) = first else {
            panic!("first write must create an entry");
        };
        // 同文再来一次：算重复，不写第二份。
        let again = remember_employee(
            "builtin-fe", &dir, MemoryKind::Lesson, "先看 .env", "端口在 .env 里", &[], "conv2", true, now + 1,
        )
        .unwrap();
        assert!(matches!(again, RememberOutcome::Duplicate(id) if id == created.id));
        assert_eq!(list_entries(&dir).len(), 1);
        // 同标题不同正文：新的取代旧的，旧的进 archive。
        let replaced = remember_employee(
            "builtin-fe", &dir, MemoryKind::Lesson, "先看 .env", "端口实际是 8080", &[], "conv3", true, now + 2,
        )
        .unwrap();
        let RememberOutcome::Created(new_entry) = replaced else {
            panic!("a different text under the same title creates a new entry");
        };
        assert_eq!(new_entry.supersedes, created.id);
        assert_eq!(list_entries(&dir).len(), 1);
        assert_eq!(archived_entries(&dir).len(), 1);
        // 口令一类的一律拒收。
        let secret = remember_employee(
            "builtin-fe", &dir, MemoryKind::Memory, "数据库", "password=hunter2", &[], "conv4", true, now + 3,
        );
        assert!(secret.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_archives_the_lowest_scoring_entries_over_the_limit() {
        let dir = temp_dir("sweep");
        let key = "builtin-fe";
        let now = 1_000_000_000_000u64;
        for index in 0..4 {
            let mut item = entry(&format!("mem_{index}"), &format!("条目 {index}"), "正文", &[], now);
            item.employee = key.to_string();
            write_entry(&dir, &item).unwrap();
        }
        let archived = sweep(&dir, key, 2, 0, now);
        assert_eq!(archived, 2);
        assert_eq!(list_entries(&dir).len(), 2);
        assert_eq!(archived_entries(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_and_user_layers_merge_with_project_first() {
        let root = temp_dir("project");
        let key = "builtin-fe";
        // 用户级目录用环境变量指到临时目录，别碰真实的 ~/.aiapp。
        let home = temp_dir("home");
        std::env::set_var("AIAPP_EMPLOYEES_DIR", &home);
        write_entry(&user_memory_dir(key), &entry("mem_user", "用户级", "x", &[], 10)).unwrap();
        write_entry(&project_memory_dir(key, &root), &entry("mem_proj", "项目级", "y", &[], 20)).unwrap();
        let merged = employee_entries(key, Some(&root));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, "mem_proj");
        // 没有项目根（远程项目）时只有用户级。
        let only_user = employee_entries(key, None);
        assert_eq!(only_user.len(), 1);
        assert_eq!(only_user[0].id, "mem_user");
        std::env::remove_var("AIAPP_EMPLOYEES_DIR");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&home);
    }
}
