//! 语言服务清单：哪个编辑器语言用哪个 server、怎么启动、怎么一键安装。
//!
//! 语言名来自 `ui::highlight::language_for_path`（与语法高亮同一张表），所以
//! 「编辑器认出这是 JavaScript」与「语言服务知道该起谁」不会各说各话。

/// 一键安装的做法：装什么、装之前要先有什么。
pub(crate) struct InstallSpec {
    /// 安装命令本体（`npm` / `rustup` / `go`）。
    pub program: &'static str,
    pub args: &'static [&'static str],
    /// 安装前用 `command -v` 检测的命令：缺一个就直接说清缺什么，不去跑安装。
    pub requires: &'static [&'static str],
    /// UI 上安装卡片里的一行提示。
    pub note: &'static str,
}

/// 一个语言服务的规格。
pub(crate) struct ServerSpec {
    /// server 的可执行文件名，也是 UI 上显示的服务名。
    pub id: &'static str,
    /// 对应的编辑器语言（`language_for_path` 的返回值）。
    pub languages: &'static [&'static str],
    /// 启动参数。
    pub args: &'static [&'static str],
    pub install: InstallSpec,
}

const SERVERS: &[ServerSpec] = &[
    ServerSpec {
        id: "typescript-language-server",
        languages: &["javascript", "typescript", "tsx"],
        args: &["--stdio"],
        install: InstallSpec {
            program: "npm",
            args: &[
                "install",
                "-g",
                "typescript-language-server",
                "typescript",
            ],
            requires: &["node", "npm"],
            note: "安装到全局 npm 目录，无需重启应用",
        },
    },
    ServerSpec {
        id: "rust-analyzer",
        languages: &["rust"],
        args: &[],
        install: InstallSpec {
            program: "rustup",
            args: &["component", "add", "rust-analyzer"],
            requires: &["rustup"],
            note: "用 rustup 装上 rust-analyzer 组件",
        },
    },
    ServerSpec {
        id: "pyright-langserver",
        languages: &["python"],
        args: &["--stdio"],
        install: InstallSpec {
            program: "npm",
            args: &["install", "-g", "pyright"],
            requires: &["node", "npm"],
            note: "安装到全局 npm 目录，无需重启应用",
        },
    },
    ServerSpec {
        id: "gopls",
        languages: &["go"],
        args: &[],
        install: InstallSpec {
            program: "go",
            args: &["install", "golang.org/x/tools/gopls@latest"],
            requires: &["go"],
            note: "用 go install 装到 GOPATH/bin",
        },
    },
];

/// 这个编辑器语言有没有可用的语言服务。`text`（无语法）+ 没有服务的语言
/// 返回 `None`，界面据此显示「无语言服务」而不是「未安装」。
pub(crate) fn server_for_language(language: &str) -> Option<&'static ServerSpec> {
    if language.is_empty() {
        return None;
    }
    SERVERS
        .iter()
        .find(|server| server.languages.contains(&language))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_and_ts_share_one_server() {
        let js = server_for_language("javascript").expect("javascript has a server");
        let ts = server_for_language("typescript").expect("typescript has a server");
        assert_eq!(js.id, "typescript-language-server");
        assert_eq!(js.id, ts.id);
        assert_eq!(js.args, &["--stdio"]);
    }

    #[test]
    fn unknown_language_has_no_server() {
        assert!(server_for_language("text").is_none());
        assert!(server_for_language("").is_none());
        assert!(server_for_language("brainfuck").is_none());
    }

    #[test]
    fn every_server_has_an_install_recipe() {
        for server in SERVERS {
            assert!(!server.install.program.is_empty(), "{}", server.id);
            assert!(!server.install.args.is_empty(), "{}", server.id);
            assert!(!server.languages.is_empty(), "{}", server.id);
        }
    }
}
