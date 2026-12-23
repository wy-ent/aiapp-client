//! V0: mode chooser shown only for `--choose-mode` / developer-edition builds.

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, Screen};
use crate::prefs::UiMode;
use crate::theme;
use crate::ui::{self, c};

pub fn render(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let normal_card = mode_card(
        "mode-select-normal",
        IconName::LayoutDashboard,
        crate::i18n::tr("普通模式", "Normal mode"),
        crate::i18n::tr("说一句话，生成一个能用的应用。", "Say a sentence, generate a usable app."),
        &[crate::i18n::tr("对话生成应用", "Generate apps from chat"), crate::i18n::tr("我的应用与 AI 团队", "My apps & AI team"), crate::i18n::tr("设置与数据在本机", "Settings and data stay local")],
        false,
    )
    .on_click(cx.listener(|this, _, window, cx| {
        this.set_mode(UiMode::Normal, window, cx);
        let _ = this;
        cx.notify();
    }));

    let dev_card = mode_card(
        "mode-select-developer",
        IconName::Code,
        crate::i18n::tr("开发者模式", "Developer mode"),
        crate::i18n::tr("面向需要查看文件、终端、Git 与远程 Linux 的用户。", "For users who need files, terminal, Git and remote Linux."),
        &[crate::i18n::tr("代码与文件树、终端", "Code, file tree and terminal"), crate::i18n::tr("Git 提交与推送", "Git commit and push"), crate::i18n::tr("SSH 远程 Linux 工作区", "SSH remote Linux workspaces")],
        true,
    )
    .on_click(cx.listener(|this, _, window, cx| {
        this.set_mode(UiMode::Developer, window, cx);
        cx.notify();
    }));

    let _ = app;
    let _ = Screen::ModeSelect;

    div()
        .size_full()
        .bg(c(theme::CANVAS))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(26.))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(
                    ui::h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child(ui::brand_mark(34., theme::BRAND, theme::SURFACE))
                        .child(ui::tb(crate::i18n::tr("aiapp 桌面端", "aiapp Desktop"), 17., theme::INK, ui::ui_semibold())),
                )
                .child(ui::t(
                    crate::i18n::tr("选择界面模式。两种模式共享同一份应用、对话与数据，之后可以在设置中随时切换。", "Choose an interface mode. Both modes share the same apps, chats and data, and you can switch anytime in settings."),
                    12.,
                    theme::INK_3,
                )),
        )
        .child(
            ui::h_flex()
                .gap(px(16.))
                .items_stretch()
                .child(normal_card)
                .child(dev_card),
        )
        .child(ui::t(
            crate::i18n::tr("开发者版安装包首次启动会显示本页；普通版首次启动直接进入普通模式。", "The developer build shows this page on first launch; the normal build goes straight to Normal mode."),
            11.,
            theme::INK_4,
        ))
        .into_any_element()
}

fn mode_card(
    id: &'static str,
    icon: IconName,
    title: &'static str,
    desc: &'static str,
    bullets: &[&'static str],
    highlight: bool,
) -> Stateful<Div> {
    let mut card = div()
        .id(id)
        .w(px(360.))
        .p(px(20.))
        .rounded(px(14.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .flex()
        .flex_col()
        .gap(px(12.))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .shadow_sm();
    if highlight {
        card = card.border_color(c(theme::BRAND));
    }
    card.child(
        ui::h_flex()
            .gap(px(10.))
            .items_center()
            .child(
                div()
                    .size(px(36.))
                    .rounded(px(10.))
                    .bg(c(if highlight { theme::BRAND_50 } else { theme::SURFACE_SOFT }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::icon(
                        icon,
                        18.,
                        if highlight { theme::BRAND_600 } else { theme::INK_2 },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(ui::tb(title, 15., theme::INK, ui::ui_semibold()))
                    .child(ui::t(desc, 12., theme::INK_3)),
            ),
    )
    .child(ui::hline(theme::LINE_SOFT))
    .child(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(bullets.iter().map(|b| {
                ui::h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(ui::icon(IconName::Check, 12., theme::GREEN_INK))
                    .child(ui::t(*b, 12., theme::INK_2))
            })),
    )
    .child(
        div()
            .h(px(36.))
            .w_full()
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .bg(c(if highlight { theme::BRAND } else { theme::SURFACE_SOFT }))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(if highlight {
                theme::SURFACE
            } else {
                theme::INK_2
            }))
            .child(crate::trf!("进入{title}", "Enter {title}")),
    )
}
