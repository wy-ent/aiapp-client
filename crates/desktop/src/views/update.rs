//! 设置 › 关于 › 版本与更新：当前版本 / 最新版本、更新通道、自动检查、下载源与下载进度。
//!
//! 状态与动作在 `crate::app::update`；这里只按状态画界面。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, UpdatePhase};
use crate::core::update::{self, ReleaseInfo, UpdateChannel, UpdateSource};
use crate::ui::i18n::tr;
use crate::ui::{self, c, theme};

pub fn page(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let current = update::current_version();
    let card = version_card(app, cx);
    let source = source_card(app, cx);
    // 有新版本时，最上面多一张横幅（下载 / 下载中 / 下载完成都在它里面）。
    let banner = match app.update.phase {
        UpdatePhase::Available | UpdatePhase::Downloading | UpdatePhase::Downloaded => {
            app.update.release.clone().map(|release| banner_card(app, &release, cx))
        }
        _ => None,
    };
    v_flex()
        .w_full()
        .max_w(px(820.))
        .gap(px(14.))
        .children(banner)
        .child(card)
        .child(source)
        .into_any_element()
}

// -------------------------------------------------------------------------
// 新版本横幅
// -------------------------------------------------------------------------

fn banner_card(app: &mut App, release: &ReleaseInfo, cx: &mut Context<App>) -> AnyElement {
    let mut body = v_flex().flex_1().min_w_0().gap(px(6.)).child(
        h_flex()
            .gap(px(8.))
            .items_center()
            .child(ui::tb(
                format!("{} {}", tr("发现新版本", "New version"), release.version_label()),
                12.5,
                theme::BRAND_600,
                ui::ui_bold(),
            ))
            .when(release.prerelease, |s| s.child(badge(tr("预发布", "Pre-release"), BadgeTone::Amber)))
            .when(!release.published_at.is_empty(), |s| {
                s.child(ui::t(release.published_at.clone(), 10.5, theme::INK_3))
            }),
    );

    if let Some(notes) = notes_preview(release) {
        body = body.child(notes);
    }

    body = body.child(match app.update.phase {
        UpdatePhase::Downloading => download_progress(app, cx),
        UpdatePhase::Downloaded => downloaded_row(app, cx),
        _ => available_actions(app.update.source_used, cx),
    });

    div()
        .w_full()
        .rounded(px(12.))
        .border_1()
        .border_color(c(theme::BRAND))
        .bg(c(theme::BRAND_50))
        .p(px(15.))
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(28.))
                        .flex_shrink_0()
                        .rounded(px(9.))
                        .bg(c(theme::BRAND))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ui::icon(IconName::ArrowUp, 15., theme::SURFACE)),
                )
                .child(body),
        )
        .into_any_element()
}

/// 更新说明：只取前几行、去掉 markdown 的井号与空行，太长不占满横幅。
fn notes_preview(release: &ReleaseInfo) -> Option<AnyElement> {
    let lines: Vec<String> = release
        .notes
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim().to_string())
        .filter(|line| !line.is_empty())
        // 「What's Changed」这类自动生成的标题不显示，看下面的条目就够。
        .filter(|line| !line.eq_ignore_ascii_case("what's changed"))
        .take(4)
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut list = v_flex().gap(px(3.));
    for line in lines {
        list = list.child(
            h_flex()
                .gap(px(6.))
                .items_start()
                .child(div().mt(px(5.)).size(px(4.)).rounded(px(2.)).bg(c(theme::INK_4)))
                .child(ui::t(line, 11., theme::INK_2)),
        );
    }
    Some(list.into_any_element())
}

fn available_actions(
    source_used: Option<UpdateSource>,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut row = h_flex().gap(px(8.)).items_center().pt(px(3.)).child(pill_button(
        "update-download",
        tr("下载并安装", "Download & install"),
        true,
        IconName::ArrowDown,
        cx,
        |this, _, cx| this.update_start_download(cx),
    ));
    row = row.child(
        div()
            .id("update-notes")
            .cursor_pointer()
            .child(ui::t(tr("查看更新说明", "Release notes"), 11., theme::BRAND_600))
            .on_click(cx.listener(|this, _, _, cx| open_releases_page(this, cx))),
    );
    row = row.child(div().flex_1());
    if let Some(source) = source_used {
        row = row.child(ui::t(
            crate::trf!("{} 下载源", "{} source", source.label()),
            10.5,
            theme::INK_4,
        ));
    }
    row.into_any_element()
}

/// 「查看更新说明」：用系统浏览器打开发行版页面（`open_folder` 在各平台走的都是
/// 系统「打开这个地址」的入口，传网址就是开浏览器）。
fn open_releases_page(app: &mut App, cx: &mut Context<App>) {
    let page = app
        .update
        .release
        .as_ref()
        .map(|release| release.source.releases_page())
        .unwrap_or(update::GITHUB_RELEASES_PAGE);
    crate::app::open_folder(std::path::Path::new(page));
    cx.notify();
}

fn download_progress(app: &App, cx: &mut Context<App>) -> AnyElement {
    let done = app.update.downloaded_bytes();
    let total = app.update.total;
    let percent = app.update.percent().unwrap_or(0);
    let name = app
        .update
        .release
        .as_ref()
        .map(|release| release.asset_name.clone())
        .unwrap_or_default();
    let size_text = if total > 0 {
        format!("{:.1} / {:.1} MB · {percent}%", mb(done), mb(total))
    } else {
        format!("{:.1} MB", mb(done))
    };
    let source_label = app
        .update
        .source_used
        .map(|source| source.label().to_string())
        .unwrap_or_default();

    v_flex()
        .w_full()
        .gap(px(7.))
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(ui::t(
                    crate::trf!("正在下载 {}", "Downloading {}", name),
                    11.5,
                    theme::INK,
                ))
                .child(div().flex_1())
                .child(ui::t(size_text, 10.5, theme::INK_4)),
        )
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded(px(3.))
                .bg(c(theme::LINE_SOFT))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(percent as f32 / 100.))
                        .rounded(px(3.))
                        .bg(c(theme::BRAND)),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(ui::t(
                    if source_label.is_empty() {
                        tr("下载中…", "Downloading…").to_string()
                    } else {
                        crate::trf!("{} 下载中…", "Downloading from {}…", source_label)
                    },
                    10.5,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("update-cancel")
                        .cursor_pointer()
                        .text_size(px(11.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::BRAND_600))
                        .child(tr("取消", "Cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.update_cancel_download(cx))),
                ),
        )
        .into_any_element()
}

fn downloaded_row(app: &App, cx: &mut Context<App>) -> AnyElement {
    let file = app
        .update
        .downloaded
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let name = app
        .update
        .release
        .as_ref()
        .map(|release| release.asset_name.clone())
        .unwrap_or_default();
    let meta = format!(
        "{:.1} MB · {}",
        mb(app.update.downloaded_bytes()),
        tr("下载完成", "Download complete")
    );

    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded(px(3.))
                .bg(c(theme::GREEN))
                .child(div().h_full().w_full().rounded(px(3.)).bg(c(theme::GREEN))),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(9.))
                .items_center()
                .child(
                    div()
                        .size(px(26.))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .bg(c(theme::GREEN_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ui::icon(IconName::Check, 14., theme::GREEN_INK)),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::mono(name, 11., theme::INK))
                        .child(ui::t(meta, 10.5, theme::INK_4)),
                )
                .child(div().flex_1())
                .child(pill_button(
                    "update-reveal",
                    tr("打开所在文件夹", "Show in folder"),
                    false,
                    IconName::FolderOpen,
                    cx,
                    |this, _, cx| this.update_reveal_downloaded(cx),
                ))
                .child(pill_button(
                    "update-open",
                    tr("打开安装包", "Open package"),
                    true,
                    IconName::ArrowDown,
                    cx,
                    |this, _, cx| this.update_open_downloaded(cx),
                )),
        )
        .child(ui::t(
            tr(
                "macOS 会把磁盘映像挂起来：把 aiapp 拖进「应用程序」，再重新打开客户端即可。",
                "macOS mounts the disk image: drag aiapp into Applications, then reopen the client.",
            ),
            10.5,
            theme::INK_4,
        ))
        .child(ui::t(file, 10., theme::INK_4))
        .into_any_element()
}

// -------------------------------------------------------------------------
// 版本卡片
// -------------------------------------------------------------------------

fn version_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let current = update::current_version();
    let phase = app.update.phase.clone();
    let checking = phase == UpdatePhase::Checking;

    let stamp = if checking {
        tr("正在检查…", "Checking…").to_string()
    } else {
        match app.update.last_check {
            Some(at) => ago(at.elapsed()),
            None => tr("还没检查过", "Not checked yet").to_string(),
        }
    };

    let mut rows = v_flex().w_full().pt(px(4.)).child(key_row(
        tr("当前版本", "Current version"),
        h_flex()
            .gap(px(7.))
            .items_center()
            .child(ui::mono(current.clone(), 11., theme::INK))
            .child(ui::t(
                crate::trf!("· {}", "· {}", update::platform_label()),
                10.5,
                theme::INK_4,
            ))
            .into_any_element(),
    ));

    // 最新版本那一行：查到就给标签，没查到就给状态说明。
    let latest = match (&app.update.release, &phase) {
        (Some(release), UpdatePhase::Available | UpdatePhase::Downloading | UpdatePhase::Downloaded) => {
            Some((release.version_label().to_string(), true))
        }
        (Some(release), _) => Some((release.version_label().to_string(), false)),
        _ => None,
    };
    if let Some((tag, newer)) = latest {
        let mut row = h_flex().gap(px(7.)).items_center().child(ui::mono(tag, 11., theme::INK));
        if newer {
            row = row.child(badge(tr("可更新", "Available"), BadgeTone::Green));
        } else {
            row = row.child(badge(tr("已是最新", "Up to date"), BadgeTone::Green));
        }
        rows = rows.child(key_row(tr("最新版本", "Latest version"), row.into_any_element()));
    }

    rows = rows.child(key_row(
        tr("更新通道", "Update channel"),
        h_flex()
            .gap(px(8.))
            .children(UpdateChannel::ALL.into_iter().enumerate().map(|(index, channel)| {
                let active = app.prefs.update_channel == channel;
                option_pill(
                    ("update-channel-option", index),
                    channel.label(),
                    active,
                    cx,
                    move |this, _, cx| this.set_update_channel(channel, cx),
                )
            }))
            .into_any_element(),
    ));

    rows = rows.child(key_row(
        tr("自动检查", "Check automatically"),
        switch(app.prefs.update_auto_check, cx, |this, _, cx| {
            let next = !this.prefs.update_auto_check;
            this.set_update_auto_check(next, cx);
        }),
    ));

    // 失败原因（检查失败 / 下载失败）直接写在卡片里。
    let mut card = ui::card().p(px(15.)).child(
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(7.))
                    .child(ui::tb(tr("版本", "Version"), 13., theme::INK, ui::ui_bold()))
                    .child(div().flex_1())
                    .child(ui::t(stamp, 10.5, theme::INK_4))
                    .child(pill_button(
                        "update-check",
                        tr("检查更新", "Check for updates"),
                        false,
                        IconName::RefreshCw,
                        cx,
                        |this, _, cx| this.update_check(cx),
                    )),
            ),
    );

    if let Some(err) = &app.update.error {
        card = card.child(
            div()
                .w_full()
                .rounded(px(8.))
                .bg(c(theme::RED_50))
                .p(px(9.))
                .child(ui::t(err.clone(), 11., theme::RED_INK)),
        );
    }

    card.child(rows)
        .child(ui::t(
            tr(
                "启动后自动检查一次，之后每 6 小时一次；预发布通道包含 -alpha / -beta / -rc / -dev 标签。",
                "Checked once at startup, then every 6 hours; the pre-release channel includes -alpha / -beta / -rc / -dev tags.",
            ),
            10.5,
            theme::INK_4,
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// 下载源卡片
// -------------------------------------------------------------------------

fn source_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let used = app
        .update
        .source_used
        .map(|source| crate::trf!("当前走 {}", "Using {}", source.label()).to_string());

    let pills = h_flex()
        .gap(px(8.))
        .children(UpdateSource::ALL.into_iter().enumerate().map(|(index, source)| {
            let active = app.prefs.update_source == source;
            option_pill(("update-source-option", index), source.label(), active, cx, move |this, _, cx| {
                this.set_update_source(source, cx)
            })
        }));

    let rows = v_flex()
        .w_full()
        .pt(px(4.))
        .child(key_row(
            tr("GitHub 发行版", "GitHub releases"),
            ui::mono("github.com/wy-ent/aiapp-client/releases", 11., theme::INK).into_any_element(),
        ))
        .child(key_row(
            tr("CNB 发行版", "CNB releases"),
            ui::mono("cnb.cool/wyent/aiapp-client/-/releases", 11., theme::INK).into_any_element(),
        ))
        .child(key_row(
            tr("下载目录", "Downloads folder"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::mono(
                    update::downloads_dir().display().to_string(),
                    11.,
                    theme::INK,
                ))
                .child(
                    div()
                        .id("update-open-dir")
                        .cursor_pointer()
                        .text_size(px(11.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::BRAND_600))
                        .child(tr("打开", "Open"))
                        .on_click(cx.listener(|this, _, _, cx| this.update_open_downloads_dir(cx))),
                )
                .into_any_element(),
        ));

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .child(ui::tb(tr("下载源", "Download source"), 13., theme::INK, ui::ui_bold()))
                        .child(div().flex_1())
                        .children(used.map(|text| ui::t(text, 10.5, theme::INK_4))),
                )
                .child(pills)
                .child(ui::t(
                    tr(
                        "自动：国内网络走 CNB，国外网络走 GitHub，那个源不通时换另一个；也可以手动指定一个源。",
                        "Auto: CNB inside China, GitHub elsewhere, falling back to the other when unreachable; or pick one source manually.",
                    ),
                    10.5,
                    theme::INK_4,
                ))
                .child(rows),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// 小部件
// -------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum BadgeTone {
    Green,
    Amber,
}

fn badge(text: &'static str, tone: BadgeTone) -> AnyElement {
    let (bg, ink) = match tone {
        BadgeTone::Green => (theme::GREEN_50, theme::GREEN_INK),
        BadgeTone::Amber => (theme::AMBER_50, theme::AMBER_INK),
    };
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(c(bg))
        .text_size(px(9.5))
        .font_weight(ui::ui_bold())
        .line_height(relative(1.3))
        .text_color(c(ink))
        .child(text)
        .into_any_element()
}

/// 卡片里的按钮：`primary` 是主操作（品牌色实心），否则是描边按钮。
///
/// 与其他设置卡片里的 `option_pill` 同一套尺寸（高 30、圆角 8、12 号字）。
fn pill_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    icon: IconName,
    cx: &mut Context<App>,
    action: fn(&mut App, &mut Window, &mut Context<App>),
) -> AnyElement {
    let button = h_flex()
        .id(id)
        .h(px(30.))
        .px(px(13.))
        .rounded(px(8.))
        .gap(px(6.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .border_1()
        .border_color(c(if primary { theme::BRAND } else { theme::LINE }))
        .bg(c(if primary { theme::BRAND } else { theme::SURFACE }))
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_semibold())
        .text_color(c(if primary { theme::SURFACE } else { theme::INK_2 }))
        .child(ui::icon(
            icon,
            13.,
            if primary { theme::SURFACE } else { theme::INK_3 },
        ))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)));
    button.into_any_element()
}

/// 与外观设置里同一套的选项药丸（选中＝品牌色描边 + 圆点）。
fn option_pill(
    id: (&'static str, usize),
    label: &'static str,
    active: bool,
    cx: &mut Context<App>,
    action: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(30.))
        .px(px(14.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .cursor_pointer()
        .border_1()
        .border_color(c(if active { theme::BRAND } else { theme::LINE }))
        .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(if active { theme::BRAND_600 } else { theme::INK_2 }))
        .when(active, |s| s.child(ui::dot(theme::BRAND)))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .into_any_element()
}

/// 开关（与调试卡片里那个同一个尺寸）。
fn switch(
    on: bool,
    cx: &mut Context<App>,
    action: fn(&mut App, &mut Window, &mut Context<App>),
) -> AnyElement {
    div()
        .id("update-auto-check")
        .w(px(34.))
        .h(px(19.))
        .flex_shrink_0()
        .rounded(px(10.))
        .p(px(2.))
        .cursor_pointer()
        .bg(c(if on { theme::BRAND } else { theme::LINE }))
        .flex()
        .when(on, |s| s.justify_end())
        .child(div().size(px(15.)).rounded(px(8.)).bg(c(theme::SURFACE)))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .into_any_element()
}

fn key_row(label: &'static str, value: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(30.))
        .items_center()
        .justify_between()
        .gap(px(10.))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .py(px(5.))
        .child(ui::t(label, 11.5, theme::INK_3))
        .child(value)
        .into_any_element()
}

/// 字节 → MB（一位小数）。
fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// 「刚刚 / N 分钟前 / N 小时前检查」。
fn ago(elapsed: std::time::Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        return tr("刚刚检查", "Checked just now").to_string();
    }
    if seconds < 3600 {
        return crate::trf!("{} 分钟前检查", "Checked {} min ago", seconds / 60);
    }
    crate::trf!("{} 小时前检查", "Checked {} h ago", seconds / 3600)
}
