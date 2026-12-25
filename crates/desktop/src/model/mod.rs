//! 模型接入层：OpenAI 兼容的模型 API（列模型、连通性测试、非流式 / SSE 流式对话）。
//!
//! 由 [`agent`](crate::agent) 的对话循环调用；凭据（API key）的读写见
//! [`crate::core::credentials`]，模型配置本身见 [`crate::core::prefs`]。
//!
//! [`rate_limit`] 是整个进程共用的请求闸门：多对话 / 团队协作并行发请求时在这里
//! 排队，并在收到 429 后让所有请求一起冷却。

pub mod api;
pub mod health;
pub mod rate_limit;
