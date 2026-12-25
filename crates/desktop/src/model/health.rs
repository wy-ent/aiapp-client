//! 模型健康统计：按（配置 id + 模型名）分别记录模型请求的超时 / 失败 / 限流次数，
//! 以本地日期分天累计。
//!
//! 每次模型请求失败时（`model::api` 的失败分支）都会调用 [`note_error`]，把错误
//! 文本归到三类之一（限流 / 超时 / 失败）并记到发起这次请求的那个模型头上。选模型
//! 列表每个模型行尾的健康点看的是该模型的「今天」，悬浮详情卡里的「今天 / 本周 /
//! 本月」不是三份独立计数，而是同一份按天记录在三个时间窗口上的求和（见
//! [`periods_in`]），这样跨天、跨周、跨月都不需要零点跑定时任务去清零。
//!
//! 存储：`~/.config/aiapp/model_health.json`，`{ "models": { "<配置 id>": {
//! "<模型名>": { "天序号": {...} } } } }`。规模上限：每个模型只保留最近
//! [`KEEP_DAYS`] 天，裁空的模型整条丢掉，所以内存与文件都有固定上限（还在用的
//! 模型数 × 62 条 × 3 个整数）。落盘走后台线程去抖（[`SAVE_DEBOUNCE`]），失败
//! 路径上只更新内存 + 标脏，不做同步文件 IO；离屏快照（`prefs::is_ephemeral()`）
//! 既不读也不写。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 保留的天数上限：本月最早要看到当月 1 号（最多 31 天前），再留一个月余量。
pub const KEEP_DAYS: i64 = 62;

/// 后台写盘的去抖间隔：连续失败（自动重试连撞 429）只写一次。
const SAVE_DEBOUNCE: Duration = Duration::from_secs(2);

const FILE_NAME: &str = "model_health.json";

/// 一类模型请求异常：一次失败只记一类，按 限流 > 超时 > 失败 的顺序判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthKind {
    Timeout,
    Failure,
    RateLimit,
}

/// 一天的各类异常次数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayCounts {
    pub timeout: u64,
    pub failure: u64,
    pub rate_limit: u64,
}

impl DayCounts {
    fn slot_mut(&mut self, kind: HealthKind) -> &mut u64 {
        match kind {
            HealthKind::Timeout => &mut self.timeout,
            HealthKind::Failure => &mut self.failure,
            HealthKind::RateLimit => &mut self.rate_limit,
        }
    }

    fn add(&mut self, other: &DayCounts) {
        self.timeout = self.timeout.saturating_add(other.timeout);
        self.failure = self.failure.saturating_add(other.failure);
        self.rate_limit = self.rate_limit.saturating_add(other.rate_limit);
    }

    /// 三类之和：模型行尾的健康点与详情卡顶部「今日 N 次异常」都用它。
    pub fn total(&self) -> u64 {
        self.timeout.saturating_add(self.failure).saturating_add(self.rate_limit)
    }
}

/// 三个时间窗口上的求和结果，直接给界面用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HealthPeriods {
    /// 今天（本地零点起）。
    pub today: DayCounts,
    /// 本周（本周一零点起）。
    pub week: DayCounts,
    /// 本月（当月 1 号零点起）。
    pub month: DayCounts,
}

/// 一个模型的按天记录：Unix 天序号（1970-01-01 = 0，按本地日期折算）→ 当天次数。
pub type Days = BTreeMap<i64, DayCounts>;

/// 落盘的记录：配置 id → 模型名 → 按天记录。
///
/// 按「配置 id + 模型名」分开记，是因为同一个模型名挂在不同配置（不同地址 / Key）
/// 上是两个会各自超时、各自限流的东西；反过来同一份配置下开了多个模型时，也要能
/// 分别看到每个模型的健康情况。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthData {
    pub models: BTreeMap<String, BTreeMap<String, Days>>,
}

impl HealthData {
    /// 记一次异常；配置 id 或模型名是空的（临时配置 / 还没填模型名）就记不到任何
    /// 模型头上，直接跳过。顺手把这个模型早于 [`KEEP_DAYS`] 的日期裁掉。
    pub fn record(&mut self, config_id: &str, model: &str, kind: HealthKind, day: i64) {
        let model = model.trim();
        if config_id.is_empty() || model.is_empty() {
            return;
        }
        let days = self
            .models
            .entry(config_id.to_string())
            .or_default()
            .entry(model.to_string())
            .or_default();
        let counts = days.entry(day).or_default();
        let slot = counts.slot_mut(kind);
        *slot = slot.saturating_add(1);
        prune_days(days, day);
    }

    /// 所有模型都只保留 `today` 往前 [`KEEP_DAYS`] 天以内的记录；裁空了的模型整条
    /// 丢掉，已经不在用（或被删掉）的模型不会一直留在文件里。
    pub fn prune(&mut self, today: i64) {
        for days in self.models.values_mut() {
            for model_days in days.values_mut() {
                prune_days(model_days, today);
            }
            days.retain(|_, model_days| !model_days.is_empty());
        }
        self.models.retain(|_, days| !days.is_empty());
    }

    /// 某个模型的按天记录；没记过就是 `None`。
    pub fn days_for(&self, config_id: &str, model: &str) -> Option<&Days> {
        self.models.get(config_id)?.get(model.trim())
    }
}

fn prune_days(days: &mut Days, today: i64) {
    let cutoff = today - KEEP_DAYS;
    days.retain(|day, _| *day >= cutoff);
}

/// 把一个模型的按天记录在「今天 / 本周 / 本月」三个窗口上求和。
///
/// 日期是连续的整数天序号，窗口边界就是三个整数：今天 = `today`，本周一 =
/// `today - weekday_monday_first(today)`，本月 1 号 = `days_from_civil(年, 月, 1)`。
pub fn periods_in(days: &Days, today: i64) -> HealthPeriods {
    let week_start = today - weekday_monday_first(today);
    let (year, month, _) = civil_from_days(today);
    let month_start = days_from_civil(year, month, 1);
    let mut out = HealthPeriods::default();
    // 从三个窗口里最早的那个开始扫：本周的前几天可能落在上个月（如 12-01 是周二，
    // 本周一就是 11-30），所以取下界是 month_start 与 week_start 里更早的那个（≤ 38 条）。
    let from = month_start.min(week_start);
    for (&day, counts) in days.range(from..=today) {
        if day >= month_start {
            out.month.add(counts);
        }
        if day >= week_start {
            out.week.add(counts);
        }
        if day == today {
            out.today.add(counts);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 日历换算（本地日期 ↔ Unix 天序号）
// ---------------------------------------------------------------------------

/// 公历日期 → Unix 天序号（1970-01-01 = 0）。Howard Hinnant 的 civil_from_days
/// 逆运算，对 1970 年之前同样成立（`div_euclid` 口径的手写除法）。
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Unix 天序号 → 公历日期 `(年, 月, 日)`。
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// 星期几，周一 = 0（1970-01-01 是周四，序号 0 对应 3）。
fn weekday_monday_first(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// Unix 秒 → 本地日期对应的天序号。
///
/// macOS / Linux 走 `libc::localtime_r` 拿本地时区的年月日（`tm_gmtoff` 字段不是
/// 各平台都有，直接取年月日最稳）；其他平台退回 UTC。
#[cfg(unix)]
fn local_day_number(unix_secs: i64) -> i64 {
    let time = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // `localtime_r` 是线程安全版本，失败时返回空指针（时间戳超出可表示范围）。
    let ok = unsafe { !libc::localtime_r(&time, &mut tm).is_null() };
    if ok {
        days_from_civil(tm.tm_year as i64 + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32)
    } else {
        unix_secs.div_euclid(86_400)
    }
}

#[cfg(not(unix))]
fn local_day_number(unix_secs: i64) -> i64 {
    unix_secs.div_euclid(86_400)
}

/// 今天（本地日期）的天序号。
pub fn today_number() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    local_day_number(secs)
}

// ---------------------------------------------------------------------------
// 错误归类
// ---------------------------------------------------------------------------

/// 错误文本里出现这些片段就算「超时」：超时文案（中英文）与网关超时 504。
const TIMEOUT_NEEDLES: [&str; 5] = ["请求超时", "timed out", "timeout", "http 504", "status 504"];

fn is_timeout_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    TIMEOUT_NEEDLES.iter().any(|needle| lower.contains(needle))
}

/// 把一次模型请求失败归类；用户主动取消（`REQUEST_CANCELLED`）不算异常，返回
/// `None`。
pub fn classify_error(text: &str) -> Option<HealthKind> {
    if text == crate::model::api::REQUEST_CANCELLED {
        return None;
    }
    if crate::model::api::is_rate_limit_error(text) {
        return Some(HealthKind::RateLimit);
    }
    if is_timeout_error(text) {
        return Some(HealthKind::Timeout);
    }
    Some(HealthKind::Failure)
}

/// 记一次模型请求失败（`model::api` 的各个失败分支都走这里）：归到
/// `(config_id, model)` 那个模型自己的计数里。
pub fn note_error(config_id: &str, model: &str, text: &str) {
    if let Some(kind) = classify_error(text) {
        record(config_id, model, kind);
    }
}

// ---------------------------------------------------------------------------
// 进程级存储：惰性载入 + 去抖后台写
// ---------------------------------------------------------------------------

struct Store {
    /// 按模型 + 按天记录；只在 `record` / `snapshot` / 写盘取快照时短暂上锁。
    data: Mutex<HealthData>,
    /// 有未写盘的改动。
    dirty: AtomicBool,
    /// 写盘线程已经起来了（一个进程最多一个）。
    writer_started: AtomicBool,
}

/// 进程内唯一的模型健康存储。首次 [`record`] / [`snapshot`] 时惰性初始化。
static STORE: OnceLock<Store> = OnceLock::new();

fn store() -> &'static Store {
    STORE.get_or_init(|| Store {
        data: Mutex::new(load_file()),
        dirty: AtomicBool::new(false),
        writer_started: AtomicBool::new(false),
    })
}

fn lock(data: &Mutex<HealthData>) -> MutexGuard<'_, HealthData> {
    data.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn store_path() -> PathBuf {
    crate::core::prefs::config_dir().join(FILE_NAME)
}

/// 读到的文件内容怎么处理。
enum StoredFile {
    /// 正常载入（已按今天裁过日期）。
    Loaded(HealthData),
    /// 上一版的「所有模型合计」格式：那些次数分不到具体模型头上。
    Legacy,
    /// 解析不了。
    Unparsable,
}

/// 解析 `model_health.json` 的内容。
///
/// 上一版文件是 `{ "days": {...} }`（全部模型混在一起合计），没法拆回具体模型，
/// 只能丢掉——调用方会把它备份成 `model_health.json.v1.bak` 再从头记。
fn parse_stored(text: &str) -> StoredFile {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return StoredFile::Unparsable,
    };
    if value.get("days").is_some() && value.get("models").is_none() {
        return StoredFile::Legacy;
    }
    match serde_json::from_value::<HealthData>(value) {
        Ok(mut data) => {
            data.prune(today_number());
            StoredFile::Loaded(data)
        }
        Err(_) => StoredFile::Unparsable,
    }
}

/// 读 `model_health.json`；读不到就是空记录，解析失败把原文件备份到
/// `model_health.json.corrupt.bak`，上一版的合计格式备份到
/// `model_health.json.v1.bak`，然后从头开始（与 `prefs.json` 同样的处理）。
fn load_file() -> HealthData {
    if crate::core::prefs::is_ephemeral() {
        return HealthData::default();
    }
    let path = store_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => return HealthData::default(),
    };
    match parse_stored(&text) {
        StoredFile::Loaded(data) => data,
        StoredFile::Legacy => {
            let backup = path.with_file_name("model_health.json.v1.bak");
            let _ = std::fs::write(&backup, &text);
            HealthData::default()
        }
        StoredFile::Unparsable => {
            let backup = path.with_file_name("model_health.json.corrupt.bak");
            let _ = std::fs::write(&backup, &text);
            eprintln!(
                "aiapp: {} {}; {} {}",
                path.display(),
                crate::ui::i18n::tr("无法解析", "could not be parsed"),
                crate::ui::i18n::tr("已备份到", "backed up to"),
                backup.display()
            );
            HealthData::default()
        }
    }
}

fn save_file(data: &HealthData) -> std::io::Result<()> {
    if crate::core::prefs::is_ephemeral() {
        return Ok(());
    }
    let text = serde_json::to_string(data)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    crate::core::prefs::write_atomic_with(&store_path(), |tmp| std::fs::write(tmp, &text))
}

/// 记一次模型请求异常（今天，记到 `(config_id, model)` 那个模型头上）。失败路径
/// 只更新内存并标脏，写盘交给后台线程。
pub fn record(config_id: &str, model: &str, kind: HealthKind) {
    let store = store();
    {
        let mut data = lock(&store.data);
        data.record(config_id, model, kind, today_number());
    }
    store.dirty.store(true, Ordering::Release);
    ensure_writer(store);
}

/// 后台写盘线程：进程内只起一个，每 [`SAVE_DEBOUNCE`] 检查一次脏标记，
/// 有改动就把当前记录写回文件。线程常驻（只在脏时写文件），不会累积状态。
fn ensure_writer(store: &'static Store) {
    if store.writer_started.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("model-health-save".to_string())
        .spawn(move || loop {
            std::thread::sleep(SAVE_DEBOUNCE);
            if !store.dirty.swap(false, Ordering::AcqRel) {
                continue;
            }
            let snapshot = lock(&store.data).clone();
            if let Err(err) = save_file(&snapshot) {
                eprintln!(
                    "aiapp: {} model_health.json ({err})",
                    crate::ui::i18n::tr("写入失败", "failed to write")
                );
            }
        });
    if spawned.is_err() {
        // 起不了线程就退回同步写，至少不把这次记录丢掉。
        store.writer_started.store(false, Ordering::Release);
        let snapshot = lock(&store.data).clone();
        let _ = save_file(&snapshot);
    }
}

/// 某个模型当前「今天 / 本周 / 本月」的健康统计。选模型列表每帧每个模型调一次，
/// 只做一次上锁 + 最多 38 条记录的求和，不做 IO；没记过的模型全是 0。
pub fn snapshot(config_id: &str, model: &str) -> HealthPeriods {
    let store = store();
    let today = today_number();
    let data = lock(&store.data);
    match data.days_for(config_id, model) {
        Some(days) => periods_in(days, today),
        None => HealthPeriods::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = "cfg-1";
    const MODEL: &str = "hunyuan-turbo";

    fn periods_of(data: &HealthData, today: i64) -> HealthPeriods {
        periods_in(data.days_for(CFG, MODEL).unwrap(), today)
    }

    #[test]
    fn civil_days_round_trip() {
        // 1970-01-01 是序号 0，往前一天是 1969-12-31。
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        // 2026-12-24：与 Unix 时间戳 1797... 对得上（只断言往返一致 + 闰年）。
        for days in [-20_000i64, -1, 0, 1, 365, 20_732, 20_777] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(civil_from_days(days_from_civil(2026, 12, 24)), (2026, 12, 24));
    }

    #[test]
    fn weekday_is_monday_first() {
        // 1970-01-01 周四 → 3；1970-01-05 周一 → 0；1970-01-04 周日 → 6。
        assert_eq!(weekday_monday_first(0), 3);
        assert_eq!(weekday_monday_first(4), 0);
        assert_eq!(weekday_monday_first(3), 6);
    }

    #[test]
    fn periods_split_today_week_month() {
        let today = days_from_civil(2026, 12, 24); // 周四，本周一 = 12-21
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::Timeout, today);
        data.record(CFG, MODEL, HealthKind::RateLimit, today);
        data.record(CFG, MODEL, HealthKind::Failure, today - 1); // 本周三，不是今天
        data.record(CFG, MODEL, HealthKind::RateLimit, today - 3); // 12-21 周一，属于本周
        data.record(CFG, MODEL, HealthKind::Timeout, today - 4); // 12-20 周日，只在月内
        data.record(CFG, MODEL, HealthKind::Failure, today - 30); // 上个月
        data.record(CFG, MODEL, HealthKind::RateLimit, today - 40); // 上个月，但仍保留在数据里

        let p = periods_of(&data, today);
        assert_eq!(p.today, DayCounts { timeout: 1, failure: 0, rate_limit: 1 });
        assert_eq!(p.week, DayCounts { timeout: 1, failure: 1, rate_limit: 2 });
        assert_eq!(p.month, DayCounts { timeout: 2, failure: 1, rate_limit: 2 });
        assert_eq!(p.today.total(), 2);
    }

    #[test]
    fn windows_cross_month_boundary_independently() {
        // 2026-12-01 是周二：本周一 = 11-30（属于上个月）。11-30 的那次失败算本周，
        // 但不算本月（本月从 12-01 零点起）。
        let today = days_from_civil(2026, 12, 1);
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::Failure, today - 1);
        data.record(CFG, MODEL, HealthKind::Failure, today);
        let p = periods_of(&data, today);
        assert_eq!(p.today, DayCounts { timeout: 0, failure: 1, rate_limit: 0 });
        assert_eq!(p.week, DayCounts { timeout: 0, failure: 2, rate_limit: 0 });
        assert_eq!(p.month, DayCounts { timeout: 0, failure: 1, rate_limit: 0 });
    }

    #[test]
    fn counts_are_kept_per_model_and_per_config() {
        let today = days_from_civil(2026, 12, 24);
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::RateLimit, today);
        // 同一份配置下另一个模型、以及别的配置下的同名模型，都各自计数。
        data.record(CFG, "hunyuan-lite", HealthKind::Timeout, today);
        data.record("cfg-2", MODEL, HealthKind::Failure, today);

        assert_eq!(periods_of(&data, today).today, DayCounts { timeout: 0, failure: 0, rate_limit: 1 });
        let lite = periods_in(data.days_for(CFG, "hunyuan-lite").unwrap(), today);
        assert_eq!(lite.today, DayCounts { timeout: 1, failure: 0, rate_limit: 0 });
        let other = periods_in(data.days_for("cfg-2", MODEL).unwrap(), today);
        assert_eq!(other.today, DayCounts { timeout: 0, failure: 1, rate_limit: 0 });
        // 没记过的模型什么都没有。
        assert!(data.days_for(CFG, "deepseek-coder").is_none());
    }

    #[test]
    fn record_needs_both_config_and_model() {
        let today = days_from_civil(2026, 12, 24);
        let mut data = HealthData::default();
        // 临时配置没 id、或还没填模型名：记不到任何模型头上，不产生空桶。
        data.record("", MODEL, HealthKind::Failure, today);
        data.record(CFG, "   ", HealthKind::Failure, today);
        assert!(data.models.is_empty());
    }

    #[test]
    fn record_prunes_older_than_keep_days() {
        let today = days_from_civil(2026, 12, 24);
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::Timeout, today - KEEP_DAYS);
        assert_eq!(data.days_for(CFG, MODEL).unwrap().len(), 1);
        data.record(CFG, MODEL, HealthKind::Timeout, today);
        assert_eq!(data.days_for(CFG, MODEL).unwrap().len(), 2);
        // 再往后的记录会把最早那一天裁掉。
        data.record(CFG, MODEL, HealthKind::Timeout, today + 1);
        let days = data.days_for(CFG, MODEL).unwrap();
        assert_eq!(days.len(), 2);
        assert!(!days.contains_key(&(today - KEEP_DAYS)));
    }

    #[test]
    fn prune_drops_models_with_no_recent_days() {
        let today = days_from_civil(2026, 12, 24);
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::Timeout, today - KEEP_DAYS - 1);
        data.record(CFG, "hunyuan-lite", HealthKind::Failure, today);
        data.prune(today);
        assert!(data.days_for(CFG, MODEL).is_none());
        assert!(data.days_for(CFG, "hunyuan-lite").is_some());
        // 全裁空了之后，连配置那一层也不留。
        let mut empty = HealthData::default();
        empty.record(CFG, MODEL, HealthKind::Timeout, today - KEEP_DAYS - 1);
        empty.prune(today);
        assert!(empty.models.is_empty());
    }

    #[test]
    fn classifies_errors_into_three_buckets() {
        assert_eq!(
            classify_error("HTTP 429：TPM:10000000 / RPM:600"),
            Some(HealthKind::RateLimit)
        );
        assert_eq!(classify_error("请求超时（180 秒）"), Some(HealthKind::Timeout));
        assert_eq!(
            classify_error("Connection failed: Operation timed out"),
            Some(HealthKind::Timeout)
        );
        assert_eq!(classify_error("HTTP 401：invalid api key"), Some(HealthKind::Failure));
        assert_eq!(classify_error(crate::model::api::REQUEST_CANCELLED), None);
    }

    #[test]
    fn json_round_trip_keeps_model_and_day_keys() {
        let today = days_from_civil(2026, 12, 24);
        let mut data = HealthData::default();
        data.record(CFG, MODEL, HealthKind::RateLimit, today);
        data.record(CFG, MODEL, HealthKind::RateLimit, today);
        data.record(CFG, MODEL, HealthKind::Timeout, today - 1);
        data.record("cfg-2", "deepseek-chat", HealthKind::Failure, today);
        let text = serde_json::to_string(&data).unwrap();
        let back: HealthData = serde_json::from_str(&text).unwrap();
        assert_eq!(back, data);
        // 文件里缺字段（老版本 / 手改过）也能读出来。
        let sparse: HealthData = serde_json::from_str(
            r#"{"models":{"cfg-1":{"hunyuan-turbo":{"100":{"timeout":2}}}}}"#,
        )
        .unwrap();
        let days = sparse.days_for(CFG, MODEL).unwrap();
        assert_eq!(days.get(&100).map(|c| c.timeout), Some(2));
        assert_eq!(days.get(&100).map(|c| c.failure), Some(0));
    }

    #[test]
    fn legacy_aggregate_file_is_detected() {
        // 上一版存的是全部模型合计的 { "days": ... }：拆不回具体模型，标成 Legacy。
        assert!(matches!(
            parse_stored(r#"{"days":{"100":{"timeout":2}}}"#),
            StoredFile::Legacy
        ));
        // 新格式正常载入，顺手按今天裁日期。
        let today = today_number();
        let fresh = format!(
            r#"{{"models":{{"cfg-1":{{"m":{{"{today}":{{"failure":1}}}}}}}}}}"#
        );
        match parse_stored(&fresh) {
            StoredFile::Loaded(data) => {
                assert_eq!(data.days_for("cfg-1", "m").unwrap().get(&today).map(|c| c.failure), Some(1))
            }
            _ => panic!("new-format file should load"),
        }
        // 空对象（或没写过的空文件内容）按空记录载入。
        assert!(matches!(parse_stored("{}"), StoredFile::Loaded(data) if data.models.is_empty()));
        assert!(matches!(parse_stored("not json"), StoredFile::Unparsable));
    }
}
