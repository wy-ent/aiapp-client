//! 语言服务（LSP）：编辑器底部的「语言服务」条背后的一整套东西。
//!
//! * [`servers`]：语言 → server 的对照表（起什么、怎么装）；
//! * [`client`]：stdio 上的 `Content-Length` 分帧 JSON-RPC，含子进程管理；
//! * [`service`]：工作区级注册表 —— 每门 server 一份运行状态（就绪与否、已打开的
//!   文档、诊断），一个工作区里可以同时跑多门；
//! * [`providers`]：把补全 / 跳转 / 悬停接成编辑器认的三个 trait；
//! * [`install`]：一键安装（检测环境、跑安装命令、记日志）。
//!
//! 什么时候起服务、什么时候停（进 IDE 自动起、退出 IDE 全停、面板里逐门开关）、
//! 诊断怎么画到编辑器上，在 `app::lsp`。

pub mod client;
pub mod install;
pub mod providers;
pub mod servers;
pub mod service;

/// 编辑器语言 → LSP 的 `languageId`（补全 / 诊断的语义按它分）。
pub(crate) fn language_id(language: &str) -> &str {
    match language {
        "tsx" => "typescriptreact",
        "javascript" | "typescript" | "rust" | "python" | "go" => language,
        other => other,
    }
}

/// `ui::highlight::language_for_path` 的语言名 → server 规格。
pub(crate) use servers::{server_for_language, ServerSpec};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsx_maps_to_typescriptreact() {
        assert_eq!(language_id("tsx"), "typescriptreact");
        assert_eq!(language_id("javascript"), "javascript");
        assert_eq!(language_id("rust"), "rust");
    }

    #[test]
    fn highlight_language_picks_a_server() {
        // 与 `ui::highlight::language_for_path` 的返回值保持一致
        assert_eq!(
            server_for_language("javascript").map(|spec| spec.id),
            Some("typescript-language-server")
        );
        assert!(server_for_language("text").is_none());
    }
}
