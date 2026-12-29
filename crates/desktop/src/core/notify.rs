//! 任务完成提醒：提示音 + 系统通知。
//!
//! 桌面端是常驻应用，一个 AI 任务（对话回合）经常要跑好几分钟，用户会把窗口
//! 切走甚至走开等结果。回合结束时这里负责两件事：
//!
//! * **提示音**：macOS 用系统自带的 `afplay` 播放系统音，「完成 / 失败」是
//!   `Glass.aiff`，「等用户确认」换成 `Submarine.aiff`，两件事一听就能分开；
//! * **系统通知**：macOS 用 `osascript -e 'display notification …'`（不引第三方
//!   依赖，也不用打包成 `.app`），Linux 用 `notify-send`，Windows 用 PowerShell
//!   的 WinRT 通知。
//!
//! 两条路径都是「起一个短命子进程」，所以统一丢到后台线程执行，不阻塞 UI 线程；
//! 每次提醒最多两个瞬时子进程、几百毫秒就退出，没有常驻状态，也没有缓存。

use std::process::Stdio;

use crate::ui::i18n::tr;

/// 通知横幅放不下太长的一段，标题 / 正文都按字符数截断。
const MAX_TITLE_CHARS: usize = 60;
const MAX_BODY_CHARS: usize = 120;

/// 提醒的种类：决定通知正文怎么说，也决定提示音用哪个音色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskAlert {
    /// 回合正常结束，模型给出了回复。
    Reply,
    /// 回合停下来等用户点头（需求确认 / 文件与命令的权限确认）。
    WaitingConfirmation,
    /// 回合失败（自动重试已经用尽）。
    Failed,
}

impl TaskAlert {
    /// 通知标题（三种提醒共用一句）。
    pub fn title(self) -> &'static str {
        tr("任务执行完成", "Task finished")
    }

    /// 通知正文：带上对话标题，用户一眼看出是哪条任务。
    pub fn body(self, conversation_title: &str) -> String {
        let name = conversation_title.trim();
        let name = if name.is_empty() {
            tr("当前对话", "Current chat")
        } else {
            name
        };
        match self {
            TaskAlert::Reply => crate::trf!(
                "对话「{}」已回复",
                "Chat \"{}\" has a new reply",
                name
            ),
            TaskAlert::WaitingConfirmation => crate::trf!(
                "对话「{}」等待你的确认",
                "Chat \"{}\" is waiting for your confirmation",
                name
            ),
            TaskAlert::Failed => crate::trf!(
                "对话「{}」执行失败",
                "Chat \"{}\" failed",
                name
            ),
        }
    }
}

/// 一个任务结束时调用：`sound` / `banner` 分别对应设置里的两个开关。
///
/// 必须在 UI 线程调用（`tr` 读的是界面语言），真正的子进程放到后台线程跑。
pub fn task_finished(alert: TaskAlert, conversation_title: &str, sound: bool, banner: bool) {
    dispatch(
        alert,
        alert.title().to_string(),
        alert.body(conversation_title),
        sound,
        banner,
    );
}

/// 设置页的「试听」按钮：按当前开关立刻发一条示例提醒。
pub fn preview(sound: bool, banner: bool) {
    dispatch(
        TaskAlert::Reply,
        TaskAlert::Reply.title().to_string(),
        tr(
            "这是一条示例提醒，可以在设置里关掉。",
            "This is a sample alert; it can be turned off in Settings.",
        )
        .to_string(),
        sound,
        banner,
    );
}

fn dispatch(alert: TaskAlert, title: String, body: String, sound: bool, banner: bool) {
    if !sound && !banner {
        return;
    }
    let title = fit(&title, MAX_TITLE_CHARS);
    let body = fit(&body, MAX_BODY_CHARS);
    // 起子进程 / 等它退出都要时间，放到后台线程里，UI 线程只做状态更新。
    std::thread::spawn(move || {
        if sound {
            play_sound(alert);
        }
        if banner {
            show_notification(&title, &body);
        }
    });
}

/// 「等你点头」这一类提醒要不要用另一种音色。
///
/// 完成 / 失败共用一声「完成音」，只有停下来等确认换成另一个音，用户不用抬头
/// 看通知就知道是跑完了还是卡在权限 / 需求确认上。
fn waits_for_user(alert: TaskAlert) -> bool {
    matches!(alert, TaskAlert::WaitingConfirmation)
}

/// 按字符数截断（不是字节），超出的部分用「…」收尾。
fn fit(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        // 换行 / 制表符在通知横幅里会被压成空白，这里直接换成空格，避免挤成一团。
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// AppleScript 字符串字面量：转义反斜杠与双引号。
///
/// `display notification` 的正文是拼进脚本里的，对话标题里带引号（很常见：
/// 用户第一句话就是标题）会把脚本拼坏，所以必须转义。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn apple_script_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// mac 的 `display notification` 脚本正文（拆出来是为了能单测）。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn notification_script(title: &str, body: &str) -> String {
    format!(
        "display notification {} with title {}",
        apple_script_literal(body),
        apple_script_literal(title)
    )
}

/// 起一个子进程跑到底，stdin / 输出都丢掉（后台提醒，不该往终端里打东西）。
fn run(program: &str, args: &[&str]) -> bool {
    crate::core::process::command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn play_sound(alert: TaskAlert) {
    /// 任务完成 / 失败：清亮的一声。
    const DONE_SOUND: &str = "/System/Library/Sounds/Glass.aiff";
    /// 等用户确认（需求确认 / 权限确认）：低沉的一声，和完成音明显不同。
    const CONFIRM_SOUND: &str = "/System/Library/Sounds/Submarine.aiff";
    let file = if waits_for_user(alert) {
        CONFIRM_SOUND
    } else {
        DONE_SOUND
    };
    if std::path::Path::new(file).exists() && run("/usr/bin/afplay", &[file]) {
        return;
    }
    // 系统音文件被删掉时退回终端响铃，至少能听见一声。
    run("/usr/bin/osascript", &["-e", "beep"]);
}

#[cfg(target_os = "macos")]
fn show_notification(title: &str, body: &str) {
    run(
        "/usr/bin/osascript",
        &["-e", &notification_script(title, body)],
    );
}

#[cfg(target_os = "linux")]
fn play_sound(alert: TaskAlert) {
    // 主题音里 complete 是「完成」，message-new-instant 是「有新消息要你处理」。
    let (file, theme_id) = if waits_for_user(alert) {
        (
            "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
            "message-new-instant",
        )
    } else {
        (
            "/usr/share/sounds/freedesktop/stereo/complete.oga",
            "complete",
        )
    };
    if std::path::Path::new(file).exists() && run("paplay", &[file]) {
        return;
    }
    if run("canberra-gtk-play", &["-i", theme_id]) {
        return;
    }
    run("aplay", &["/usr/share/sounds/alsa/Front_Center.wav"]);
}

#[cfg(target_os = "linux")]
fn show_notification(title: &str, body: &str) {
    if run("notify-send", &["-a", "aiapp", title, body]) {
        return;
    }
    let text = format!("--text={title}\n{body}");
    run("zenity", &["--notification", &text]);
}

#[cfg(target_os = "windows")]
fn play_sound(alert: TaskAlert) {
    // 完成音上行（880 → 1175），等确认换成下行（1046 → 784），方向不同就不会听混。
    let beeps = if waits_for_user(alert) {
        "[console]::beep(1046,160); [console]::beep(784,260)"
    } else {
        "[console]::beep(880,180); [console]::beep(1175,240)"
    };
    run("powershell", &["-NoProfile", "-Command", beeps]);
}

#[cfg(target_os = "windows")]
fn show_notification(title: &str, body: &str) {
    // 单引号字符串里把 ' 翻倍即可转义。
    let quote = |text: &str| text.replace('\'', "''");
    let script = format!(
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
         $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
         $n = $t.GetElementsByTagName('text'); \
         $n.Item(0).AppendChild($t.CreateTextNode('{title}')) | Out-Null; \
         $n.Item(1).AppendChild($t.CreateTextNode('{body}')) | Out-Null; \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('aiapp').Show([Windows.UI.Notifications.ToastNotification]::new($t));",
        title = quote(title),
        body = quote(body),
    );
    run("powershell", &["-NoProfile", "-Command", &script]);
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn play_sound(_alert: TaskAlert) {}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn show_notification(_title: &str, _body: &str) {}

/// macOS：应用在后台时在 Dock 图标上弹一下（一次性提醒），配合提示音和通知
/// 更容易被注意到；其它平台没有对应动作，空实现。
#[cfg(target_os = "macos")]
pub fn bounce_dock_icon() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
}

#[cfg(not(target_os = "macos"))]
pub fn bounce_dock_icon() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_script_literal_escapes_quotes_and_backslashes() {
        assert_eq!(apple_script_literal("hi"), "\"hi\"");
        assert_eq!(
            apple_script_literal("他说\"好\""),
            "\"他说\\\"好\\\"\""
        );
        assert_eq!(apple_script_literal("a\\b"), "\"a\\\\b\"");
    }

    #[test]
    fn notification_script_keeps_title_and_body_inside_their_quotes() {
        let script = notification_script("任务执行完成", "对话「改个按钮」已回复");
        assert_eq!(
            script,
            "display notification \"对话「改个按钮」已回复\" with title \"任务执行完成\""
        );
        // 标题里带双引号不会把脚本拼坏。
        let quoted = notification_script("t", "a\"b");
        assert!(quoted.contains("\\\""));
    }

    #[test]
    fn body_names_the_conversation_and_falls_back_when_empty() {
        let body = TaskAlert::Reply.body("改个按钮");
        assert!(body.contains("改个按钮"));
        assert!(body.contains("已回复"));
        let waiting = TaskAlert::WaitingConfirmation.body("  ");
        assert!(waiting.contains("当前对话"));
        assert!(waiting.contains("确认"));
        let failed = TaskAlert::Failed.body("跑构建");
        assert!(failed.contains("跑构建"));
    }

    #[test]
    fn only_waiting_confirmation_uses_the_other_sound() {
        // 等确认必须和「完成 / 失败」分开音色，否则用户会把要点头听成跑完了。
        assert!(waits_for_user(TaskAlert::WaitingConfirmation));
        assert!(!waits_for_user(TaskAlert::Reply));
        assert!(!waits_for_user(TaskAlert::Failed));
    }

    #[test]
    fn fit_truncates_by_chars_and_flattens_control_chars() {
        assert_eq!(fit("短文本", MAX_BODY_CHARS), "短文本");
        let long = "字".repeat(MAX_BODY_CHARS + 5);
        let fitted = fit(&long, MAX_BODY_CHARS);
        assert_eq!(fitted.chars().count(), MAX_BODY_CHARS + 1);
        assert!(fitted.ends_with('…'));
        assert_eq!(fit("第一行\n第二行", MAX_BODY_CHARS), "第一行 第二行");
    }
}
