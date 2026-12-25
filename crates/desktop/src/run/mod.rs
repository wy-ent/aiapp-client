//! 快捷运行：自动检测工作区里可运行的目标，并管理它们的长驻进程。
//!
//! * `detect`：扫描目录（含多仓库工作区的每个仓库）里的 manifest，产出 [`RunTarget`]；
//!   远程工作区走 `ssh::remote_scan_script` 抓一份 manifest 快照，再按同一套规则识别。
//! * `process`：[`RunSession`] 负责启动 / 停止进程组、收集输出尾部并识别本地地址。
//!
//! 检测只读 manifest（Cargo.toml / package.json / pom.xml / build.gradle），命令由固定
//! 规则拼出来（Node 用用户在 prefs 里设的 npm / pnpm，只出一种），不接受任意输入；扫描
//! 在后台线程跑（`app::run` 里 `background_spawn`），结果是一小份快照（最多
//! [`detect::MAX_TARGETS`] 条），UI 只读快照、不碰磁盘。

mod detect;
mod process;

pub(crate) use detect::{
    detect_remote_targets, detect_snapshot, detect_targets, DetectOutcome, MAX_TARGETS,
};
pub(crate) use process::{
    find_local_url, isolate_process_group, spawn_command, spawn_remote_command, stop_session,
    strip_ansi, RunSession, RunStatus, MAX_LOG_LINES,
};

/// 同时最多保留 8 个会话（运行与「安装依赖」共用这张表）：每个会话最多 400 行日志，
/// 常驻内存上限约 1.3MB。
pub(crate) const MAX_RUN_SESSIONS: usize = 8;

/// 可运行目标的类型（决定徽标配色与排序）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum RunTargetKind {
    Rust,
    Node,
    Java,
    /// 现有 AI 生成小程序的预览：不是进程，动作是打开内置浏览器的小程序页。
    MiniApp,
}

impl RunTargetKind {
    /// 目标类型的中文 / 英文名（副行「路径 · Rust」用）。
    pub(crate) fn label(self) -> &'static str {
        match self {
            RunTargetKind::Rust => "Rust",
            RunTargetKind::Node => crate::ui::i18n::tr("Node", "Node"),
            RunTargetKind::Java => "Java",
            RunTargetKind::MiniApp => crate::ui::i18n::tr("小程序预览", "Mini app"),
        }
    }

    fn order(self) -> u8 {
        match self {
            RunTargetKind::Rust => 0,
            RunTargetKind::Node => 1,
            RunTargetKind::Java => 2,
            RunTargetKind::MiniApp => 3,
        }
    }

    fn key(self) -> &'static str {
        match self {
            RunTargetKind::Rust => "cargo",
            RunTargetKind::Node => "node",
            RunTargetKind::Java => "java",
            RunTargetKind::MiniApp => "miniapp",
        }
    }
}

/// 一个自动检测出来的可运行目标。规模很小（最多 [`MAX_TARGETS`] 条），整份存在 `App` 上。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct RunTarget {
    /// 稳定键：`<kind>|<相对目录>|<命令>`，同工作区重复扫描不变（运行会话按它索引）。
    pub id: String,
    /// 方括号里的名字：`aiapp-server` / `aiapp-client-ui`。
    pub label: String,
    pub kind: RunTargetKind,
    /// 命令行：列表里统一是 `cargo run` / `pnpm dev`；Rust 的 `--release` 由面板上的
    /// Cargo 配置下拉在点运行时补（`App::run_effective_command`）。小程序预览为空。
    pub command: String,
    /// 运行目录：本地是绝对路径；远程工作区是远端主机上的绝对路径（命令通过 SSH
    /// 在那个目录里执行）。
    pub dir: std::path::PathBuf,
    /// 展示用相对路径（相对工作区根，`/` 分隔；工作区根本身为空串）。
    pub rel_dir: String,
    /// 缺依赖时要先跑的命令（`npm install` / `pnpm install`）：行内显示「安装」按钮；
    /// 依赖齐全（有 `node_modules`）或不是 Node 目标时为 `None`。
    pub install_command: Option<String>,
}

impl RunTarget {
    /// 运行前需要先安装依赖（行内「安装」按钮的显示条件）。
    pub(crate) fn needs_install(&self) -> bool {
        self.install_command.is_some()
    }
}
