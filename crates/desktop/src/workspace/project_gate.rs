//! 同一项目内多个对话同时干活时的协调（跨对话，不需要用户手动操作）。
//!
//! 桌面端可以同时跑多个对话，每个对话各自有一个在后台的 agent turn，都指向
//! 同一个项目目录。上一层的 [`super::fs_guard`] 保证「单个文件」不会被写坏
//! （原子写 + 路径锁 + CAS），本模块解决剩下三件「跨文件 / 跨对话」的事：
//!
//! 1. **验证命令闸门**（[`acquire_verification`]）：`cargo check` / `cargo test`
//!    / `npm test` 这类命令要读整个工程、还要抢构建目录的锁。同一项目里两个
//!    对话同时跑，后一个会卡在 `Blocking waiting for file lock on build
//!    directory`，最后以一个**假超时**收场。闸门按项目根路径串行化这些命令，
//!    等待有上限（[`VERIFY_WAIT`]）且可被取消，等不到也照常执行，只在结果里
//!    注明原因。
//! 2. **改动账本**（[`record_edit`] / [`edits_since`]）：记录「哪个对话在什么
//!    时候写了哪个文件」。命令失败时用它在结果里点名：这次失败期间另一个对话
//!    改了哪些文件 —— 于是模型知道这些错误来自别人未完成的改动，不会去「修」
//!    别人的半成品。
//! 3. **编辑租约**（[`other_active_writer`]）：某个对话刚写过、而且它此刻还在
//!    跑 turn 时，别的对话对这个文件的写入会被拒绝（[`EDIT_LEASE`] 秒内），
//!    避免两个对话互相覆盖、来回拉锯。
//!
//! 与 [`super::fs_guard`] 一样，所有状态都是进程级的 `static`：同一进程里的
//! 多个对话（多个后台 turn）共享它们，不需要通过界面层串联。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 等另一个对话的验证命令跑完的上限。等到就串行执行；等不到（对方是十分钟的
/// 全量测试）就照常执行，只在结果里注明，绝不无限期阻塞。
pub const VERIFY_WAIT: Duration = Duration::from_secs(8);

/// 一次写入之后「这个对话正在编辑该文件」保持多久。每次写入都会续期，所以
/// 连续改同一个文件的对话会一直持有它，而改完就走的对话 20 秒后自动放手。
pub const EDIT_LEASE: Duration = Duration::from_secs(20);

/// 闸门等待者重新检查一次（锁是否释放 / 是否被取消）的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 账本条目上限：超过就整体清空，避免长时间运行的进程无限增长。
const MAX_LEDGER: usize = 4096;

// ---------------------------------------------------------------------------
// 活跃对话集合
// ---------------------------------------------------------------------------

/// 此刻正在跑 turn 的对话（界面层把 `chat_responding` 同步进来）。
///
/// 租约拒绝要靠它区分「另一个对话正在改这个文件」和「另一个对话改完就走了」：
/// 只有前者才该被拒绝，否则改完一轮再回来改同一个文件会莫名其妙地被拦。
static ACTIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn active() -> &'static Mutex<HashSet<String>> {
    ACTIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 整体替换活跃对话集合（界面层在 turn 开始 / 结束时调用）。
pub fn set_active_scopes<I, S>(scopes: I)
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let next: HashSet<String> = scopes.into_iter().map(Into::into).collect();
    if let Ok(mut guard) = active().lock() {
        *guard = next;
    }
}

/// 某个对话此刻是否正在跑 turn。
pub fn is_active(scope: &str) -> bool {
    active()
        .lock()
        .map(|guard| guard.contains(scope))
        .unwrap_or(false)
}

/// 测试用的串行闸：活跃对话集合是进程级全局状态，多个测试同时改它就会互相
/// 干扰，凡是要动 [`set_active_scopes`] 的测试都先拿这把锁。
#[cfg(test)]
pub(crate) static ACTIVE_TEST_LOCK: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// 项目键
// ---------------------------------------------------------------------------

/// 项目的稳定键：优先用规范化的绝对路径，这样 `./app` 和 `/w/app` 指的是同一
/// 个闸门。
fn project_key(root: &Path) -> String {
    root.canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn normalize_rel(rel: &str) -> String {
    rel.trim().replace('\\', "/")
}

// ---------------------------------------------------------------------------
// 1. 验证命令闸门
// ---------------------------------------------------------------------------

struct Holder {
    scope: String,
    command: String,
}

static GATES: OnceLock<Mutex<HashMap<String, Holder>>> = OnceLock::new();

fn gates() -> &'static Mutex<HashMap<String, Holder>> {
    GATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 闸门的持有凭证：活到命令结束，`Drop` 时释放。
///
/// `key` 为 `None` 表示「本次没有真正占用闸门」（同一对话重入），释放时什么
/// 都不做，避免把外层的持有给放掉。
pub struct VerifyTicket {
    key: Option<String>,
}

impl Drop for VerifyTicket {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if let Ok(mut guard) = gates().lock() {
                guard.remove(&key);
            }
        }
    }
}

/// 申请某个项目的验证命令闸门的结果。
pub enum Gate {
    /// 拿到闸门（或无需等待），可以执行命令；凭证活到命令结束。
    Acquired(VerifyTicket),
    /// 等待超时：另一个对话的命令还在跑（`command`），本次照常执行但在结果里
    /// 注明。
    Busy {
        scope: String,
        command: String,
        waited: Duration,
    },
    /// turn 被取消，别再等了。
    Cancelled,
}

/// 申请项目 `root` 的验证命令闸门。
///
/// 已经有人持有就每 [`POLL_INTERVAL`] 重试一次，最多等 `budget`（同样受
/// `cancel` 打断）。同一对话重入不会等自己（那会死锁）。
pub fn acquire_verification(
    root: &Path,
    scope: &str,
    command: &str,
    cancel: &AtomicBool,
    budget: Duration,
) -> Gate {
    acquire_verification_notifying(root, scope, command, cancel, budget, &mut |_| {})
}

/// 与 [`acquire_verification`] 相同，但在等另一个对话放手期间大约每秒调用一次
/// `on_wait(已经等了多少秒)`：界面层据此把状态行从「正在执行-编译验证」换成
/// 「待其他对话释放后验证」，让用户看得出这条命令不是在自己跑，而是在排队。
///
/// `on_wait` 在本线程（命令的轮询线程）上执行，必须立刻返回。
pub fn acquire_verification_notifying(
    root: &Path,
    scope: &str,
    command: &str,
    cancel: &AtomicBool,
    budget: Duration,
    on_wait: &mut dyn FnMut(u64),
) -> Gate {
    let key = project_key(root);
    let started = Instant::now();
    let mut last_notice: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Gate::Cancelled;
        }
        if let Ok(mut guard) = gates().lock() {
            match guard.get(&key) {
                None => {
                    guard.insert(
                        key.clone(),
                        Holder {
                            scope: scope.to_string(),
                            command: shorten(command),
                        },
                    );
                    return Gate::Acquired(VerifyTicket { key: Some(key) });
                }
                // 同一对话已经持有：重入，不再等自己。
                Some(holder) if holder.scope == scope => {
                    return Gate::Acquired(VerifyTicket { key: None });
                }
                Some(_) => {}
            }
        }
        // 有人持有：先告诉界面「在等其他对话」，再去睡一个轮询间隔。
        if last_notice
            .map(|at| at.elapsed() >= Duration::from_secs(1))
            .unwrap_or(true)
        {
            last_notice = Some(Instant::now());
            on_wait(started.elapsed().as_secs());
        }
        if started.elapsed() >= budget {
            let holder = gates()
                .lock()
                .ok()
                .and_then(|guard| guard.get(&key).map(|h| (h.scope.clone(), h.command.clone())));
            let (holder_scope, holder_command) = holder.unwrap_or_default();
            return Gate::Busy {
                scope: holder_scope,
                command: holder_command,
                waited: started.elapsed(),
            };
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// 某个对话此刻是否正持有该项目的验证命令闸门（给界面 / 测试用）。
pub fn verification_busy(root: &Path) -> Option<String> {
    let key = project_key(root);
    gates()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&key).map(|holder| holder.command.clone()))
}

fn shorten(command: &str) -> String {
    const MAX_CHARS: usize = 60;
    let collapsed = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_CHARS {
        collapsed
    } else {
        let mut short: String = collapsed.chars().take(MAX_CHARS).collect();
        short.push('…');
        short
    }
}

// ---------------------------------------------------------------------------
// 2./3. 改动账本与编辑租约
// ---------------------------------------------------------------------------

struct Edit {
    /// 所属项目的键，用来把 `edits_since` 限制在同一个项目里。
    root: String,
    /// 工作区相对路径（`/` 分隔），直接放进给模型看的提示里。
    rel: String,
    /// 写入方（对话 id）。
    scope: String,
    at: Instant,
}

static LEDGER: OnceLock<Mutex<HashMap<String, Edit>>> = OnceLock::new();

fn ledger() -> &'static Mutex<HashMap<String, Edit>> {
    LEDGER.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记录「`scope` 刚刚写了项目 `root` 里的 `rel`」。写入成功后调用，同时续期
/// 该文件的编辑租约。
pub fn record_edit(root: &Path, rel: &str, scope: &str) {
    let key = fs_guard_absolute(&root.join(normalize_rel(rel)));
    let entry = Edit {
        root: project_key(root),
        rel: normalize_rel(rel),
        scope: scope.to_string(),
        at: Instant::now(),
    };
    if let Ok(mut guard) = ledger().lock() {
        if guard.len() >= MAX_LEDGER {
            guard.clear();
        }
        guard.insert(key, entry);
    }
}

/// 另一个**正在跑 turn** 的对话是否刚写过项目 `root` 里的 `rel`。返回它的
/// scope 与距上次写入的秒数。
///
/// 三个条件缺一不可：写的是同一个文件、写入在 `lease` 之内、对方此刻还在跑
/// turn —— 前两条防覆盖，第三条避免拦下「改完就走」的对话留下的文件。
pub fn other_active_writer(
    root: &Path,
    rel: &str,
    scope: &str,
    lease: Duration,
) -> Option<(String, u64)> {
    if scope.is_empty() {
        return None;
    }
    let key = fs_guard_absolute(&root.join(normalize_rel(rel)));
    let guard = ledger().lock().ok()?;
    let entry = guard.get(&key)?;
    if entry.scope == scope {
        return None;
    }
    let elapsed = entry.at.elapsed();
    if elapsed > lease || !is_active(&entry.scope) {
        return None;
    }
    Some((entry.scope.clone(), elapsed.as_secs()))
}

/// 自 `since` 起，**别的对话**在项目 `root` 里写过的文件：
/// `(工作区相对路径, 写入方 scope)`，按路径排序、去掉重复。
///
/// 用来在命令失败时点名「这些文件是别人改的」，所以只统计别人的改动 —— 当前
/// 对话自己的改动不构成对失败的辩解。
pub fn edits_since(root: &Path, scope: &str, since: Instant) -> Vec<(String, String)> {
    let root_key = project_key(root);
    let mut found: Vec<(String, String)> = Vec::new();
    if let Ok(guard) = ledger().lock() {
        for entry in guard.values() {
            if entry.root != root_key || entry.scope == scope || entry.at < since {
                continue;
            }
            found.push((entry.rel.clone(), entry.scope.clone()));
        }
    }
    found.sort();
    found.dedup();
    found
}

/// 与 [`super::fs_guard::absolute`] 相同的规范化键（canonicalise 文件，失败则
/// canonicalise 父目录 + 文件名），这样「新建的文件」和「已存在的文件」落到
/// 同一个键上。
fn fs_guard_absolute(path: &Path) -> String {
    super::fs_guard::absolute(path)
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-gate-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn second_verification_command_waits_for_the_first() {
        let root = temp_dir("serial");
        let root_a = root.clone();
        let root_b = root.clone();
        let held = Arc::new(AtomicBool::new(false));
        let held_for_a = held.clone();

        // 第一个对话拿到闸门，握住 300ms。
        let first = std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let Gate::Acquired(ticket) = acquire_verification(
                &root_a,
                "conv-a",
                "cargo test",
                &cancel,
                Duration::from_secs(5),
            ) else {
                panic!("conv-a 应该拿到闸门");
            };
            held_for_a.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            drop(ticket);
        });
        while !held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }

        // 第二个对话等它跑完，而不是并行去抢构建目录锁。
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let gate = acquire_verification(
            &root_b,
            "conv-b",
            "cargo check",
            &cancel,
            Duration::from_secs(5),
        );
        assert!(matches!(gate, Gate::Acquired(_)), "应当等到闸门");
        assert!(
            started.elapsed() >= Duration::from_millis(200),
            "第二个命令应当等过第一个持有的时间"
        );
        first.join().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn waiting_is_bounded_and_reports_the_holder() {
        let root = temp_dir("busy");
        let cancel = AtomicBool::new(false);
        let Gate::Acquired(_held) =
            acquire_verification(&root, "conv-a", "cargo test --all", &cancel, Duration::ZERO)
        else {
            panic!("第一个应当立刻拿到闸门");
        };

        let started = Instant::now();
        let gate = acquire_verification(
            &root,
            "conv-b",
            "cargo check",
            &cancel,
            Duration::from_millis(150),
        );
        match gate {
            Gate::Busy { scope, command, .. } => {
                assert_eq!(scope, "conv-a");
                assert_eq!(command, "cargo test --all");
            }
            _ => panic!("等不到闸门时应当返回 Busy"),
        }
        assert!(started.elapsed() < Duration::from_secs(2), "等待必须有上限");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cancelling_stops_the_wait_immediately() {
        let root = temp_dir("cancel");
        let cancel = AtomicBool::new(false);
        let Gate::Acquired(_held) =
            acquire_verification(&root, "conv-a", "cargo test", &cancel, Duration::ZERO)
        else {
            panic!("第一个应当立刻拿到闸门");
        };

        let cancel_b = AtomicBool::new(false);
        cancel_b.store(true, Ordering::SeqCst);
        let gate = acquire_verification(
            &root,
            "conv-b",
            "cargo check",
            &cancel_b,
            Duration::from_secs(30),
        );
        assert!(matches!(gate, Gate::Cancelled));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_same_conversation_does_not_wait_on_itself() {
        let root = temp_dir("reentrant");
        let cancel = AtomicBool::new(false);
        let Gate::Acquired(first) =
            acquire_verification(&root, "conv-a", "cargo test", &cancel, Duration::ZERO)
        else {
            panic!("应当拿到闸门");
        };
        // 重入：立刻拿到一个空凭证，而且释放它不会把外层的持有放掉。
        let second =
            acquire_verification(&root, "conv-a", "cargo check", &cancel, Duration::ZERO);
        assert!(matches!(second, Gate::Acquired(_)));
        drop(second);
        assert!(verification_busy(&root).is_some(), "外层持有必须还在");
        drop(first);
        assert!(verification_busy(&root).is_none(), "凭证释放后闸门空出来");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edits_since_only_lists_other_conversations() {
        let root = temp_dir("ledger");
        let since = Instant::now();
        record_edit(&root, "src/a.rs", "conv-a");
        record_edit(&root, "src/b.rs", "conv-b");
        record_edit(&root, "src/c.rs", "conv-a");

        // conv-a 视角：只看到 conv-b 改的 b.rs。
        let hits = edits_since(&root, "conv-a", since);
        assert_eq!(
            hits,
            vec![("src/b.rs".to_string(), "conv-b".to_string())]
        );

        // 别的项目同名文件不算。
        let other = temp_dir("ledger-other");
        assert!(edits_since(&other, "conv-a", since).is_empty());

        // 早于 `since` 的改动不算。
        let later = Instant::now();
        assert!(edits_since(&root, "conv-a", later).is_empty());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }

    #[test]
    fn lease_blocks_only_when_the_other_conversation_is_still_running() {
        let _serial = ACTIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = temp_dir("lease");
        record_edit(&root, "src/a.rs", "conv-lease-1");

        // 对方不在跑 turn：不拦（它已经改完了）。
        set_active_scopes(Vec::<String>::new());
        assert!(other_active_writer(&root, "src/a.rs", "conv-other", EDIT_LEASE).is_none());

        // 对方正在跑 turn：拦，并报告写入方。
        set_active_scopes(["conv-lease-1".to_string()]);
        let (writer, _secs) =
            other_active_writer(&root, "src/a.rs", "conv-other", EDIT_LEASE).unwrap();
        assert_eq!(writer, "conv-lease-1");

        // 自己写自己的文件从来不被拦。
        assert!(other_active_writer(&root, "src/a.rs", "conv-lease-1", EDIT_LEASE).is_none());
        // 没写过的文件也不被拦。
        assert!(other_active_writer(&root, "src/other.rs", "conv-other", EDIT_LEASE).is_none());
        // 租约过期不拦（传一个很短的租约等价于「很久以前写的」）。
        assert!(other_active_writer(&root, "src/a.rs", "conv-other", Duration::ZERO).is_none());

        set_active_scopes(Vec::<String>::new());
        let _ = std::fs::remove_dir_all(root);
    }
}
