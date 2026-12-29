//! OpenAI-compatible model API helpers: normalize the base URL, fetch the
//! model list (`GET /models`) and test connectivity (`POST /chat/completions`).
//! Requests go through the system `curl` binary so TLS/proxy handling matches
//! the host environment without adding HTTP dependencies to the GPUI shell.
//!
//! Both non-streaming (`chat_completion_cancellable`) and SSE streaming
//! (`chat_completion_stream`) requests are supported. Streaming lets the UI
//! paint assistant text / reasoning as it arrives instead of waiting for the
//! whole completion.

use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::core::prefs::{ModelConfig, ReasoningEffort};

/// Internal error marker returned when an in-flight request is cancelled by the
/// user. UI layers translate this into a friendly "stopped" message.
pub const REQUEST_CANCELLED: &str = "__request_cancelled__";

/// 记一次模型健康异常：按「这份配置 + 这个模型」记到它自己的计数里（见
/// `model::health`）。`config.model` 已经是这条对话实际发出去的模型名，所以同一份
/// 配置下开多个模型时各算各的。
fn note_health(config: &ModelConfig, text: &str) {
    crate::model::health::note_error(&config.id, &config.model, text);
}

/// curl `-w` 追加的尾部元信息标记：状态码和 `Retry-After` 响应头放在带标记的单独
/// 一行里，不会和正文（尤其是 SSE 流）混淆。
const META_PREFIX: &str = "__aiapp_meta__";

/// `-w` 格式：`状态码|Retry-After`。`%header{name}` 需要 curl 7.84+，更老的 curl
/// 会把字面量原样打出来，[`parse_meta`] 解析不出数字时按「没有该响应头」处理。
const META_FORMAT: &str = "\n__aiapp_meta__%{http_code}|%header{retry-after}";

struct HttpResponse {
    status: u16,
    body: String,
    /// 服务端在 `Retry-After` 响应头里建议的重试等待秒数。
    retry_after: Option<u64>,
}

/// 拆出 curl `-w` 追加的尾部元信息，返回 `(正文, 状态码, Retry-After 秒数)`。
fn split_meta(stdout: &str) -> (&str, u16, Option<u64>) {
    let Some((body, meta)) = stdout.rsplit_once('\n') else {
        return (stdout, 0, None);
    };
    match parse_meta(meta.trim()) {
        Some((status, retry_after)) => (body, status, retry_after),
        // 没有标记（老版本 curl / 被中间层改写）：保持旧行为，把最后一行当状态码。
        None => (body, meta.trim().parse::<u16>().unwrap_or(0), None),
    }
}

/// 解析标记行 `__aiapp_meta__<状态码>|<Retry-After>`；不带标记时返回 `None`。
fn parse_meta(line: &str) -> Option<(u16, Option<u64>)> {
    let meta = line.strip_prefix(META_PREFIX)?;
    let (code, retry) = meta.split_once('|').unwrap_or((meta, ""));
    let status = code.trim().parse::<u16>().unwrap_or(0);
    Some((status, retry.trim().parse::<u64>().ok()))
}

/// Trim whitespace and trailing endpoint paths (`/models`, `/chat/completions`)
/// so users can paste either the API root or a full endpoint URL.
pub fn normalize_base_url(raw: &str) -> String {
    let mut url = raw.trim().trim_end_matches('/').to_string();
    loop {
        if let Some(stripped) = url.strip_suffix("/chat/completions") {
            url = stripped.trim_end_matches('/').to_string();
            continue;
        }
        if let Some(stripped) = url.strip_suffix("/models") {
            url = stripped.trim_end_matches('/').to_string();
            continue;
        }
        break;
    }
    url
}

fn snippet(text: &str) -> String {
    let clean = text.trim().replace(['\n', '\r'], " ");
    let mut out: String = clean.chars().take(160).collect();
    if clean.chars().count() > 160 {
        out.push('…');
    }
    if out.is_empty() {
        crate::ui::i18n::tr("空响应", "Empty response").to_string()
    } else {
        out
    }
}

fn error_from_body(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(err) = value.get("error") {
            if let Some(msg) = err.get("message").and_then(Value::as_str) {
                return msg.to_string();
            }
            if let Some(msg) = err.as_str() {
                return msg.to_string();
            }
            return snippet(&err.to_string());
        }
        if let Some(msg) = value.get("message").and_then(Value::as_str) {
            return msg.to_string();
        }
        if let Some(msg) = value.get("detail").and_then(Value::as_str) {
            return msg.to_string();
        }
    }
    snippet(body)
}

/// Whether an error text describes a quota / rate-limit rejection (HTTP 429 or
/// a provider worded message such as `TPM:10000000 / RPM:600`,
/// `RateLimitExceeded`, `too many requests`).
///
/// The check is text-based because every layer above [`model`](crate::model)
/// carries failures as strings; keeping it in one place means the retry logic
/// and the request gate agree on what counts as a rate limit.
pub fn is_rate_limit_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("http 429") || lower.contains("status 429") {
        return true;
    }
    const NEEDLES: [&str; 10] = [
        "rate limit",
        "ratelimit",
        "too many requests",
        "throttl",
        "quota",
        "tpm:",
        "rpm:",
        "tpms",
        "限流",
        "请求过于频繁",
    ];
    if NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    let (tpm, rpm) = crate::model::rate_limit::parse_budget_limits(text);
    tpm.is_some() || rpm.is_some()
}

/// Whether a failed model call is worth retrying automatically: rate limits,
/// timeouts, connection problems and 5xx. Auth errors and malformed requests
/// are not — retrying them only burns quota.
pub fn is_retryable_error(text: &str) -> bool {
    if text == REQUEST_CANCELLED {
        return false;
    }
    if is_rate_limit_error(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    const NEEDLES: [&str; 8] = [
        "http 500",
        "http 502",
        "http 503",
        "http 504",
        "请求超时",
        "timed out",
        "连接失败",
        "connection failed",
    ];
    NEEDLES.iter().any(|needle| lower.contains(needle))
}

/// Seconds the provider asked us to wait (from a `Retry-After` header that
/// [`note_retry_after`] stashed into the error text, or a `retry_after` field
/// in the error body). `None` when the provider said nothing.
pub fn retry_after_secs(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    for key in ["retry-after", "retry_after"] {
        let mut from = 0usize;
        while let Some(found) = lower[from..].find(key) {
            let after = &lower[from + found + key.len()..];
            let digits: String = after
                .trim_start_matches([':', '=', ' ', '\t', '"', '\''])
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if let Ok(secs) = digits.parse::<u64>() {
                if secs > 0 {
                    return Some(secs);
                }
            }
            from += found + key.len();
        }
    }
    None
}

/// Append the provider's `Retry-After` hint to an error text so the retry layer
/// can honour it without threading a structured error through every caller.
fn note_retry_after(message: String, retry_after: Option<u64>) -> String {
    match retry_after {
        Some(secs) if secs > 0 => format!("{message}（Retry-After: {secs}s）"),
        _ => message,
    }
}

/// Parse an OpenAI-compatible `/models` response into a sorted, de-duplicated
/// list of model ids.
pub fn parse_models_body(body: &str) -> Result<Vec<String>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(crate::ui::i18n::tr("接口返回为空", "API returned an empty response").to_string());
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|_| crate::trf!("接口返回不是有效 JSON：{}", "API response is not valid JSON: {}", snippet(trimmed)))?;
    if let Some(err) = value.get("error") {
        let _ = err;
        return Err(error_from_body(trimmed));
    }
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| crate::trf!("响应中没有模型列表：{}", "No model list in the response: {}", snippet(trimmed)))?;
    let mut ids: Vec<String> = Vec::new();
    for item in items {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.as_str());
        if let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) {
            ids.push(id.to_string());
        }
    }
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(crate::ui::i18n::tr("模型列表为空", "Model list is empty").to_string());
    }
    Ok(ids)
}

/// 经 stdin 管道把请求体喂给 `curl --data-binary @-`。
///
/// 请求体若走命令行参数，`execve` 会撞上内核的 argv 上限（Linux 单个参数
/// 128KB，macOS argv+env 合计约 1MB），长对话、大段工具输出或图片 base64 很容易
/// 超出，`Command::spawn` 直接返回 `Argument list too long (os error 7)`——
/// 此时 curl 根本没启动，与限流、网络都无关。走管道就没有这个限制。
///
/// 写完即 drop `ChildStdin`，curl 靠 EOF 判断请求体结束；curl 提前退出（连接
/// 失败或被 kill）时写入会得到 EPIPE，忽略即可。
fn spawn_body_writer(
    stdin_pipe: Option<std::process::ChildStdin>,
    body: String,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        if let Some(mut pipe) = stdin_pipe {
            let _ = pipe.write_all(body.as_bytes());
            let _ = pipe.flush();
        }
    })
}

fn http_request(
    method: &str,
    url: &str,
    api_key: &str,
    body: Option<&str>,
    timeout_secs: u64,
    cancel: Option<&AtomicBool>,
) -> Result<HttpResponse, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(REQUEST_CANCELLED.to_string());
    }
    let mut cmd = crate::core::process::command("curl");
    cmd.arg("-sS")
        .arg("--connect-timeout")
        .arg("6")
        .arg("--max-time")
        .arg(timeout_secs.to_string())
        .arg("-w")
        .arg(META_FORMAT)
        .arg("-X")
        .arg(method)
        .arg("-H")
        .arg("Accept: application/json");
    if !api_key.trim().is_empty() {
        cmd.arg("-H")
            .arg(format!("Authorization: Bearer {}", api_key.trim()));
    }
    if body.is_some() {
        cmd.arg("-H")
            .arg("Content-Type: application/json")
            // 禁用 `Expect: 100-continue`：curl 对超过 1KB 的请求体会先等
            // 100ms~1s 的中间确认，网关不支持时还会直接 417。
            .arg("-H")
            .arg("Expect:")
            .arg("--data-binary")
            .arg("@-");
    }
    cmd.arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if body.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| crate::trf!("无法调用 curl 发起请求：{err}", "Unable to run curl: {err}"))?;
    // 请求体必须经管道送入，不能占用 argv（见 spawn_body_writer）。
    let stdin_thread = body.map(|body| spawn_body_writer(child.stdin.take(), body.to_string()));
    // Drain pipes on helper threads so large responses cannot fill the pipe
    // buffer and block curl while we poll for completion / cancellation.
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let started = Instant::now();
    let hard_deadline = Duration::from_secs(timeout_secs + 5);
    let exit_status = loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            let _ = stdin_thread.map(|handle| handle.join());
            return Err(REQUEST_CANCELLED.to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > hard_deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    let _ = stdin_thread.map(|handle| handle.join());
                    return Err(crate::trf!(
                        "请求超时（{timeout_secs} 秒）",
                        "Request timed out after {timeout_secs}s"
                    ));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                let _ = stdin_thread.map(|handle| handle.join());
                return Err(crate::trf!("请求进程异常：{err}", "Request process error: {err}"));
            }
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    let _ = stdin_thread.map(|handle| handle.join());
    if !exit_status.success() {
        let err = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(if err.is_empty() {
            crate::trf!("请求失败（退出码 {}）", "Request failed (exit code {})", exit_status.code().unwrap_or(-1))
        } else {
            crate::trf!("连接失败：{err}", "Connection failed: {err}")
        });
    }
    let stdout = String::from_utf8_lossy(&stdout).to_string();
    let (response_body, status, retry_after) = split_meta(&stdout);
    if status == 0 {
        return Err(crate::ui::i18n::tr("无法解析服务器响应", "Unable to parse server response").to_string());
    }
    Ok(HttpResponse {
        status,
        body: response_body.to_string(),
        retry_after,
    })
}

/// 一次普通的 JSON 请求（不拼 `base_url`、不重试、不带模型请求闸门）：返回
/// `(HTTP 状态码, 响应正文)`。
///
/// 团队版组织服务（`crate::core::team`）用它：那些接口不是模型 API，但同样走
/// 系统 `curl`，TLS / 代理与模型请求保持一致。`bearer` 为空时不带
/// `Authorization` 头。
pub(crate) fn http_json(
    method: &str,
    url: &str,
    bearer: &str,
    body: Option<&str>,
    timeout_secs: u64,
) -> Result<(u16, String), String> {
    let response = http_request(method, url, bearer, body, timeout_secs, None)?;
    Ok((response.status, response.body))
}

fn check_base(base_url: &str) -> Result<String, String> {
    let base = normalize_base_url(base_url);
    if base.is_empty() {
        return Err(crate::ui::i18n::tr("请先填写 API 地址", "Please enter the API base URL first").to_string());
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err(crate::ui::i18n::tr("API 地址需以 http:// 或 https:// 开头", "API base URL must start with http:// or https://").to_string());
    }
    Ok(base)
}

/// Fetch the available model ids from `GET {base_url}/models`.
pub fn fetch_models(base_url: &str, api_key: &str) -> Result<Vec<String>, String> {
    let base = check_base(base_url)?;
    let url = format!("{base}/models");
    let response = http_request("GET", &url, api_key, None, 12, None)?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "HTTP {}：{}",
            response.status,
            error_from_body(&response.body)
        ));
    }
    parse_models_body(&response.body)
}

/// Test connectivity to the configured provider/model. Sends a minimal chat
/// completion when a model is set, otherwise verifies `GET /models`.
pub fn test_connection(
    base_url: &str,
    api_key: &str,
    model: &str,
) -> Result<String, String> {
    let base = check_base(base_url)?;
    let model = model.trim();
    let start = Instant::now();
    if model.is_empty() {
        let url = format!("{base}/models");
        let response = http_request("GET", &url, api_key, None, 12, None)?;
        let elapsed = start.elapsed().as_millis();
        if !(200..300).contains(&response.status) {
            return Err(format!(
                "HTTP {}：{}",
                response.status,
                error_from_body(&response.body)
            ));
        }
        let count = parse_models_body(&response.body)
            .map(|list| list.len())
            .unwrap_or(0);
        return Ok(crate::trf!("连接成功 · 获取到 {count} 个模型 · {elapsed} ms", "Connected · fetched {count} models · {elapsed} ms"));
    }
    let body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 16,
        "stream": false,
    })
    .to_string();
    let url = format!("{base}/chat/completions");
    let response = http_request("POST", &url, api_key, Some(&body), 20, None)?;
    let elapsed = start.elapsed().as_millis();
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "HTTP {}：{}",
            response.status,
            error_from_body(&response.body)
        ));
    }
    Ok(crate::trf!("连接成功 · 模型 {model} 可用 · {elapsed} ms", "Connected · model {model} available · {elapsed} ms"))
}

/// One tool call requested by the model in a chat completion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Token usage reported by an OpenAI-compatible provider.
///
/// `cached_tokens` counts the prompt prefix served from the provider's prompt
/// cache; its field name differs between providers, so [`parse_usage`] accepts
/// every common spelling.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cached_tokens: u64,
    /// Thinking tokens inside the completion (`reasoning_tokens` /
    /// `reasoning_output_tokens`). 0 when the provider reports none — it is
    /// already part of `completion_tokens`, so it is shown on its own, never
    /// added on top.
    pub reasoning_tokens: u64,
}

impl Usage {
    /// Share of the prompt served from the provider cache (`0.0..=1.0`).
    pub fn cache_hit_rate(&self) -> Option<f32> {
        if self.prompt_tokens == 0 {
            None
        } else {
            Some((self.cached_tokens as f32 / self.prompt_tokens as f32).clamp(0.0, 1.0))
        }
    }

    /// Add another request's usage on top of this one.
    pub fn add(&mut self, other: &Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
        self.cached_tokens += other.cached_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }

    pub fn is_zero(&self) -> bool {
        self.prompt_tokens == 0
            && self.completion_tokens == 0
            && self.total_tokens == 0
            && self.cached_tokens == 0
            && self.reasoning_tokens == 0
    }
}

fn value_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

/// Parse a provider `usage` object. Accepts both the OpenAI spelling
/// (`prompt_tokens` / `completion_tokens` / `prompt_tokens_details.cached_tokens`)
/// and the variants used by DeepSeek (`prompt_cache_hit_tokens`) and
/// Anthropic-style gateways (`input_tokens` / `output_tokens` /
/// `cache_read_input_tokens`).
///
/// `prompt_tokens` always means the whole prompt, cached part included: the
/// OpenAI spelling already counts it that way, while Anthropic-style
/// `input_tokens` excludes the cache reads / writes reported next to it, so
/// they are added on top — otherwise a warmed-up cache made the prompt look
/// smaller than it was.
pub fn parse_usage(value: &Value) -> Option<Usage> {
    let cache_read = value_u64(value, "cache_read_input_tokens").unwrap_or(0);
    let cache_write = value_u64(value, "cache_creation_input_tokens").unwrap_or(0);
    let prompt = value_u64(value, "prompt_tokens").or_else(|| {
        value_u64(value, "input_tokens").map(|input| input + cache_read + cache_write)
    });
    let completion = value_u64(value, "completion_tokens")
        .or_else(|| value_u64(value, "output_tokens"));
    let cached = value
        .get("prompt_tokens_details")
        .and_then(|details| value_u64(details, "cached_tokens"))
        .or_else(|| {
            value
                .get("input_tokens_details")
                .and_then(|details| value_u64(details, "cached_tokens"))
        })
        .or_else(|| value_u64(value, "prompt_cache_hit_tokens"))
        .or_else(|| value_u64(value, "cache_read_input_tokens"))
        .or_else(|| value_u64(value, "cached_tokens"))
        .unwrap_or(0);
    if prompt.is_none() && completion.is_none() && cached == 0 {
        return None;
    }
    let prompt_tokens = prompt.unwrap_or(0);
    let completion_tokens = completion.unwrap_or(0);
    let total_tokens = value_u64(value, "total_tokens")
        .unwrap_or(prompt_tokens.saturating_add(completion_tokens));
    let reasoning = value
        .get("completion_tokens_details")
        .and_then(|details| value_u64(details, "reasoning_tokens"))
        .or_else(|| value_u64(value, "reasoning_output_tokens"))
        .unwrap_or(0);
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cached_tokens: if prompt_tokens > 0 {
            cached.min(prompt_tokens)
        } else {
            cached
        },
        reasoning_tokens: reasoning.min(completion_tokens),
    })
}

/// Parsed assistant message from `POST /chat/completions`.
#[derive(Clone, Debug, Default)]
pub struct ChatReply {
    /// Visible assistant text (falls back to the reasoning text when the
    /// provider returned no content at all).
    pub content: String,
    /// Thinking / reasoning text (`reasoning_content` or `<think>` blocks),
    /// kept separate so the UI can render it as a collapsible panel.
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    /// Token usage reported by the provider (zero when it sent none).
    pub usage: Usage,
}

/// A single incremental chunk of an SSE chat completion stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamDelta {
    /// Visible assistant text fragment.
    Content(String),
    /// Thinking / reasoning fragment.
    Reasoning(String),
}

/// Callback invoked for every streamed fragment. Called from a scoped helper
/// thread, so it must be `Send + Sync` and may borrow caller state.
pub type StreamSink<'a> = dyn Fn(StreamDelta) + Send + Sync + 'a;

/// Split `<think>…</think>` blocks out of the visible content so reasoning is
/// never rendered as the answer.
fn split_think_blocks(text: &str) -> (String, String) {
    if !text.contains("<think>") {
        return (text.to_string(), String::new());
    }
    let mut visible = String::new();
    let mut thinking = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        visible.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        match after.find("</think>") {
            Some(end) => {
                if !thinking.is_empty() {
                    thinking.push('\n');
                }
                thinking.push_str(after[..end].trim());
                rest = &after[end + "</think>".len()..];
            }
            None => {
                if !thinking.is_empty() {
                    thinking.push('\n');
                }
                thinking.push_str(after.trim());
                rest = "";
            }
        }
    }
    visible.push_str(rest);
    (visible.trim().to_string(), thinking.trim().to_string())
}

pub fn parse_chat_reply(body: &str) -> Result<ChatReply, String> {
    let value: Value = serde_json::from_str(body.trim())
        .map_err(|_| crate::trf!("模型返回不是有效 JSON：{}", "Model response is not valid JSON: {}", snippet(body)))?;
    if let Some(err) = value.get("error") {
        if !err.is_null() {
            return Err(error_from_body(body));
        }
    }
    let message = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .ok_or_else(|| crate::trf!("模型响应中没有 choices/message：{}", "No choices/message in the model response: {}", snippet(body)))?;
    let content = match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    let (visible, inline_thinking) = split_think_blocks(&content);
    let mut reasoning = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if reasoning.is_empty() {
        reasoning = inline_thinking;
    } else if !inline_thinking.is_empty() {
        reasoning.push('\n');
        reasoning.push_str(&inline_thinking);
    }
    let content = if visible.trim().is_empty() {
        reasoning.clone()
    } else {
        visible
    };
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let name = call
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{index}"));
            let arguments = match call.get("function").and_then(|f| f.get("arguments")) {
                Some(Value::String(text)) => text.clone(),
                Some(other) if !other.is_null() => other.to_string(),
                _ => "{}".to_string(),
            };
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }
    Ok(ChatReply {
        content,
        reasoning,
        tool_calls,
        usage: value
            .get("usage")
            .and_then(parse_usage)
            .unwrap_or_default(),
    })
}

/// Build the JSON body of a chat completion request.
fn build_chat_body(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    stream: bool,
    include_usage: bool,
) -> Result<Value, String> {
    let model = config.model.trim();
    if model.is_empty() {
        return Err(crate::ui::i18n::tr(
            "请先在 设置 → 大模型 API 中选择或填写模型名称",
            "Select or enter a model name in Settings → Model API first",
        )
        .to_string());
    }
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": stream,
    });
    if stream && include_usage {
        // Ask the provider to report token usage on the final SSE chunk. Some
        // strict servers reject unknown fields, so callers retry without it.
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(tools) = tools {
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }
    }
    // Only send `reasoning_effort` for providers/models that understand it;
    // other strict OpenAI-compatible servers reject unknown fields.
    if config.reasoning_effort != ReasoningEffort::Off
        && (model.starts_with("o1")
            || model.starts_with("o3")
            || model.starts_with("o4")
            || model.starts_with("gpt-5"))
    {
        body["reasoning_effort"] = json!(match config.reasoning_effort {
            ReasoningEffort::Off => "none",
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
        });
    }
    Ok(body)
}

/// Send a chat completion request using the configured OpenAI-compatible model.
/// `messages` are already in OpenAI chat format (including tool messages when
/// continuing an agent loop).
pub fn chat_completion(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
) -> Result<ChatReply, String> {
    chat_completion_cancellable(config, messages, tools, None)
}

/// Like [`chat_completion`] but allows the caller to cancel an in-flight
/// request by flipping `cancel` to `true`; the curl process is killed and
/// [`REQUEST_CANCELLED`] is returned.
pub fn chat_completion_cancellable(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    cancel: Option<&AtomicBool>,
) -> Result<ChatReply, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(REQUEST_CANCELLED.to_string());
    }
    let base = check_base(&config.base_url)?;
    let body = build_chat_body(config, messages, tools, false, false)?;
    let url = format!("{base}/chat/completions");
    let mut permit = acquire_permit(cancel, messages, tools)?;
    // 失败分支都记一次模型健康（超时 / 失败 / 限流，见 `model::health`）。
    let response = match http_request(
        "POST",
        &url,
        &config.api_key,
        Some(&body.to_string()),
        180,
        cancel,
    ) {
        Ok(response) => response,
        Err(err) => {
            note_health(config, &err);
            return Err(err);
        }
    };
    if !(200..300).contains(&response.status) {
        let message = format!(
            "HTTP {}：{}",
            response.status,
            error_from_body(&response.body)
        );
        note_failure(
            response.status,
            &response.body,
            response.retry_after,
            &message,
        );
        note_health(config, &message);
        return Err(note_retry_after(message, response.retry_after));
    }
    let reply = match parse_chat_reply(&response.body) {
        Ok(reply) => reply,
        Err(err) => {
            note_health(config, &err);
            return Err(err);
        }
    };
    permit.record_usage(reply.usage.total_tokens);
    Ok(reply)
}

/// Incremental accumulator for an SSE chat completion.
#[derive(Default)]
struct StreamAcc {
    content: String,
    reasoning: String,
    calls: Vec<Option<ToolCall>>,
    usage: Usage,
    has_usage: bool,
}

impl StreamAcc {
    /// 流里到底有没有拿到可用的东西（文本、思考或工具调用）。
    fn is_empty(&self) -> bool {
        self.content.trim().is_empty()
            && self.reasoning.trim().is_empty()
            && self.calls.iter().all(|slot| slot.is_none())
    }

    /// Apply one parsed SSE `data:` payload, forwarding fragments to `sink`.
    fn apply(&mut self, value: &Value, sink: &StreamSink<'_>) {
        // Usage arrives on a chunk of its own (usually with empty `choices`)
        // once the stream finishes, so read it before the choices early return.
        if let Some(usage) = value.get("usage").and_then(parse_usage) {
            self.usage = usage;
            self.has_usage = true;
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return;
        };
        let Some(choice) = choices.first() else {
            return;
        };
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
            return;
        };
        if let Some(text) = delta.get("reasoning_content").and_then(Value::as_str) {
            if !text.is_empty() {
                self.reasoning.push_str(text);
                sink(StreamDelta::Reasoning(text.to_string()));
            }
        }
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            if !text.is_empty() {
                self.content.push_str(text);
                sink(StreamDelta::Content(text.to_string()));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (position, call) in calls.iter().enumerate() {
                let index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .unwrap_or(position);
                while self.calls.len() <= index {
                    self.calls.push(None);
                }
                let slot = self.calls[index].get_or_insert_with(ToolCall::default);
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    if !id.trim().is_empty() {
                        slot.id = id.to_string();
                    }
                }
                if let Some(function) = call.get("function") {
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        if !name.is_empty() {
                            slot.name.push_str(name);
                        }
                    }
                    if let Some(arguments) = function.get("arguments") {
                        match arguments {
                            Value::String(text) => slot.arguments.push_str(text),
                            other if !other.is_null() => {
                                slot.arguments.push_str(&other.to_string())
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    /// Turn the accumulated fragments into a [`ChatReply`].
    fn finish(self) -> ChatReply {
        let mut tool_calls = Vec::new();
        for (index, slot) in self.calls.into_iter().enumerate() {
            let Some(mut call) = slot else { continue };
            if call.name.trim().is_empty() {
                continue;
            }
            if call.id.trim().is_empty() {
                call.id = format!("call_{index}");
            }
            if call.arguments.trim().is_empty() {
                call.arguments = "{}".to_string();
            }
            tool_calls.push(call);
        }
        let (visible, inline_thinking) = split_think_blocks(&self.content);
        let mut reasoning = self.reasoning.trim().to_string();
        if reasoning.is_empty() {
            reasoning = inline_thinking;
        } else if !inline_thinking.is_empty() {
            reasoning.push('\n');
            reasoning.push_str(&inline_thinking);
        }
        let content = if visible.trim().is_empty() {
            reasoning.clone()
        } else {
            visible
        };
        ChatReply {
            content,
            reasoning,
            tool_calls,
            usage: self.usage,
        }
    }
}

/// One streaming request attempt: what came back, before judging success.
struct StreamAttempt {
    status: u16,
    acc: StreamAcc,
    /// Body lines that were neither SSE `data:` payloads nor SSE comments.
    raw: String,
    stderr: String,
    /// Seconds from the `Retry-After` response header, when the provider sent it.
    retry_after: Option<u64>,
}

impl StreamAttempt {
    /// 2xx 但既没有解析出任何内容，也没有可作为非流式 JSON 解析的原文：服务端
    /// 收下了请求却没给出可用的流，这种情况下换非流式再试一次才可能有用。
    fn is_empty_success(&self) -> bool {
        (200..300).contains(&self.status)
            && self.acc.is_empty()
            && self.raw.trim().is_empty()
    }

    /// 服务端明确拒绝了流式请求（4xx / 501，且报错里提到 stream / sse）。
    ///
    /// 这类错误换非流式重发可能成功；限流、鉴权、5xx 与网络错误绝不在此列 ——
    /// 重发只会把配额消耗翻倍、把真正的原因藏起来。
    fn rejected_stream(&self) -> bool {
        if !matches!(self.status, 400 | 404 | 405 | 406 | 415 | 422 | 501) {
            return false;
        }
        let text = format!("{} {}", self.raw, self.stderr).to_ascii_lowercase();
        text.contains("stream") || text.contains("sse") || text.contains("event-stream")
    }

    fn error_message(&self) -> String {
        let detail = if self.raw.trim().is_empty() {
            if self.stderr.trim().is_empty() {
                crate::ui::i18n::tr("空响应", "Empty response").to_string()
            } else {
                self.stderr.trim().to_string()
            }
        } else {
            error_from_body(&self.raw)
        };
        format!("HTTP {}：{detail}", self.status)
    }
}

/// Streaming chat completion: sends `"stream": true` and forwards every
/// fragment to `on_delta`, returning the fully assembled reply at the end.
///
/// Servers that ignore `stream` and answer with a plain JSON body still work:
/// the body is buffered and parsed with [`parse_chat_reply`].
///
/// If the stream itself is unusable (the server rejects `stream` outright, or
/// answers 2xx with nothing that can be parsed) the request is retried **once**
/// as a plain non-streaming call. Rate limits, auth failures, 5xx responses and
/// network errors are returned as-is: re-sending them would double the quota
/// burn (a 429 would become two requests) and hide the real cause from the
/// retry layer. See [`StreamAttempt::rejected_stream`].
pub fn chat_completion_stream(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    cancel: Option<&AtomicBool>,
    on_delta: &StreamSink<'_>,
) -> Result<ChatReply, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(REQUEST_CANCELLED.to_string());
    }
    let base = check_base(&config.base_url)?;
    let url = format!("{base}/chat/completions");
    let attempt = stream_attempt(config, &url, messages, tools, cancel, on_delta)?;
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(REQUEST_CANCELLED.to_string());
    }
    if attempt.is_empty_success() || attempt.rejected_stream() {
        return chat_completion_cancellable(config, messages, tools, cancel);
    }
    let status = attempt.status;
    let result = finish_stream_reply(
        attempt.status,
        attempt.acc,
        attempt.raw,
        attempt.stderr,
        attempt.retry_after,
    );
    // HTTP 状态码 >= 400 的失败已经在 `stream_attempt` 里记过；这里补记 2xx 但
    // 内容为空 / 解析失败这类失败。
    if let Err(err) = &result {
        if status < 400 {
            note_health(config, err);
        }
    }
    result
}

/// One full streaming attempt (with the `stream_options` retry), taken through
/// the process-wide request gate. Reports failures to the gate so a 429 cools
/// every request down, not just this one.
fn stream_attempt(
    config: &ModelConfig,
    url: &str,
    messages: &[Value],
    tools: Option<&[Value]>,
    cancel: Option<&AtomicBool>,
    on_delta: &StreamSink<'_>,
) -> Result<StreamAttempt, String> {
    let mut permit = acquire_permit(cancel, messages, tools)?;
    let body = build_chat_body(config, messages, tools, true, true)?;
    let mut attempt = match stream_request_once(config, url, &body.to_string(), cancel, on_delta) {
        Ok(attempt) => attempt,
        Err(err) => {
            note_health(config, &err);
            return Err(err);
        }
    };
    // Providers that reject `stream_options` (unknown field) get one retry
    // without it, so streaming still works and usage simply stays zero.
    if attempt.status >= 400 && attempt.raw.contains("stream_options") {
        let fallback = build_chat_body(config, messages, tools, true, false)?;
        attempt = match stream_request_once(config, url, &fallback.to_string(), cancel, on_delta) {
            Ok(retried) => retried,
            Err(err) => {
                note_health(config, &err);
                return Err(err);
            }
        };
    }
    if attempt.status >= 400 {
        let message = attempt.error_message();
        note_failure(attempt.status, &attempt.raw, attempt.retry_after, &message);
        note_health(config, &message);
    } else if attempt.status == 0 && !cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        // 没拿到 HTTP 状态码：curl 失败（超时 / 连接失败）或服务端没给出可解析的
        // 响应。用户主动取消（status 0 + 取消标记）不算异常。
        note_health(config, &attempt.stderr);
    } else {
        permit.record_usage(attempt.acc.usage.total_tokens);
    }
    Ok(attempt)
}

/// Queue for a slot in the process-wide request gate. Returns
/// [`REQUEST_CANCELLED`] when the user stopped the turn while queued.
fn acquire_permit(
    cancel: Option<&AtomicBool>,
    messages: &[Value],
    tools: Option<&[Value]>,
) -> Result<crate::model::rate_limit::Permit<'static>, String> {
    let est = crate::chat::estimate_messages_tokens(messages, tools.unwrap_or(&[])).total();
    crate::model::rate_limit::gate()
        .acquire(cancel, est)
        .ok_or_else(|| REQUEST_CANCELLED.to_string())
}

/// Tell the gate about a failed request: a rate limit sets a global cooldown
/// (and teaches it the account's TPM / RPM quota from the error text).
fn note_failure(status: u16, body: &str, retry_after: Option<u64>, message: &str) {
    let rate_limited =
        status == 429 || is_rate_limit_error(message) || is_rate_limit_error(body);
    if !rate_limited {
        return;
    }
    let hint = retry_after
        .or_else(|| retry_after_secs(message))
        .or_else(|| retry_after_secs(body));
    let text: String = format!("{message} {body}").chars().take(4_000).collect();
    crate::model::rate_limit::gate()
        .note_rate_limit(hint.map(Duration::from_secs), &text);
}

/// One streaming request attempt: spawns `curl -N`, parses the SSE stream and
/// returns what came back.
fn stream_request_once(
    config: &ModelConfig,
    url: &str,
    body: &str,
    cancel: Option<&AtomicBool>,
    on_delta: &StreamSink<'_>,
) -> Result<StreamAttempt, String> {
    let timeout_secs = 180u64;

    let mut cmd = crate::core::process::command("curl");
    cmd.arg("-sS")
        .arg("-N")
        .arg("--connect-timeout")
        .arg("6")
        .arg("--max-time")
        .arg(timeout_secs.to_string())
        .arg("-w")
        .arg(META_FORMAT)
        .arg("-X")
        .arg("POST")
        .arg("-H")
        .arg("Accept: text/event-stream")
        .arg("-H")
        .arg("Content-Type: application/json");
    if !config.api_key.trim().is_empty() {
        cmd.arg("-H")
            .arg(format!("Authorization: Bearer {}", config.api_key.trim()));
    }
    // `--data-binary @-`：请求体走 stdin 管道，不走 argv（见 spawn_body_writer）。
    cmd.arg("-H")
        .arg("Expect:")
        .arg("--data-binary")
        .arg("@-")
        .arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|err| crate::trf!("无法调用 curl 发起请求：{err}", "Unable to run curl: {err}"))?;
    let stdin_thread = spawn_body_writer(child.stdin.take(), body.to_string());
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let started = Instant::now();
    let hard_deadline = Duration::from_secs(timeout_secs + 5);

    let (status, retry_after, acc, raw, stderr_text) = std::thread::scope(|scope| {
        let reader = scope.spawn(move || -> (u16, Option<u64>, StreamAcc, String) {
            let mut status = 0u16;
            let mut retry_after: Option<u64> = None;
            let mut acc = StreamAcc::default();
            let mut raw = String::new();
            let Some(pipe) = stdout_pipe else {
                return (0, None, acc, raw);
            };
            let mut reader = std::io::BufReader::new(pipe);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // curl `-w` trailer: status code + Retry-After header. It is the
                // last line of the output, marked so it cannot be confused with
                // stream data or an error body.
                if let Some((code, retry)) = parse_meta(trimmed) {
                    if code != 0 {
                        status = code;
                    }
                    if retry.is_some() {
                        retry_after = retry;
                    }
                    continue;
                }
                if let Some(data) = trimmed.strip_prefix("data:") {
                    let data = data.trim();
                    if data.is_empty() || data == "[DONE]" {
                        continue;
                    }
                    if let Ok(value) = serde_json::from_str::<Value>(data) {
                        acc.apply(&value, on_delta);
                    }
                    continue;
                }
                if trimmed.starts_with(':')
                    || trimmed.starts_with("event:")
                    || trimmed.starts_with("id:")
                    || trimmed.starts_with("retry:")
                {
                    continue;
                }
                raw.push_str(trimmed);
                raw.push('\n');
            }
            (status, retry_after, acc, raw)
        });
        let err_reader = scope.spawn(move || -> String {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).to_string()
        });
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if started.elapsed() > hard_deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        let (status, retry_after, acc, raw) = reader
            .join()
            .unwrap_or_else(|_| (0, None, StreamAcc::default(), String::new()));
        let stderr_text = err_reader.join().unwrap_or_default();
        (status, retry_after, acc, raw, stderr_text)
    });

    let _ = stdin_thread.join();

    Ok(StreamAttempt {
        status,
        acc,
        raw,
        stderr: stderr_text,
        retry_after,
    })
}

fn finish_stream_reply(
    status: u16,
    acc: StreamAcc,
    raw: String,
    stderr_text: String,
    retry_after: Option<u64>,
) -> Result<ChatReply, String> {
    if status >= 400 {
        let detail = if raw.trim().is_empty() {
            if stderr_text.trim().is_empty() {
                crate::ui::i18n::tr("空响应", "Empty response").to_string()
            } else {
                stderr_text.trim().to_string()
            }
        } else {
            error_from_body(&raw)
        };
        return Err(note_retry_after(format!("HTTP {status}：{detail}"), retry_after));
    }
    if !acc.content.trim().is_empty()
        || !acc.reasoning.trim().is_empty()
        || acc.calls.iter().any(|slot| slot.is_some())
    {
        return Ok(acc.finish());
    }
    if !raw.trim().is_empty() {
        return parse_chat_reply(&raw);
    }
    if status == 0 {
        let detail = if stderr_text.trim().is_empty() {
            crate::ui::i18n::tr("无法解析服务器响应", "Unable to parse server response").to_string()
        } else {
        crate::trf!("连接失败：{err}", "Connection failed: {err}", err = stderr_text.trim())
        };
        return Err(detail);
    }
    Err(crate::ui::i18n::tr("模型返回为空", "The model returned an empty response").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_endpoint_urls() {
        assert_eq!(
            normalize_base_url(" https://api.deepseek.com/v1/ "),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com/v1/chat/completions"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com/v1/models/"),
            "https://api.deepseek.com/v1"
        );
    }

    #[test]
    fn parses_openai_model_list() {
        let body = r#"{"object":"list","data":[{"id":"deepseek-reasoner"},{"id":"deepseek-chat"},{"id":"deepseek-chat"}]}"#;
        let models = parse_models_body(body).unwrap();
        assert_eq!(models, vec!["deepseek-chat", "deepseek-reasoner"]);
    }

    #[test]
    fn parses_chat_reply_content_and_tool_calls() {
        let plain = r#"{"choices":[{"message":{"role":"assistant","content":"hello"}}]}"#;
        let reply = parse_chat_reply(plain).unwrap();
        assert_eq!(reply.content, "hello");
        assert!(reply.tool_calls.is_empty());

        let tool = r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/app.js\"}"}}]}}]}"#;
        let reply = parse_chat_reply(tool).unwrap();
        assert!(reply.content.is_empty());
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[0].id, "call_1");
        assert!(parse_chat_reply(r#"{"error":{"message":"bad key"}}"#).is_err());
    }

    #[test]
    fn splits_reasoning_out_of_content() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"<think>先看代码</think>答案在这里"}}]}"#;
        let reply = parse_chat_reply(body).unwrap();
        assert_eq!(reply.content, "答案在这里");
        assert_eq!(reply.reasoning, "先看代码");

        let body = r#"{"choices":[{"message":{"role":"assistant","content":"","reasoning_content":"只有思考"}}]}"#;
        let reply = parse_chat_reply(body).unwrap();
        assert_eq!(reply.reasoning, "只有思考");
        assert_eq!(reply.content, "只有思考");
    }

    #[test]
    fn accumulates_streamed_deltas() {
        let collected = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |delta: StreamDelta| {
            let text = match delta {
                StreamDelta::Content(text) => format!("c:{text}"),
                StreamDelta::Reasoning(text) => format!("r:{text}"),
            };
            collected.lock().unwrap().push(text);
        };
        let mut acc = StreamAcc::default();
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"reasoning_content":"想"}}]}),
            &sink,
        );
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"content":"你"}}]}),
            &sink,
        );
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"content":"好"}}]}),
            &sink,
        );
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}),
            &sink,
        );
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]}}]}),
            &sink,
        );
        let reply = acc.finish();
        assert_eq!(reply.content, "你好");
        assert_eq!(reply.reasoning, "想");
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
        let collected = collected.lock().unwrap();
        assert_eq!(collected[0], "r:想");
        assert_eq!(collected[1], "c:你");
    }

    #[test]
    fn parses_usage_variants_and_cache_hit_rate() {
        // OpenAI style with prompt_tokens_details.cached_tokens.
        let openai = serde_json::json!({
            "prompt_tokens": 1000,
            "completion_tokens": 200,
            "total_tokens": 1200,
            "prompt_tokens_details": { "cached_tokens": 640 }
        });
        let usage = parse_usage(&openai).unwrap();
        assert_eq!(usage.prompt_tokens, 1000);
        assert_eq!(usage.completion_tokens, 200);
        assert_eq!(usage.total_tokens, 1200);
        assert_eq!(usage.cached_tokens, 640);
        assert!((usage.cache_hit_rate().unwrap() - 0.64).abs() < 0.001);

        // DeepSeek style: prompt_cache_hit_tokens.
        let deepseek = serde_json::json!({
            "prompt_tokens": 500,
            "completion_tokens": 100,
            "prompt_cache_hit_tokens": 400
        });
        let usage = parse_usage(&deepseek).unwrap();
        assert_eq!(usage.total_tokens, 600);
        assert_eq!(usage.cached_tokens, 400);

        // Anthropic-style gateway spelling: `input_tokens` leaves the cache
        // reads / writes out, so the prompt is all three added up.
        let gateway = serde_json::json!({
            "input_tokens": 300,
            "output_tokens": 50,
            "cache_read_input_tokens": 150,
            "cache_creation_input_tokens": 50
        });
        let usage = parse_usage(&gateway).unwrap();
        assert_eq!(usage.prompt_tokens, 500);
        assert_eq!(usage.completion_tokens, 50);
        assert_eq!(usage.cached_tokens, 150);
        assert!((usage.cache_hit_rate().unwrap() - 0.3).abs() < 0.001);

        assert!(parse_usage(&serde_json::json!({})).is_none());
        assert!(Usage::default().cache_hit_rate().is_none());

        // Non-streaming reply carries usage into ChatReply.
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"hi"}}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,"prompt_tokens_details":{"cached_tokens":6}}}"#;
        let reply = parse_chat_reply(body).unwrap();
        assert_eq!(reply.usage.total_tokens, 12);
        assert_eq!(reply.usage.cached_tokens, 6);
    }

    #[test]
    fn stream_accumulator_captures_usage_from_final_chunk() {
        let sink = |_delta: StreamDelta| {};
        let mut acc = StreamAcc::default();
        acc.apply(
            &serde_json::json!({"choices":[{"delta":{"content":"hi"}}]}),
            &sink,
        );
        // Final chunk: empty choices, usage only.
        acc.apply(
            &serde_json::json!({
                "choices": [],
                "usage": {"prompt_tokens": 120, "completion_tokens": 8, "total_tokens": 128, "prompt_cache_hit_tokens": 96}
            }),
            &sink,
        );
        let reply = acc.finish();
        assert_eq!(reply.content, "hi");
        assert_eq!(reply.usage.prompt_tokens, 120);
        assert_eq!(reply.usage.cached_tokens, 96);
    }

    #[test]
    fn reports_api_errors_and_empty_lists() {
        let err = parse_models_body(r#"{"error":{"message":"invalid api key"}}"#).unwrap_err();
        assert!(err.contains("invalid api key"));
        assert!(parse_models_body("not json").is_err());
        assert!(parse_models_body(r#"{"data":[]}"#).is_err());
        assert!(check_base("").is_err());
        assert!(check_base("api.example.com/v1").is_err());
        assert!(check_base("https://api.example.com/v1").is_ok());
    }

    #[test]
    fn classifies_rate_limit_and_retryable_errors() {
        assert!(is_rate_limit_error("HTTP 429：Too Many Requests"));
        assert!(is_rate_limit_error("Rate limit reached: TPM:10000000 / RPM:600"));
        assert!(is_rate_limit_error("{\"error\":{\"code\":\"RateLimitExceeded\"}}"));
        assert!(!is_rate_limit_error("HTTP 401：invalid api key"));
        assert!(!is_rate_limit_error(REQUEST_CANCELLED));

        assert!(is_retryable_error("HTTP 429：TPM:10000000 / RPM:600"));
        assert!(is_retryable_error("HTTP 503：service unavailable"));
        assert!(is_retryable_error("请求超时（180 秒）"));
        // 鉴权失败、参数错误重试也没用，只会白烧配额。
        assert!(!is_retryable_error("HTTP 401：invalid api key"));
        assert!(!is_retryable_error("HTTP 400：bad request"));
        assert!(!is_retryable_error(REQUEST_CANCELLED));

        assert_eq!(retry_after_secs("HTTP 429：slow down（Retry-After: 12s）"), Some(12));
        assert_eq!(retry_after_secs("{\"error\":{\"message\":\"x\",\"retry_after\":30}}"), Some(30));
        assert_eq!(retry_after_secs("HTTP 429：no hint"), None);
    }

    #[test]
    fn splits_curl_meta_and_retry_after_header() {
        // 现代 curl：`-w` 尾部带状态码和 Retry-After 响应头。
        let (body, status, retry) = split_meta("{\"a\":1}\n__aiapp_meta__429|17");
        assert_eq!(body, "{\"a\":1}");
        assert_eq!(status, 429);
        assert_eq!(retry, Some(17));

        // 没有该响应头（或老版本 curl 打出了字面量）：Retry-After 视为不存在。
        let (_, status, retry) = split_meta("body\n__aiapp_meta__200|%header{retry-after}");
        assert_eq!(status, 200);
        assert_eq!(retry, None);
        let (_, status, retry) = split_meta("body\n__aiapp_meta__200|");
        assert_eq!(status, 200);
        assert_eq!(retry, None);

        // 兼容不带标记的旧输出。
        let (body, status, retry) = split_meta("{\"a\":1}\n200");
        assert_eq!(body, "{\"a\":1}");
        assert_eq!(status, 200);
        assert_eq!(retry, None);
    }

    /// 用 mock server 发真实请求的用例会动到进程级闸门（冷却 / 配额），串行跑并把
    /// 状态清掉，免得互相把对方挡在冷却里。
    fn gate_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
        crate::model::rate_limit::gate().reset_for_tests();
        guard
    }

    /// 读出一个完整的 HTTP 请求（头部 + Content-Length 指定的正文）。
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end: Option<usize> = None;
        let mut content_length = 0usize;
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                    for line in headers.lines() {
                        if let Some(value) = line.strip_prefix("content-length:") {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if buf.len() >= end + content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    /// Mock server：按顺序回 `replies` 里的响应，并在 `window` 内继续接受连接，
    /// 返回一共收到几个请求（用来断言「没有多发请求」）。
    fn serve(
        replies: Vec<String>,
        window: Duration,
    ) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        use std::io::Write;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let deadline = Instant::now() + window;
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        requests.push(read_request(&mut stream));
                        let reply = replies
                            .get(requests.len() - 1)
                            .cloned()
                            .unwrap_or_else(|| replies.last().cloned().unwrap_or_default());
                        let _ = stream.write_all(reply.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
            requests
        });
        (addr.port(), handle)
    }

    fn http_response(status: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut out = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n");
        for (name, value) in headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        ));
        out
    }

    #[test]
    fn rate_limited_stream_is_not_retried_as_a_second_request() {
        let _guard = gate_test_lock();
        let limit_body = r#"{"error":{"message":"Rate limit reached: TPM:10000000 / RPM:600"}}"#;
        let (port, server) = serve(
            vec![http_response(
                "429 Too Many Requests",
                &[("Retry-After", "1")],
                limit_body,
            )],
            Duration::from_millis(600),
        );
        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = |_: StreamDelta| {};
        let err = chat_completion_stream(
            &config,
            &[json!({"role": "user", "content": "hi"})],
            None,
            Some(&cancel),
            &sink,
        )
        .unwrap_err();

        assert!(err.contains("429"), "err = {err}");
        // 服务端给的 Retry-After 被带出来，重试层才能照着等。
        assert!(err.contains("Retry-After: 1s"), "err = {err}");
        assert!(is_rate_limit_error(&err));
        assert_eq!(retry_after_secs(&err), Some(1));

        // 限流不该被回退成一次非流式重发：只发了一个请求。
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1, "a rate limit must not be re-sent");
        assert!(requests[0].contains("\"stream\":true"));

        // 这次 429 让整个进程进入冷却，并学到了账号配额：清掉，别影响其他用例。
        crate::model::rate_limit::gate().reset_for_tests();
    }

    #[test]
    fn rejected_stream_falls_back_to_a_single_non_streaming_request() {
        let _guard = gate_test_lock();
        let reject = r#"{"error":{"message":"stream is not supported by this model"}}"#;
        let ok = r#"{"choices":[{"message":{"role":"assistant","content":"hello"}}],"usage":{"prompt_tokens":5,"completion_tokens":1,"total_tokens":6}}"#;
        let (port, server) = serve(
            vec![
                http_response("400 Bad Request", &[], reject),
                http_response("200 OK", &[], ok),
            ],
            Duration::from_millis(400),
        );
        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = |_: StreamDelta| {};
        let reply = chat_completion_stream(
            &config,
            &[json!({"role": "user", "content": "hi"})],
            None,
            Some(&cancel),
            &sink,
        )
        .unwrap();
        assert_eq!(reply.content, "hello");

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2, "exactly one fallback request");
        assert!(requests[0].contains("\"stream\":true"));
        assert!(requests[1].contains("\"stream\":false"));
    }

    #[test]
    fn server_errors_are_not_retried_as_a_second_request() {
        let _guard = gate_test_lock();
        let (port, server) = serve(
            vec![http_response(
                "503 Service Unavailable",
                &[],
                r#"{"error":{"message":"service unavailable"}}"#,
            )],
            Duration::from_millis(500),
        );
        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = |_: StreamDelta| {};
        let err = chat_completion_stream(
            &config,
            &[json!({"role": "user", "content": "hi"})],
            None,
            Some(&cancel),
            &sink,
        )
        .unwrap_err();
        assert!(err.contains("503"), "err = {err}");
        assert!(is_retryable_error(&err));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1, "a 5xx must not be re-sent as a fallback");
    }

    /// 回归：请求体必须走 stdin 管道（`--data-binary @-`），不能塞进命令行参数。
    /// 以前 body 直接作为 argv 传给 curl，一旦超过内核限制（Linux 单个参数
    /// 128KB、macOS argv+env 合计约 1MB），`Command::spawn` 就直接返回
    /// `Argument list too long (os error 7)`——curl 根本没启动，跟限流和网络
    /// 都没关系。长对话 / 大段工具输出很容易到这个体量。
    #[test]
    fn large_request_body_goes_through_stdin_not_argv() {
        // 1.5MB：超过 Linux 的单个参数上限（128KB），也超过 macOS 的
        // argv+env 合计上限（约 1MB），两种平台都会复现旧写法。
        const HUGE: usize = 1536 * 1024;
        let _guard = gate_test_lock();
        let cancel = AtomicBool::new(false);
        let sink = |_: StreamDelta| {};
        let messages = vec![json!({"role": "user", "content": "x".repeat(HUGE)})];

        // 流式：stream_request_once
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
        let (port, server) = serve(
            vec![http_response("200 OK", &[], sse)],
            Duration::from_millis(600),
        );
        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: "sk-test".into(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let reply = chat_completion_stream(&config, &messages, None, Some(&cancel), &sink).unwrap();
        assert_eq!(reply.content, "ok");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].len() > HUGE,
            "正文被截断了：只收到 {} 字节",
            requests[0].len()
        );

        // 非流式：http_request
        let ok = r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
        let (port, server) = serve(
            vec![http_response("200 OK", &[], ok)],
            Duration::from_millis(600),
        );
        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: "sk-test".into(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let reply = chat_completion_cancellable(&config, &messages, None, Some(&cancel)).unwrap();
        assert_eq!(reply.content, "ok");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].len() > HUGE,
            "正文被截断了：只收到 {} 字节",
            requests[0].len()
        );
    }
}
