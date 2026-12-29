//! 子进程启动的公共入口。
//!
//! Windows 上每启动一个控制台程序（git / cmd / powershell / node / curl / ssh …），
//! 系统都会给它新建一个控制台窗口：客户端本身是 GUI 进程（`windows_subsystem =
//! "windows"`，没有控制台），于是每个子进程都在屏幕上闪一下黑框。启动时更新检查、
//! 语言服务探测、CLI 定位连着跑几条命令，就是一片闪烁。
//!
//! 这里统一给 Windows 的命令加上 `CREATE_NO_WINDOW`：子进程照样有控制台（stdout /
//! stderr 管道、Ctrl+C 之类都不受影响），只是不给它建窗口。其它平台等价于
//! `Command::new`。
//!
//! 只给「后台跑的」命令用这个入口；`open` / `explorer` 这类要弹窗口的 GUI 程序
//! 直接 `Command::new` 即可（Windows 上 GUI 程序本来就不建控制台）。

use std::ffi::OsStr;
use std::process::Command;

/// `Command::new`，Windows 上不弹出控制台窗口。
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW`：子进程不建控制台窗口。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 入口返回的 `Command` 照常能设参数、能跑起来并拿到输出（各平台都成立）。
    #[test]
    fn command_runs_and_captures_output() {
        #[cfg(target_os = "windows")]
        let mut cmd = command("cmd");
        #[cfg(target_os = "windows")]
        cmd.args(["/C", "echo aiapp"]);

        #[cfg(not(target_os = "windows"))]
        let mut cmd = command("sh");
        #[cfg(not(target_os = "windows"))]
        cmd.args(["-c", "echo aiapp"]);

        let output = cmd.output().expect("spawn failed");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "aiapp");
    }
}
