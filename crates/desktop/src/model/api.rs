//! OpenAI-compatible model API helpers: normalize the base URL, fetch the
//! model list (`GET /models`) and test connectivity (`POST /chat/completions`).
//! Requests go through the system `curl` binary so TLS/proxy handling matches
//! the host environment without adding HTTP dependencies to the GPUI shell.
//!
//! Both non-streaming (`chat_completion_cancellable`) and SSE streaming
//! (`chat_completion_stream`) requests are supported. Streaming lets the UI
//! paint assistant text / reasoning as it arrives instead of waiting for the
//! whole completion.

use std::io::{BufRead, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::prefs::{ModelConfig, ReasoningEffort};

/// Internal error marker returned when an in-flight request is cancelled by the
/// user. UI layers translate this into a friendly "stopped" message.
pub const REQUEST_CANCELLED: &str = "__request_cancelled__";

struct HttpResponse {
    status: u16,
    body: String,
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
        crate::i18n::tr("空响应", "Empty response").to_string()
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

/// Parse an OpenAI-compatible `/models` response into a sorted, de-duplicated
/// list of model ids.
pub fn parse_models_body(body: &str) -> Result<Vec<String>, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(crate::i18n::tr("接口返回为空", "API returned an empty response").to_string());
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
        return Err(crate::i18n::tr("模型列表为空", "Model list is empty").to_string());
    }
    Ok(ids)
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
    let mut cmd = Command::new("curl");
    cmd.arg("-sS")
        .arg("--connect-timeout")
        .arg("6")
        .arg("--max-time")
        .arg(timeout_secs.to_string())
        .arg("-w")
        .arg("\n%{http_code}")
        .arg("-X")
        .arg(method)
        .arg("-H")
        .arg("Accept: application/json");
    if !api_key.trim().is_empty() {
        cmd.arg("-H")
            .arg(format!("Authorization: Bearer {}", api_key.trim()));
    }
    if let Some(body) = body {
        cmd.arg("-H")
            .arg("Content-Type: application/json")
            .arg("--data-binary")
            .arg(body);
    }
    cmd.arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|err| crate::trf!("无法调用 curl 发起请求：{err}", "Unable to run curl: {err}"))?;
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
                return Err(crate::trf!("请求进程异常：{err}", "Request process error: {err}"));
            }
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    if !exit_status.success() {
        let err = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(if err.is_empty() {
            crate::trf!("请求失败（退出码 {}）", "Request failed (exit code {})", exit_status.code().unwrap_or(-1))
        } else {
            crate::trf!("连接失败：{err}", "Connection failed: {err}")
        });
    }
    let stdout = String::from_utf8_lossy(&stdout).to_string();
    let (response_body, code) = stdout.rsplit_once('\n').unwrap_or((stdout.as_str(), "0"));
    let status = code.trim().parse::<u16>().unwrap_or(0);
    if status == 0 {
        return Err(crate::i18n::tr("无法解析服务器响应", "Unable to parse server response").to_string());
    }
    Ok(HttpResponse {
        status,
        body: response_body.to_string(),
    })
}

fn check_base(base_url: &str) -> Result<String, String> {
    let base = normalize_base_url(base_url);
    if base.is_empty() {
        return Err(crate::i18n::tr("请先填写 API 地址", "Please enter the API base URL first").to_string());
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err(crate::i18n::tr("API 地址需以 http:// 或 https:// 开头", "API base URL must start with http:// or https://").to_string());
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
    }

    pub fn is_zero(&self) -> bool {
        self.prompt_tokens == 0
            && self.completion_tokens == 0
            && self.total_tokens == 0
            && self.cached_tokens == 0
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
pub fn parse_usage(value: &Value) -> Option<Usage> {
    let prompt = value_u64(value, "prompt_tokens")
        .or_else(|| value_u64(value, "input_tokens"));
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
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cached_tokens: if prompt_tokens > 0 {
            cached.min(prompt_tokens)
        } else {
            cached
        },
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
        return Err(crate::i18n::tr(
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
    let response = http_request(
        "POST",
        &url,
        &config.api_key,
        Some(&body.to_string()),
        180,
        cancel,
    )?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "HTTP {}：{}",
            response.status,
            error_from_body(&response.body)
        ));
    }
    parse_chat_reply(&response.body)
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

/// Streaming chat completion: sends `"stream": true` and forwards every
/// fragment to `on_delta`, returning the fully assembled reply at the end.
///
/// Servers that ignore `stream` and answer with a plain JSON body still work:
/// the body is buffered and parsed with [`parse_chat_reply`].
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
    let body = build_chat_body(config, messages, tools, true, true)?;
    let (mut status, mut acc, mut raw, mut stderr_text) =
        stream_request_once(config, &url, &body.to_string(), cancel, on_delta)?;
    // Providers that reject `stream_options` (unknown field) get one retry
    // without it, so streaming still works and usage simply stays zero.
    if status >= 400 && raw.contains("stream_options") {
        let fallback = build_chat_body(config, messages, tools, true, false)?;
        let retry = stream_request_once(config, &url, &fallback.to_string(), cancel, on_delta)?;
        status = retry.0;
        acc = retry.1;
        raw = retry.2;
        stderr_text = retry.3;
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(REQUEST_CANCELLED.to_string());
    }
    finish_stream_reply(status, acc, raw, stderr_text)
}

/// One streaming request attempt: spawns `curl -N`, parses the SSE stream and
/// returns `(status, accumulator, raw_body, stderr)`.
fn stream_request_once(
    config: &ModelConfig,
    url: &str,
    body: &str,
    cancel: Option<&AtomicBool>,
    on_delta: &StreamSink<'_>,
) -> Result<(u16, StreamAcc, String, String), String> {
    let timeout_secs = 180u64;

    let mut cmd = Command::new("curl");
    cmd.arg("-sS")
        .arg("-N")
        .arg("--connect-timeout")
        .arg("6")
        .arg("--max-time")
        .arg(timeout_secs.to_string())
        .arg("-w")
        .arg("\n%{http_code}")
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
    cmd.arg("--data-binary").arg(body).arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|err| crate::trf!("无法调用 curl 发起请求：{err}", "Unable to run curl: {err}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let started = Instant::now();
    let hard_deadline = Duration::from_secs(timeout_secs + 5);

    let (status, acc, raw, stderr_text) = std::thread::scope(|scope| {
        let reader = scope.spawn(move || -> (u16, StreamAcc, String) {
            let mut status = 0u16;
            let mut acc = StreamAcc::default();
            let mut raw = String::new();
            let Some(pipe) = stdout_pipe else {
                return (0, acc, raw);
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
                if trimmed.len() <= 3 && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
                    status = trimmed.parse().unwrap_or(status);
                    continue;
                }
                raw.push_str(trimmed);
                raw.push('\n');
            }
            (status, acc, raw)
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
        let (status, acc, raw) = reader
            .join()
            .unwrap_or_else(|_| (0, StreamAcc::default(), String::new()));
        let stderr_text = err_reader.join().unwrap_or_default();
        (status, acc, raw, stderr_text)
    });

    Ok((status, acc, raw, stderr_text))
}

fn finish_stream_reply(
    status: u16,
    acc: StreamAcc,
    raw: String,
    stderr_text: String,
) -> Result<ChatReply, String> {
    if status >= 400 {
        let detail = if raw.trim().is_empty() {
            if stderr_text.trim().is_empty() {
                crate::i18n::tr("空响应", "Empty response").to_string()
            } else {
                stderr_text.trim().to_string()
            }
        } else {
            error_from_body(&raw)
        };
        return Err(format!("HTTP {status}：{detail}"));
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
            crate::i18n::tr("无法解析服务器响应", "Unable to parse server response").to_string()
        } else {
        crate::trf!("连接失败：{err}", "Connection failed: {err}", err = stderr_text.trim())
        };
        return Err(detail);
    }
    Err(crate::i18n::tr("模型返回为空", "The model returned an empty response").to_string())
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

        // Anthropic-style gateway spelling.
        let gateway = serde_json::json!({
            "input_tokens": 300,
            "output_tokens": 50,
            "cache_read_input_tokens": 150
        });
        let usage = parse_usage(&gateway).unwrap();
        assert_eq!(usage.prompt_tokens, 300);
        assert_eq!(usage.completion_tokens, 50);
        assert_eq!(usage.cached_tokens, 150);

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
}
