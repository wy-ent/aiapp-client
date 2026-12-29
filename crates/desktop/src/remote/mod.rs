//! 远程工作区支持：通过系统 OpenSSH 客户端连接远程 Linux 主机。
//!
//! 连接测试、远程终端、远程文件浏览与端口转发都在这里；远程目录作为一等
//! "工作区目标"接入统一文件操作，见 [`crate::workspace::target`]。

/// 远端工作区的产物：稿子写在远端工作区里面（要改的那个仓库下 `.aiapp/artifacts/`），
/// 这里只负责把这份清单列回来。
pub mod artifacts;

pub mod ssh;
