//! 进程级的模型请求闸门（rate gate）。
//!
//! 一次对话里，模型请求天然是串行的（agent 循环拿到回复才发下一轮），但整个
//! 进程并不只有一路请求：
//!
//! * **多对话**：每个会话各自在后台跑一个 turn，多个会话同时进行时会同时发请求；
//! * **团队协作**（[`crate::agent::team`]）：一次协作会并行拉起全部成员子 agent；
//! * **附带请求**：标题生成、历史压缩摘要。
//!
//! 服务端的 TPM / RPM 配额是按「账号 + 模型」的分钟级滑动窗口统计的，与客户端有
//! 几路请求无关。所以只要在**进程内**统一排队，就能避免自己把自己打成 429：
//!
//! 1. 同时在飞的请求数上限（[`Config::max_concurrency`]）；
//! 2. 两次请求发起之间的最小间隔（[`Config::min_gap`]，错峰，削掉并行成员的瞬时爆发）；
//! 3. **全局冷却**：任何一路收到 429，整个进程一起等（其余请求排队，不再继续撞墙）。
//!    冷却时长优先用服务端给的 `Retry-After`，没有则用 [`Config::default_cooldown`]；
//! 4. **配额学习**：429 的报错里通常会带配额档位（如 `TPM:10000000 / RPM:600`），
//!    解析出来后按档位的 80% 做本地预算控制：一分钟窗口内的 token / 请求数将满时，
//!    后续请求排队等到窗口滑过去，而不是等撞上限再重试。
//!
//! 窗口内的 token 用量在请求发起前用估算值计入，请求完成后用 provider 上报的真实
//! 用量校正差额（只补记差额，不重复计）。

use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// 默认的同时在飞请求上限。超过的请求在闸门里排队。
pub const DEFAULT_MAX_CONCURRENCY: usize = 3;
/// 默认的请求最小间隔（错峰），毫秒。
pub const DEFAULT_MIN_GAP_MS: u64 = 150;
/// 限流窗口：TPM / RPM 都是「每分钟」窗口。
const WINDOW: Duration = Duration::from_secs(60);
/// 默认的 429 冷却时长（对方没给 `Retry-After` 时），秒。
pub const DEFAULT_COOLDOWN_SECS: u64 = 30;
/// 单次冷却的上限，防止异常的超大 `Retry-After` 把进程卡死。
const MAX_COOLDOWN: Duration = Duration::from_secs(120);
/// 单次排队等待的上限：超过后直接放行去试（宁可能失败一次，也不要无限挂住）。
const MAX_WAIT: Duration = Duration::from_secs(120);
/// 轮询步长：纯并发等待时靠它被唤醒（收到通知则立即醒来）。
const POLL: Duration = Duration::from_millis(40);

/// 并发上限的可选区间（设置界面步进器的范围）。
pub const CONCURRENCY_RANGE: RangeInclusive<usize> = 1..=8;
/// 请求最小间隔的可选上限（毫秒）。
pub const MIN_GAP_MS_MAX: u64 = 2_000;
/// 429 默认冷却的可选区间（秒）；上限与 [`MAX_COOLDOWN`] 一致。
pub const COOLDOWN_RANGE: RangeInclusive<u64> = 5..=120;

/// 闸门参数，可在设置界面（大模型 API → 请求限流）里调整。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// 同时在飞的模型请求上限。
    pub max_concurrency: usize,
    /// 两次请求发起之间的最小间隔（错峰）。
    pub min_gap: Duration,
    /// 收到 429 但对方没给 `Retry-After` 时的默认冷却时长。
    pub default_cooldown: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            min_gap: default_min_gap(),
            default_cooldown: Duration::from_secs(DEFAULT_COOLDOWN_SECS),
        }
    }
}

impl Config {
    /// 用设置界面里的三个数值构造（最小间隔按毫秒、冷却按秒），
    /// 越界的值（手改 prefs.json 之类）会被钳回可选区间。
    pub fn from_values(max_concurrency: usize, min_gap_ms: u64, cooldown_secs: u64) -> Self {
        Self {
            max_concurrency: max_concurrency.clamp(*CONCURRENCY_RANGE.start(), *CONCURRENCY_RANGE.end()),
            min_gap: Duration::from_millis(min_gap_ms.min(MIN_GAP_MS_MAX)),
            default_cooldown: Duration::from_secs(
                cooldown_secs.clamp(*COOLDOWN_RANGE.start(), *COOLDOWN_RANGE.end()),
            ),
        }
    }

    /// 最小间隔的毫秒数（设置界面显示用）。
    pub fn min_gap_ms(self) -> u64 {
        self.min_gap.as_millis() as u64
    }

    /// 默认冷却的秒数（设置界面显示用）。
    pub fn default_cooldown_secs(self) -> u64 {
        self.default_cooldown.as_secs()
    }
}

#[derive(Default)]
struct State {
    /// 当前生效的闸门参数（设置界面改完立即生效）。
    config: Config,
    /// 在飞请求数。
    in_flight: usize,
    /// 全局冷却截止时间（收到 429 后设置）。
    cooldown_until: Option<Instant>,
    /// 上一次请求发起时间（用于错峰）。
    last_start: Option<Instant>,
    /// 一分钟窗口内的 token 用量：`(计入时间, tokens)`。
    tokens: VecDeque<(Instant, u64)>,
    /// 一分钟窗口内的请求发起时间。
    starts: VecDeque<Instant>,
    /// 本地 TPM 预算（由 429 报错里的配额档位推算），`None` 表示还没学到、不限制。
    tpm_budget: Option<u64>,
    /// 本地 RPM 预算，同上。
    rpm_budget: Option<u32>,
}

/// 进程内唯一的请求闸门。
pub struct RateGate {
    state: Mutex<State>,
    cv: Condvar,
}

impl RateGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
        }
    }

    #[cfg(test)]
    fn with_limits(max_concurrency: usize, min_gap: Duration) -> Self {
        let gate = Self::new();
        gate.lock().config = Config {
            max_concurrency,
            min_gap,
            default_cooldown: Duration::from_secs(DEFAULT_COOLDOWN_SECS),
        };
        gate
    }

    /// 运行时更新闸门参数（设置界面改完立即生效，并叫醒排队的请求）。
    ///
    /// 已经设置的全局冷却不受影响：那是一次真实 429 换来的等待，不该因为
    /// 用户调小了参数就提前结束。
    pub fn set_config(&self, config: Config) {
        let mut state = self.lock();
        state.config = config;
        drop(state);
        self.cv.notify_all();
    }

    /// 当前生效的参数。
    pub fn config(&self) -> Config {
        self.lock().config
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// 排队拿一个请求名额（[`Permit`]，drop 时归还）。`cancel` 被翻成 `true`
    /// 时返回 `None`；`est_tokens` 是本次请求的预估输入 token 数，用于 TPM 预算。
    pub fn acquire(&self, cancel: Option<&AtomicBool>, est_tokens: u64) -> Option<Permit<'_>> {
        let queued_at = Instant::now();
        let mut state = self.lock();
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return None;
            }
            let now = Instant::now();
            prune(&mut state, now);
            // 等太久了就直接放行：宁可让服务端判一次，也不要无限挂住这一轮。
            if queued_at.elapsed() >= MAX_WAIT {
                return Some(self.grant(&mut state, now, est_tokens));
            }
            let wait = self.wait_needed(&state, now, est_tokens);
            match wait {
                None => return Some(self.grant(&mut state, now, est_tokens)),
                Some(duration) => {
                    let step = duration.min(POLL);
                    let (guard, _) = self
                        .cv
                        .wait_timeout(state, step)
                        .unwrap_or_else(|err| err.into_inner());
                    state = guard;
                }
            }
        }
    }

    fn grant(&self, state: &mut State, now: Instant, est_tokens: u64) -> Permit<'_> {
        state.in_flight += 1;
        state.last_start = Some(now);
        state.starts.push_back(now);
        if est_tokens > 0 {
            state.tokens.push_back((now, est_tokens));
        }
        Permit {
            gate: self,
            est_tokens,
        }
    }

    /// 还要等多久才能发下一个请求；`None` 表示现在就可以发。
    fn wait_needed(&self, state: &State, now: Instant, est_tokens: u64) -> Option<Duration> {
        // 1. 全局冷却（任何一路收到 429 都会设置它）。
        if let Some(until) = state.cooldown_until {
            if until > now {
                return Some(until - now);
            }
        }
        // 2. 并发上限。
        if state.in_flight >= state.config.max_concurrency {
            return Some(POLL);
        }
        // 3. 最小间隔（多成员 / 多会话同时发起时错峰）。
        if !state.config.min_gap.is_zero() {
            if let Some(last) = state.last_start {
                let next = last + state.config.min_gap;
                if next > now {
                    return Some(next - now);
                }
            }
        }
        // 4. RPM 预算：窗口内请求数满了就等最早那个滑出窗口。
        if let Some(rpm) = state.rpm_budget {
            if rpm > 0 && state.starts.len() >= rpm as usize {
                if let Some(oldest) = state.starts.front() {
                    let until = *oldest + WINDOW;
                    if until > now {
                        return Some(until - now);
                    }
                }
            }
        }
        // 5. TPM 预算：窗口内 token 加本次预估将超预算时，等前面的滑出窗口。
        if let Some(budget) = state.tpm_budget {
            if budget > 0 {
                let mut sum: u64 = state.tokens.iter().map(|(_, tokens)| *tokens).sum();
                if sum.saturating_add(est_tokens) > budget {
                    for (at, tokens) in state.tokens.iter() {
                        sum = sum.saturating_sub(*tokens);
                        if sum.saturating_add(est_tokens) <= budget {
                            let until = *at + WINDOW;
                            if until > now {
                                return Some(until - now);
                            }
                            return None;
                        }
                    }
                    // 即使清空整个窗口也放不下这一次请求：放行，别卡死。
                    return None;
                }
            }
        }
        None
    }

    /// 记录一次限流（429）：设置全局冷却，并从报错文本里学习配额档位。
    ///
    /// `retry_after` 来自 `Retry-After` 响应头（或错误体里的同名字段）。
    pub fn note_rate_limit(&self, retry_after: Option<Duration>, error_text: &str) {
        let (tpm, rpm) = parse_budget_limits(error_text);
        let mut state = self.lock();
        if let Some(tpm) = tpm {
            // 留 20% 余量：估算值本身有误差，撞到 100% 就等于又吃一次 429。
            state.tpm_budget = Some((tpm / 5 * 4).max(1));
        }
        if let Some(rpm) = rpm {
            state.rpm_budget = Some(((rpm / 5 * 4) as u32).max(1));
        }
        let wait = retry_after
            .unwrap_or(state.config.default_cooldown)
            .clamp(Duration::from_secs(1), MAX_COOLDOWN);
        let until = Instant::now() + wait;
        state.cooldown_until = Some(match state.cooldown_until {
            Some(existing) if existing > until => existing,
            _ => until,
        });
        drop(state);
        self.cv.notify_all();
    }

    /// 全局冷却还剩多久（没有冷却时为 `None`）。
    pub fn cooldown_remaining(&self) -> Option<Duration> {
        let now = Instant::now();
        let state = self.lock();
        state
            .cooldown_until
            .filter(|until| *until > now)
            .map(|until| until - now)
    }

    /// 全局冷却还剩多少秒（向上取整，至少 1 秒）。
    pub fn cooldown_remaining_secs(&self) -> Option<u64> {
        self.cooldown_remaining()
            .map(|left| left.as_secs().max(1).min(MAX_COOLDOWN.as_secs()))
    }

    /// 当前学到的 (TPM 预算, RPM 预算)。
    pub fn budgets(&self) -> (Option<u64>, Option<u32>) {
        let state = self.lock();
        (state.tpm_budget, state.rpm_budget)
    }

    /// 放掉一个名额并叫醒排队的请求。
    fn release(&self) {
        let mut state = self.lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.cv.notify_all();
    }

    fn charge(&self, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let mut state = self.lock();
        state.tokens.push_back((Instant::now(), tokens));
    }

    /// 清掉冷却、预算和窗口统计（在飞请求数保持不变）。
    ///
    /// 只给用例用：用例会故意触发一次 429 来验证行为，而闸门是进程级的，
    /// 不清掉会影响同一个进程里并行跑的其他用例。
    #[cfg(test)]
    pub fn reset_for_tests(&self) {
        let mut state = self.lock();
        state.cooldown_until = None;
        state.tokens.clear();
        state.starts.clear();
        state.tpm_budget = None;
        state.rpm_budget = None;
    }
}

impl Default for RateGate {
    fn default() -> Self {
        Self::new()
    }
}

/// 一个在飞的请求名额；drop 时自动归还，并唤醒排队的请求。
pub struct Permit<'a> {
    gate: &'a RateGate,
    /// 排队时已按估算值计入窗口的 token 数。
    est_tokens: u64,
}

impl Permit<'_> {
    /// 请求结束后上报服务端给出的真实用量：只把「真实 - 估算」的差额补记进窗口，
    /// 避免同一份用量被算两次。
    pub fn record_usage(&mut self, total_tokens: u64) {
        let extra = total_tokens.saturating_sub(self.est_tokens);
        self.gate.charge(extra);
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.gate.release();
    }
}

/// 进程内唯一的闸门。
pub fn gate() -> &'static RateGate {
    static GATE: OnceLock<RateGate> = OnceLock::new();
    GATE.get_or_init(RateGate::new)
}

/// 更新进程内闸门的参数（设置界面与启动时调用）。
pub fn configure(config: Config) {
    gate().set_config(config);
}

/// 测试里不要为每个请求多等 150ms 的错峰间隔（并发上限仍然保留）。
fn default_min_gap() -> Duration {
    #[cfg(test)]
    {
        Duration::ZERO
    }
    #[cfg(not(test))]
    {
        Duration::from_millis(DEFAULT_MIN_GAP_MS)
    }
}

fn prune(state: &mut State, now: Instant) {
    while state
        .tokens
        .front()
        .is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW)
    {
        state.tokens.pop_front();
    }
    while state
        .starts
        .front()
        .is_some_and(|at| now.duration_since(*at) >= WINDOW)
    {
        state.starts.pop_front();
    }
    if state.cooldown_until.is_some_and(|until| now >= until) {
        state.cooldown_until = None;
    }
}

/// 从限流报错文本里解析配额档位，如 `TPM:10000000 / RPM:600`。
///
/// 各家写法不一（`TPM:10,000,000`、`tpm=10000000`、`RPM 600`、`600 RPM limit`），
/// 这里同时支持「键名后跟数字」和「数字在前、键名在后」两种写法；数字后紧跟
/// `k`/`m`/`w` 时按千 / 百万 / 万换算。
pub fn parse_budget_limits(text: &str) -> (Option<u64>, Option<u32>) {
    let lower = text.to_ascii_lowercase();
    let tpm = number_near_key(&lower, "tpm").map(|value| value.min(u64::MAX as f64) as u64);
    let rpm = number_near_key(&lower, "rpm").map(|value| value.min(u32::MAX as f64) as u32);
    (tpm, rpm)
}

/// 在 `text`（已小写）里找 `key` 附近的数字。
fn number_near_key(text: &str, key: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(found) = text[from..].find(key) {
        let start = from + found;
        from = start + key.len();
        // 键名左边紧邻字母时不算（避免误匹配 `xtpm`）。
        if start > 0 && bytes[start - 1].is_ascii_alphabetic() {
            continue;
        }
        if let Some(value) = number_after(&text[from..]) {
            return Some(value);
        }
        if let Some(value) = number_before(&text[..start]) {
            return Some(value);
        }
    }
    None
}

/// 跳过分隔符后读取紧跟其后的数字（键名在前的写法：`TPM: 10000000`）。
fn number_after(rest: &str) -> Option<f64> {
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.peek() {
        if matches!(ch, ':' | '=' | ' ' | '\t' | '\n' | '"' | '\'' | '(' | '：') {
            chars.next();
        } else {
            break;
        }
    }
    let (digits, scale) = read_number(&mut chars)?;
    digits
        .parse::<f64>()
        .ok()
        .map(|value| value * scale)
}

/// 从 `head` 尾部往前读数字（数字在前的写法：`600 RPM` / `120K TPM`）。
fn number_before(head: &str) -> Option<f64> {
    let bytes = head.as_bytes();
    let mut end = bytes.len();
    while end > 0
        && matches!(
            bytes[end - 1],
            b' ' | b':' | b'=' | b'\t' | b'"' | b'\'' | b'('
        )
    {
        end -= 1;
    }
    let mut scale = 1.0f64;
    if end > 0 {
        match bytes[end - 1] {
            b'k' => {
                scale = 1_000.0;
                end -= 1;
            }
            b'm' => {
                scale = 1_000_000.0;
                end -= 1;
            }
            b'w' => {
                scale = 10_000.0;
                end -= 1;
            }
            _ => {}
        }
    }
    let mut start = end;
    while start > 0
        && (bytes[start - 1].is_ascii_digit()
            || bytes[start - 1] == b','
            || bytes[start - 1] == b'_')
    {
        start -= 1;
    }
    if start == end {
        return None;
    }
    let digits: String = head[start..end]
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse::<f64>().ok().map(|value| value * scale)
}

/// 读取数字（允许 `,`/`_` 千位分隔符）并返回 (数字串, 量级)。
fn read_number(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<(String, f64)> {
    let mut digits = String::new();
    while let Some(ch) = chars.peek().copied() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            chars.next();
        } else if ch == ',' || ch == '_' {
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    let scale = match chars.peek().copied() {
        Some('k') => 1_000.0,
        Some('m') => 1_000_000.0,
        Some('w') => 10_000.0,
        _ => 1.0,
    };
    Some((digits, scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn parses_quota_limits_from_rate_limit_errors() {
        let (tpm, rpm) = parse_budget_limits("HTTP 429：TPM:10000000 / RPM:600");
        assert_eq!(tpm, Some(10_000_000));
        assert_eq!(rpm, Some(600));

        let (tpm, rpm) = parse_budget_limits("rate limit exceeded, tpm = 10,000,000, rpm=600");
        assert_eq!(tpm, Some(10_000_000));
        assert_eq!(rpm, Some(600));

        // 数字在前、键名在后的写法。
        let (tpm, rpm) = parse_budget_limits("Limit: 120K TPM / 30 RPM");
        assert_eq!(tpm, Some(120_000));
        assert_eq!(rpm, Some(30));

        assert_eq!(parse_budget_limits("HTTP 429：too many requests"), (None, None));
        assert_eq!(parse_budget_limits(""), (None, None));
    }

    #[test]
    fn concurrency_limit_queues_the_extra_requests() {
        let gate = RateGate::with_limits(1, Duration::ZERO);
        let held = gate.acquire(None, 0).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let permit = gate.acquire(None, 0);
                let _ = tx.send(permit.is_some());
            });
            // 名额没归还之前，第二个请求拿不到名额。
            assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
            drop(held);
            assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        });
    }

    #[test]
    fn cancelled_acquire_gives_up_while_waiting() {
        let gate = RateGate::with_limits(1, Duration::ZERO);
        let held = gate.acquire(None, 0).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(gate.acquire(Some(&cancel), 0).is_none());

        // 排队中途取消：返回 None 而不是一直等名额。
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let started = Instant::now();
                let permit = gate.acquire(Some(&cancel), 0);
                let _ = tx.send((permit.is_some(), started.elapsed()));
            });
            std::thread::sleep(Duration::from_millis(120));
            cancel.store(true, Ordering::Relaxed);
            let (got, waited) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(!got);
            assert!(waited < Duration::from_secs(1));
        });
        drop(held);
    }

    #[test]
    fn rate_limit_sets_a_global_cooldown_and_learns_budgets() {
        let gate = RateGate::with_limits(4, Duration::ZERO);
        assert_eq!(gate.budgets(), (None, None));
        assert!(gate.cooldown_remaining_secs().is_none());

        gate.note_rate_limit(
            Some(Duration::from_secs(7)),
            "HTTP 429：TPM:10000000 / RPM:600",
        );
        // 预留 20% 余量。
        assert_eq!(gate.budgets(), (Some(8_000_000), Some(480)));
        let left = gate.cooldown_remaining_secs().unwrap();
        assert!((1..=7).contains(&left));

        // 冷却期间下一个请求必须等（这里直接问闸门的等待时长，不真等 7 秒）。
        let state = gate.lock();
        let wait = gate.wait_needed(&state, Instant::now(), 0).unwrap();
        assert!(wait > Duration::from_secs(5));
    }

    #[test]
    fn learned_budgets_delay_the_next_request() {
        let gate = RateGate::with_limits(4, Duration::ZERO);
        let now = Instant::now();
        {
            let mut state = gate.lock();
            // TPM：窗口里已有 600，预算 1000。
            state.tpm_budget = Some(1_000);
            state.tokens.push_back((now, 600));
            assert!(gate.wait_needed(&state, now, 300).is_none()); // 600+300 <= 1000
            let wait = gate.wait_needed(&state, now, 900).unwrap(); // 放不下，等窗口滑过
            assert!(wait > Duration::from_secs(50));
        }
        {
            let mut state = gate.lock();
            // RPM：窗口内已有 2 次，预算 2。
            state.rpm_budget = Some(2);
            state.starts.clear();
            state.starts.push_back(now);
            state.starts.push_back(now);
            let wait = gate.wait_needed(&state, now, 0).unwrap();
            assert!(wait > Duration::from_secs(50));
        }
    }

    #[test]
    fn config_values_are_clamped_to_the_stepper_ranges() {
        let low = Config::from_values(0, 0, 0);
        assert_eq!(low.max_concurrency, *CONCURRENCY_RANGE.start());
        assert_eq!(low.min_gap_ms(), 0);
        assert_eq!(low.default_cooldown_secs(), *COOLDOWN_RANGE.start());

        let high = Config::from_values(99, 99_999, 99_999);
        assert_eq!(high.max_concurrency, *CONCURRENCY_RANGE.end());
        assert_eq!(high.min_gap_ms(), MIN_GAP_MS_MAX);
        assert_eq!(high.default_cooldown_secs(), *COOLDOWN_RANGE.end());

        let kept = Config::from_values(5, 300, 45);
        assert_eq!(kept.max_concurrency, 5);
        assert_eq!(kept.min_gap_ms(), 300);
        assert_eq!(kept.default_cooldown_secs(), 45);
    }

    #[test]
    fn settings_values_take_effect_at_runtime() {
        let gate = RateGate::with_limits(3, Duration::ZERO);
        let held = gate.acquire(None, 0).unwrap();
        // 并发上限 3：还有名额。
        assert!(gate.wait_needed(&gate.lock(), Instant::now(), 0).is_none());

        // 设置界面把并发上限调到 1：立刻开始排队。
        gate.set_config(Config::from_values(1, 0, 45));
        assert_eq!(gate.config().max_concurrency, 1);
        assert!(gate.wait_needed(&gate.lock(), Instant::now(), 0).is_some());
        drop(held);

        // 最小间隔调到 200ms：刚发过请求后下一次必须等（并发上限留出空位）。
        gate.set_config(Config::from_values(2, 200, 45));
        let held = gate.acquire(None, 0).unwrap();
        let wait = gate
            .wait_needed(&gate.lock(), Instant::now(), 0)
            .expect("should wait for the gap");
        assert!(wait <= Duration::from_millis(200));
        drop(held);
    }

    #[test]
    fn configured_cooldown_is_used_when_retry_after_is_missing() {
        let gate = RateGate::with_limits(4, Duration::ZERO);
        gate.set_config(Config::from_values(4, 0, 90));
        gate.note_rate_limit(None, "HTTP 429：too many requests");
        let left = gate.cooldown_remaining_secs().unwrap();
        assert!((60..=90).contains(&left));

        // 服务端给了 Retry-After 时仍然以它为优先。
        gate.reset_for_tests();
        gate.note_rate_limit(Some(Duration::from_secs(3)), "HTTP 429");
        let left = gate.cooldown_remaining_secs().unwrap();
        assert!((1..=3).contains(&left));
    }

    #[test]
    fn usage_reporting_charges_only_the_difference() {
        let gate = RateGate::with_limits(4, Duration::ZERO);
        let mut permit = gate.acquire(None, 600).unwrap();
        // 真实用量比估算少：不补记，窗口里仍是最初的 600。
        permit.record_usage(400);
        // 真实用量比估算多：只补记差额 300。
        permit.record_usage(900);
        drop(permit);
        let state = gate.lock();
        let total: u64 = state.tokens.iter().map(|(_, tokens)| *tokens).sum();
        assert_eq!(total, 600 + 300);
    }
}
