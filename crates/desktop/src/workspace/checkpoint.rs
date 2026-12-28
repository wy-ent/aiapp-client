//! 每轮检查点（A）：一轮里第一次写某个文件之前，先把它的旧内容存下来，于是
//! 任何时候都能「回到这一轮之前」。
//!
//! 为什么不直接在影子分支上存整棵树：一轮里真正被改的往往只有两三个文件，而
//! `git add -A` + `write-tree` 要把整个工作区扫一遍；更重要的是，非 git 项目
//! 也要能用。这里只对**本轮真正写过的文件**存一份前镜像（pre-image），成本与
//! 改动量成正比，也不依赖 git。
//!
//! 与 [`super::project_gate`] 的改动账本的区别：账本只记「谁在什么时候写了哪个
//! 文件」用来归因；检查点记的是**内容**，用来恢复。两者互不影响。
//!
//! 落盘位置：`<配置目录>/checkpoints/<项目哈希>/`
//! * `index.json`：所有检查点的清单（按项目隔离）
//! * `blobs/<检查点>/<序号>`：各文件的前镜像内容

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::fs_guard::{self, FileStamp};
use crate::core::prefs::config_dir;

/// 每个项目保留多少个检查点，超出后丢弃最旧的。
pub const MAX_CHECKPOINTS: usize = 80;

/// 一个文件的前镜像记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedFile {
    /// 工作区相对路径（`/` 分隔）。
    pub rel: String,
    /// 写入前该文件是否存在。`false` 表示这一轮新建了它，回滚时应当删除。
    pub existed: bool,
    /// 前镜像在磁盘上的文件名（`existed == false` 时为空）。
    #[serde(default)]
    pub blob: String,
}

/// 一轮的检查点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    /// `<对话 id>#<轮次序号>`。
    pub id: String,
    /// 对话 id（同一对话的多轮检查点靠它串起来）。
    pub conv: String,
    /// 轮次序号（`App::chat_turn_seq`）。
    pub turn: u64,
    /// 这一轮的用户请求摘要，用于在界面上认人。
    #[serde(default)]
    pub label: String,
    /// 记录时间（毫秒时间戳）。
    #[serde(default)]
    pub at: u64,
    pub files: Vec<CapturedFile>,
}

impl TurnCheckpoint {
    /// 这个检查点回滚时会影响哪些文件。
    pub fn paths(&self) -> Vec<String> {
        self.files.iter().map(|f| f.rel.clone()).collect()
    }

    /// 一句话说明：`第 3 轮 · 2 个文件 · 改客户列表`。
    pub fn summary(&self) -> String {
        let files = self.files.len();
        let label = self.label.trim();
        if label.is_empty() {
            crate::trf!(
                "第 {turn} 轮 · {files} 个文件",
                "turn {turn} · {files} file(s)",
                turn = self.turn,
                files = files
            )
        } else {
            crate::trf!(
                "第 {turn} 轮 · {files} 个文件 · {label}",
                "turn {turn} · {files} file(s) · {label}",
                turn = self.turn,
                files = files,
                label = label
            )
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    #[serde(default)]
    turns: Vec<TurnCheckpoint>,
}

// ---------------------------------------------------------------------------
// 进行中的轮次（内存态）
// ---------------------------------------------------------------------------

struct Active {
    /// 规范化后的项目根：`note_write` 传进来的路径必须属于同一个项目。
    root: PathBuf,
    turn: u64,
    label: String,
    /// 已经抓过前镜像的文件（顺序即抓取顺序），以及内容。
    files: Vec<CapturedFile>,
    bytes: HashMap<String, Vec<u8>>,
}

static ACTIVE: OnceLock<Mutex<HashMap<String, Active>>> = OnceLock::new();

fn active() -> &'static Mutex<HashMap<String, Active>> {
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

/// 这一轮的检查点 id。
pub fn turn_id(conv: &str, turn: u64) -> String {
    format!("{conv}#{turn}")
}

/// 开始一轮：登记它，之后每次 [`note_write`] 都会把文件的前镜像挂在它名下。
///
/// 同一对话已经在跑另一轮时直接替换 —— 旧的那轮早就结束了（一个对话同时只有
/// 一个 turn）。
pub fn begin_turn(root: &Path, conv: &str, turn: u64, label: &str) {
    if conv.trim().is_empty() {
        return;
    }
    if let Ok(mut guard) = active().lock() {
        guard.insert(
            conv.to_string(),
            Active {
                root: canonical(root),
                turn,
                label: shorten_label(label),
                files: Vec::new(),
                bytes: HashMap::new(),
            },
        );
    }
}

/// 这一轮是否正在进行（供测试 / 界面判断）。
pub fn active_turn(conv: &str) -> Option<u64> {
    active().lock().ok()?.get(conv).map(|a| a.turn)
}

/// **写之前**调用：把 `rel` 现在的内容存为本轮的前镜像。
///
/// 同一个文件在本轮里只抓第一次 —— 那才是「这一轮开始之前」的状态。第二轮、
/// 第三轮再改同一个文件时，前镜像仍然是第一轮动手之前的内容。
pub fn note_write(root: &Path, conv: &str, rel: &str) {
    let rel = normalize_rel(rel);
    if rel.is_empty() {
        return;
    }
    let root = canonical(root);
    let Ok(mut guard) = active().lock() else {
        return;
    };
    let Some(entry) = guard.get_mut(conv) else {
        return;
    };
    // 别的项目的写入不算在（这个项目的）这一轮里。
    if entry.root != root {
        return;
    }
    if entry.files.iter().any(|f| f.rel == rel) {
        return;
    }
    let path = root.join(&rel);
    let existed = path.is_file();
    let bytes = if existed {
        fs::read(&path).unwrap_or_default()
    } else {
        Vec::new()
    };
    entry.files.push(CapturedFile {
        rel: rel.clone(),
        existed,
        blob: String::new(),
    });
    if existed {
        entry.bytes.insert(rel, bytes);
    }
}

/// 一轮结束：把这一轮抓到的前镜像落盘。
///
/// 这一轮没写过任何文件就返回 `None`（不留空检查点）。
pub fn end_turn(root: &Path, conv: &str, turn: u64) -> Option<TurnCheckpoint> {
    end_turn_in(&store_of(root), root, conv, turn)
}

/// 丢弃进行中的轮次（turn 被取消、或者压根没起来）。
pub fn abort_turn(conv: &str) {
    if let Ok(mut guard) = active().lock() {
        guard.remove(conv);
    }
}

fn end_turn_in(store: &Path, root: &Path, conv: &str, turn: u64) -> Option<TurnCheckpoint> {
    let active = {
        let mut guard = active().lock().ok()?;
        let current = guard.get(conv)?;
        // 只结束「就是这一轮」的记录：迟到的收尾不能把新一轮的前镜像冲掉。
        if current.turn != turn {
            return None;
        }
        guard.remove(conv)?
    };
    if active.files.is_empty() {
        return None;
    }
    let id = turn_id(conv, turn);
    let mut files = Vec::with_capacity(active.files.len());
    for (index, mut file) in active.files.into_iter().enumerate() {
        if file.existed {
            let name = format!("{index}");
            let blob = store.join("blobs").join(safe_name(&id)).join(&name);
            if let Some(parent) = blob.parent() {
                fs::create_dir_all(parent).ok()?;
            }
            fs::write(&blob, active.bytes.get(&file.rel)?).ok()?;
            file.blob = name;
        }
        files.push(file);
    }
    let checkpoint = TurnCheckpoint {
        id: id.clone(),
        conv: conv.to_string(),
        turn,
        label: active.label,
        at: crate::chat::now_ms(),
        files,
    };
    // 检查点只是「万一要回滚」的保险，写盘失败不该打断一轮对话。
    push_index_in(store, root, checkpoint.clone()).ok()?;
    Some(checkpoint)
}

fn push_index_in(store: &Path, root: &Path, checkpoint: TurnCheckpoint) -> Result<(), String> {
    let mut index = read_index(store);
    index.turns.retain(|t| t.id != checkpoint.id);
    index.turns.push(checkpoint);
    if index.turns.len() > MAX_CHECKPOINTS {
        let drop_count = index.turns.len() - MAX_CHECKPOINTS;
        for old in index.turns.drain(..drop_count) {
            let _ = fs::remove_dir_all(store.join("blobs").join(safe_name(&old.id)));
        }
    }
    write_index(store, &index, root)
}

// ---------------------------------------------------------------------------
// 清单与回滚
// ---------------------------------------------------------------------------

/// 某个项目的全部检查点，最新的在前。
pub fn list(root: &Path) -> Vec<TurnCheckpoint> {
    list_in(&store_of(root))
}

fn list_in(store: &Path) -> Vec<TurnCheckpoint> {
    let mut turns = read_index(store).turns;
    turns.reverse();
    turns
}

/// 某个对话最近的一个检查点。
pub fn latest_for(root: &Path, conv: &str) -> Option<TurnCheckpoint> {
    read_index(&store_of(root))
        .turns
        .into_iter()
        .rev()
        .find(|t| t.conv == conv)
}

/// 这个对话**第一次动手之前**，某个文件是什么样。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreImage {
    /// 对话动手之前这个文件不存在（这一轮新建的）。
    Absent,
    /// 对话动手之前的内容。
    Text(String),
}

/// 这条对话写 `rel` 之前的内容（最早那一轮的前镜像）。
///
/// 拿它和现在的内容比，就是「这条对话对这个文件改了什么」——「文件预览 → 更改」
/// 只显示这一段，而不是整个文件相对 git 的差异。
///
/// 返回 `None` 表示这条对话没有这个文件的检查点记录（还没写过它、检查点被清理
/// 掉了、或者远程工作区根本没有本地检查点）。
pub fn conversation_pre_image(root: &Path, conv: &str, rel: &str) -> Option<PreImage> {
    conversation_pre_image_in(&store_of(root), conv, rel)
}

fn conversation_pre_image_in(store: &Path, conv: &str, rel: &str) -> Option<PreImage> {
    let rel = normalize_rel(rel);
    if conv.trim().is_empty() || rel.is_empty() {
        return None;
    }
    let (turn, file) = conversation_first_touch(store, conv, &rel)?;
    if !file.existed {
        return Some(PreImage::Absent);
    }
    let blob = store.join("blobs").join(safe_name(&turn.id)).join(&file.blob);
    let bytes = fs::read(&blob).ok()?;
    Some(PreImage::Text(String::from_utf8_lossy(&bytes).into_owned()))
}

/// 这条对话第一次写 `rel` 的那一轮：带着那一轮记下的文件记录（前镜像的出处）。
///
/// 「对话动手之前的原样」只有这一个来源：读前镜像内容与把它写回工作区都按它来，
/// 两边不会各挑一轮。
fn conversation_first_touch(
    store: &Path,
    conv: &str,
    rel: &str,
) -> Option<(TurnCheckpoint, CapturedFile)> {
    let mut turns: Vec<TurnCheckpoint> = read_index(store)
        .turns
        .into_iter()
        .filter(|turn| turn.conv == conv)
        .collect();
    // 轮次号从小到大：最早那一轮的前镜像才是「对话动手之前」的原样。
    turns.sort_by_key(|turn| turn.turn);
    turns.into_iter().find_map(|turn| {
        let file = turn.files.iter().find(|file| file.rel == rel)?.clone();
        Some((turn, file))
    })
}

/// 把单个文件恢复到这条对话**第一次动手之前**的样子：原本有就写回原样，这一轮
/// 新建的删掉。
///
/// 与 [`rollback`] 的整轮回滚的区别：只动 `rel` 这一个文件，同一个检查点里的别的
/// 文件、别的对话的改动一律不碰 —— 文件变更列表里逐行的「撤销」走这里。
///
/// 返回 `Ok(true)` 表示还原完成；`Ok(false)` 表示这条对话没有这个文件的检查点记录
/// （没写过、检查点被清理掉了、或者远程工作区没有本地检查点），调用方该退到别的
/// 还原途径。
pub fn restore_conversation_file(root: &Path, conv: &str, rel: &str) -> Result<bool, String> {
    let rel = normalize_rel(rel);
    if conv.trim().is_empty() || rel.is_empty() {
        return Ok(false);
    }
    let store = store_of(root);
    let Some((turn, file)) = conversation_first_touch(&store, conv, &rel) else {
        return Ok(false);
    };
    restore_one(&store, root, &turn, &file)?;
    Ok(true)
}

/// 回滚已经落盘的检查点：把每个文件恢复到它前镜像的样子（本轮新建的直接删掉）。
///
/// 返回恢复的文件数。只动这个检查点记录过的文件 —— 别的对话、别的时间的改动
/// 一律不碰，这正是它比「把工作区恢复到最后一次提交」安全的地方。
pub fn rollback(root: &Path, id: &str) -> Result<usize, String> {
    rollback_in(&store_of(root), root, id)
}

fn rollback_in(store: &Path, root: &Path, id: &str) -> Result<usize, String> {
    let checkpoint = read_index(store)
        .turns
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| crate::trf!("找不到检查点 {id}", "Checkpoint {id} not found"))?;
    restore(store, root, &checkpoint)
}

/// 直接把进行中的一轮回滚（还没落盘的检查点）。
fn restore(store: &Path, root: &Path, checkpoint: &TurnCheckpoint) -> Result<usize, String> {
    for file in &checkpoint.files {
        restore_one(store, root, checkpoint, file)?;
    }
    Ok(checkpoint.files.len())
}

/// 还原一个文件：`file.existed` 为假就把这个文件删掉（这一轮新建的），否则把它
/// 前镜像的内容写回去。整轮回滚与单文件撤销共用这一条路径。
fn restore_one(
    store: &Path,
    root: &Path,
    checkpoint: &TurnCheckpoint,
    file: &CapturedFile,
) -> Result<(), String> {
    let path = super::safe_join(root, &file.rel)?;
    if !file.existed {
        if path.is_file() {
            let _lock = fs_guard::lock_path(&path);
            fs::remove_file(&path)
                .map_err(|e| crate::trf!("无法删除 {}：{e}", "Unable to delete {}: {e}", file.rel))?;
        }
        return Ok(());
    }
    let blob = store.join("blobs").join(safe_name(&checkpoint.id)).join(&file.blob);
    let bytes = fs::read(&blob)
        .map_err(|e| crate::trf!("检查点内容丢失：{e}", "Checkpoint content missing: {e}"))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| crate::trf!("无法创建目录：{e}", "Unable to create directory: {e}"))?;
    }
    let _lock = fs_guard::lock_path(&path);
    fs_guard::atomic_write(&path, &bytes)
        .map_err(|e| crate::trf!("无法恢复 {}：{e}", "Unable to restore {}: {e}", file.rel))?;
    Ok(())
}

/// 检查点是否还完整（前镜像都在）。界面在给按钮之前可以先问一句。
pub fn is_intact(root: &Path, id: &str) -> bool {
    let store = store_of(root);
    let Some(checkpoint) = read_index(&store).turns.into_iter().find(|t| t.id == id) else {
        return false;
    };
    checkpoint.files.iter().all(|file| {
        !file.existed
            || store
                .join("blobs")
                .join(safe_name(&checkpoint.id))
                .join(&file.blob)
                .is_file()
    })
}

// ---------------------------------------------------------------------------
// 落盘位置与读写
// ---------------------------------------------------------------------------

fn store_of(root: &Path) -> PathBuf {
    config_dir()
        .join("checkpoints")
        .join(root_key(root))
}

/// 项目根路径的稳定哈希：换个项目就换一个目录，互不干扰。
pub(crate) fn root_key(root: &Path) -> String {
    let canon = canonical(root);
    let hash = FileStamp::of_bytes(canon.to_string_lossy().as_bytes()).hash;
    format!("{hash:016x}")
}

/// 把检查点 id 变成安全的文件名（对话 id 可能带 `/`、`#` 之类）。
fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn read_index(store: &Path) -> Index {
    let path = store.join("index.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Index>(&text).ok())
        .unwrap_or_default()
}

fn write_index(store: &Path, index: &Index, _root: &Path) -> Result<(), String> {
    fs::create_dir_all(store)
        .map_err(|e| crate::trf!("无法创建检查点目录：{e}", "Unable to create checkpoint dir: {e}"))?;
    let text = serde_json::to_string_pretty(index)
        .map_err(|e| crate::trf!("无法编码检查点：{e}", "Unable to encode checkpoints: {e}"))?;
    let path = store.join("index.json");
    fs_guard::atomic_write(&path, text.as_bytes())
        .map_err(|e| crate::trf!("无法保存检查点清单：{e}", "Unable to save checkpoint index: {e}"))
}

fn normalize_rel(rel: &str) -> String {
    rel.trim().replace('\\', "/")
}

fn shorten_label(label: &str) -> String {
    const MAX_CHARS: usize = 40;
    let first_line = label.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_CHARS {
        collapsed
    } else {
        let mut short: String = collapsed.chars().take(MAX_CHARS).collect();
        short.push('…');
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-ckpt-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_turn_checkpoint_restores_every_touched_file() {
        let root = temp_dir("restore");
        let store = temp_dir("restore-store");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "old").unwrap();

        // 第一轮：改 src/a.rs、新建 src/b.rs。
        begin_turn(&root, "conv-ckpt-1", 1, "改一下 a");
        note_write(&root, "conv-ckpt-1", "src/a.rs");
        note_write(&root, "conv-ckpt-1", "src/b.rs");
        fs::write(root.join("src/a.rs"), "new").unwrap();
        fs::write(root.join("src/b.rs"), "brand new").unwrap();
        let checkpoint = end_turn_in(&store, &root, "conv-ckpt-1", 1).expect("应当留下检查点");
        assert_eq!(checkpoint.files.len(), 2);
        assert_eq!(checkpoint.label, "改一下 a");

        // 回滚：改动恢复、新建的删掉。
        let restored = rollback_in(&store, &root, &checkpoint.id).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(fs::read_to_string(root.join("src/a.rs")).unwrap(), "old");
        assert!(!root.join("src/b.rs").exists(), "本轮新建的文件应当被删除");
        assert!(!is_intact(&root, "no-such-id"));
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn only_the_first_pre_image_of_a_file_is_kept() {
        let root = temp_dir("first");
        let store = temp_dir("first-store");
        fs::write(root.join("a.txt"), "v0").unwrap();

        begin_turn(&root, "conv-ckpt-2", 5, "");
        note_write(&root, "conv-ckpt-2", "a.txt");
        fs::write(root.join("a.txt"), "v1").unwrap();
        // 同一轮里第二次写同一个文件：前镜像仍然是 v0。
        note_write(&root, "conv-ckpt-2", "a.txt");
        fs::write(root.join("a.txt"), "v2").unwrap();

        let checkpoint = end_turn_in(&store, &root, "conv-ckpt-2", 5).unwrap();
        assert_eq!(checkpoint.files.len(), 1);
        rollback_in(&store, &root, &checkpoint.id).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v0");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn a_turn_that_wrote_nothing_leaves_no_checkpoint() {
        let root = temp_dir("empty");
        let store = temp_dir("empty-store");
        begin_turn(&root, "conv-ckpt-3", 1, "只是问了个问题");
        assert!(end_turn_in(&store, &root, "conv-ckpt-3", 1).is_none());
        assert!(list_in(&store).is_empty());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn the_pre_image_of_a_conversation_is_the_earliest_turn_that_touched_the_file() {
        let root = temp_dir("pre-image");
        let store = temp_dir("pre-image-store");
        fs::write(root.join("a.txt"), "v0").unwrap();

        // 第一轮：改了 a.txt、新建了 b.txt。
        begin_turn(&root, "conv-pre", 1, "第一轮");
        note_write(&root, "conv-pre", "a.txt");
        note_write(&root, "conv-pre", "b.txt");
        fs::write(root.join("a.txt"), "v1").unwrap();
        fs::write(root.join("b.txt"), "fresh").unwrap();
        end_turn_in(&store, &root, "conv-pre", 1).unwrap();

        // 第二轮又改了一次 a.txt：前镜像是 v1，但「对话动手之前」应该还是 v0。
        begin_turn(&root, "conv-pre", 2, "第二轮");
        note_write(&root, "conv-pre", "a.txt");
        fs::write(root.join("a.txt"), "v2").unwrap();
        end_turn_in(&store, &root, "conv-pre", 2).unwrap();

        assert_eq!(
            conversation_pre_image_in(&store, "conv-pre", "a.txt"),
            Some(PreImage::Text("v0".to_string()))
        );
        // 对话之前不存在的文件（这一轮新建的）。
        assert_eq!(
            conversation_pre_image_in(&store, "conv-pre", "b.txt"),
            Some(PreImage::Absent)
        );
        // 这条对话没碰过的文件、别的对话、空 id：都没有记录。
        assert_eq!(conversation_pre_image_in(&store, "conv-pre", "c.txt"), None);
        assert_eq!(conversation_pre_image_in(&store, "conv-other", "a.txt"), None);
        assert_eq!(conversation_pre_image_in(&store, "  ", "a.txt"), None);
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn rollbacks_are_listed_newest_first_and_bounded() {
        let root = temp_dir("list");
        let store = temp_dir("list-store");
        fs::write(root.join("a.txt"), "v0").unwrap();
        for turn in 1..=3u64 {
            begin_turn(&root, "conv-ckpt-4", turn, &format!("第 {turn} 轮"));
            note_write(&root, "conv-ckpt-4", "a.txt");
            fs::write(root.join("a.txt"), format!("v{turn}")).unwrap();
            end_turn_in(&store, &root, "conv-ckpt-4", turn).unwrap();
        }
        let listed = list_in(&store);
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].turn, 3, "最新的排在最前");
        assert_eq!(listed[2].turn, 1);

        // 回到第 2 轮之前：第 2 轮动手前文件是 v1。
        let second = listed.iter().find(|t| t.turn == 2).unwrap();
        rollback_in(&store, &root, &second.id).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v1");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn writes_from_another_project_are_not_captured() {
        let root = temp_dir("proj-a");
        let other = temp_dir("proj-b");
        let store = temp_dir("proj-store");
        fs::write(other.join("x.txt"), "other").unwrap();

        begin_turn(&root, "conv-ckpt-5", 1, "");
        note_write(&other, "conv-ckpt-5", "x.txt");
        assert!(end_turn_in(&store, &root, "conv-ckpt-5", 1).is_none());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(other);
        let _ = fs::remove_dir_all(store);
    }

    #[test]
    fn a_late_end_does_not_drop_the_newer_turn() {
        let root = temp_dir("late");
        let store = temp_dir("late-store");
        fs::write(root.join("a.txt"), "v0").unwrap();
        begin_turn(&root, "conv-ckpt-6", 2, "");
        note_write(&root, "conv-ckpt-6", "a.txt");
        // 收尾报的是上一轮（1），不能把正在进行的第 2 轮抹掉。
        assert!(end_turn_in(&store, &root, "conv-ckpt-6", 1).is_none());
        assert_eq!(active_turn("conv-ckpt-6"), Some(2));
        assert!(end_turn_in(&store, &root, "conv-ckpt-6", 2).is_some());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store);
    }
}
