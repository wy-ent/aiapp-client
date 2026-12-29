//! 崩溃现场落盘：panic 与 Windows 上的未处理异常都往 `~/.config/aiapp/logs/crash.log` 写一行。
//!
//! 客户端是 GUI 进程，Windows 上按 `windows_subsystem = "windows"` 链接，release 版没有
//! 控制台：panic 信息只会随进程消失，用户看到的只是「应用闪退了」或者一条系统错误框
//!（「应用程序错误 0x000000…」），回来后什么线索都没有。这里把现场写进日志 ——
//! 设置里「打开日志文件夹」指的就是这个目录，以前那里一个文件都不落。
//!
//! * `std::panic::set_hook`：Rust 层的 panic（含主线程 panic 后 abort 的那种）；
//! * Windows 的 `SetUnhandledExceptionFilter`：访问冲突（`0xC0000005`）这类原生异常
//!   走不到 panic hook，只有这个入口能拿到异常码与地址。
//!
//! 写日志本身绝不能把应用带走：目录建不出来、写失败就静默放弃。

use std::io::Write as _;
use std::path::PathBuf;

use crate::ui::i18n::tr;

/// 单条记录要截断的长度上限：崩溃信息可能有很长的 backtrace，别让日志无限长大。
const MAX_ENTRY_BYTES: usize = 8 * 1024;

fn log_path() -> PathBuf {
    crate::core::prefs::config_dir().join("logs").join("crash.log")
}

/// 追加一条记录（自带时间戳）。写失败就算了。
fn append(entry: &str) {
    let path = log_path();
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut entry = entry.to_string();
    if entry.len() > MAX_ENTRY_BYTES {
        // 按字符边界截断，别在 UTF-8 中间切一刀。
        let mut end = MAX_ENTRY_BYTES;
        while end > 0 && !entry.is_char_boundary(end) {
            end -= 1;
        }
        entry.truncate(end);
        entry.push_str("…\n");
    }
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let _ = writeln!(file, "[{}] {entry}", timestamp());
}

/// `YYYY-MM-DD HH:MM:SS`（UTC，不做时区换算：只要能把几次崩溃排出先后就够）。
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// Unix 秒 → (年, 月, 日, 时, 分, 秒)，UTC。
///
/// 不用 `libc::localtime_r` / Win32 的 `localtime`：两边各一套、还要处理时区和线程安全，
/// 这里只要一个能按时间排序的标记。算法是 Howard Hinnant 的 `civil_from_days`。
fn civil_from_unix(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// 装好 panic hook：panic 时把位置、消息和 backtrace 写进日志，再交回原来的 hook
///（原来的 hook 负责往 stderr 打，dev 构建里还能看见）。
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| tr("(非字符串 panic 负载)", "(non-string panic payload)").to_string());
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| tr("(位置未知)", "(location unknown)").to_string());
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed").to_string();
        let entry = format!(
            "panic [{name}] {location}\n{payload}\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        append(&entry);
        previous(info);
    }));
}

/// Windows：未处理的结构化异常（`0xC0000005` 访问冲突这类走不到 panic hook 的崩溃）
/// 也落一条日志。
#[cfg(target_os = "windows")]
pub fn install_exception_handler() {
    use std::ffi::c_void;

    type ExceptionPointers = *mut c_void;
    /// `EXCEPTION_CONTINUE_SEARCH`：记完日志照旧交给系统，该弹错误框还弹。
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    #[repr(C)]
    struct ExceptionRecord {
        exception_code: u32,
        exception_flags: u32,
        exception_record: *mut c_void,
        exception_address: *mut c_void,
        number_parameters: u32,
        // 后面还有 15 个参数与 8 字节对齐的填充，这里只读前 5 个字段，不往下碰。
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn SetUnhandledExceptionFilter(
            filter: Option<unsafe extern "system" fn(ExceptionPointers) -> i32>,
        ) -> *mut c_void;
    }

    unsafe extern "system" fn filter(pointers: ExceptionPointers) -> i32 {
        if !pointers.is_null() {
            // SAFETY: 系统传进来的就是 `EXCEPTION_POINTERS`（两个指针），第一个字段指向
            // `EXCEPTION_RECORD`；只读它前 5 个字段。
            let record = unsafe { &*(pointers as *const ExceptionRecord) };
            // 只记真正的崩溃（0xC… 的严重异常），别把 C++ 异常之类的小事也写进来。
            if record.exception_code & 0xC000_0000 == 0xC000_0000 {
                append(&format!(
                    "unhandled exception code=0x{:08X} address=0x{:X}",
                    record.exception_code, record.exception_address as usize
                ));
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    // SAFETY: 只登记一个处理函数，它内部只做文件追加与读异常记录，不做别的。
    unsafe {
        SetUnhandledExceptionFilter(Some(filter));
    }
}

#[cfg(not(target_os = "windows"))]
pub fn install_exception_handler() {}

/// 启动即装好两个钩子。
pub fn install() {
    install_panic_hook();
    install_exception_handler();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_is_formatted() {
        // 0 = 1970-01-01 00:00:00 UTC；2001-09-09T01:46:40Z 是第 1e9 秒。
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_unix(1_000_000_000), (2001, 9, 9, 1, 46, 40));
        let text = timestamp();
        assert_eq!(text.len(), 19, "形如 2024-01-02 03:04:05：{text}");
    }

    /// 真正装一次 hook 并 panic：日志里要出现位置、消息和 backtrace（catch 住，测试不挂）。
    #[test]
    fn panic_lands_in_the_log() {
        // `config_dir()` 读的是进程级环境变量，别的测试也在用：跟它们拿同一把锁，
        // 跑完把原值放回去。
        let _guard = crate::core::prefs::lock_config_dir();
        let dir = std::env::temp_dir().join(format!(
            "aiapp-crash-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let previous = std::env::var_os("AIAPP_CONFIG_DIR");
        std::env::set_var("AIAPP_CONFIG_DIR", &dir);

        install_panic_hook();
        let result = std::panic::catch_unwind(|| panic!("boom-from-test"));
        assert!(result.is_err());
        let text = std::fs::read_to_string(dir.join("logs").join("crash.log")).unwrap_or_default();
        assert!(text.contains("boom-from-test"), "{text}");
        assert!(text.contains("crash.rs"), "{text}");
        assert!(text.contains("panic"), "{text}");

        match previous {
            Some(value) => std::env::set_var("AIAPP_CONFIG_DIR", value),
            None => std::env::remove_var("AIAPP_CONFIG_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
