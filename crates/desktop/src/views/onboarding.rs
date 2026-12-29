//! 初始引导：第一次打开客户端时盖在主界面上的两步问卷（`初始引导-v1.html`）。
//!
//! * 第一步：职业问卷（笼统几档，[`Profession`]）。
//! * 第二步：按职业给出的快捷内容 —— 内置规则技能、应用市场模板、客户端开关，
//!   全部勾上，可以一个个取消。
//!
//! 整页盖在所有界面之上（`absolute` + `occlude`），走完 / 跳过后由
//! `prefs.onboarding_done` 关掉，见 `crate::app::onboarding`。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, OnboardingStep};
use crate::core::onboarding::{self, Profession};
use crate::ui::theme;
use crate::ui::{self, c};

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    crate::ui::i18n::tr(zh, en)
}

/// 职业卡片上的图标。
fn profession_icon(prof: Profession) -> IconName {
    match prof {
        Profession::Developer => IconName::Code,
        Profession::Design => IconName::Palette,
        Profession::Creator => IconName::Megaphone,
        Profession::Office => IconName::Briefcase,
        Profession::Commerce => IconName::ShoppingCart,
        Profession::Student => IconName::GraduationCap,
        Profession::Other => IconName::Ellipsis,
    }
}

pub fn render(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let step = app.onboarding.step;
    let body = match step {
        OnboardingStep::Profession => profession_step(app, cx),
        OnboardingStep::Picks => picks_step(app, cx),
    };
    v_flex()
        .id("onboarding-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(c(theme::CANVAS))
        .occlude()
        .child(top_bar(app, step, cx))
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .justify_center()
                .px(px(30.))
                .child(body),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// 顶部：品牌 / 步骤条 / 跳过
// -------------------------------------------------------------------------

fn top_bar(app: &mut App, step: OnboardingStep, cx: &mut Context<App>) -> AnyElement {
    let first_on = step == OnboardingStep::Profession;
    ui::h_flex()
        .w_full()
        .h(px(52.))
        .flex_shrink_0()
        .items_center()
        .gap(px(14.))
        .px(px(20.))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .child(
            ui::h_flex()
                .gap(px(8.))
                .items_center()
                .flex_shrink_0()
                .child(ui::brand_mark(26., theme::BRAND, theme::SURFACE))
                .child(ui::tb("aiapp", 13., theme::INK, ui::ui_semibold())),
        )
        .child(div().flex_1())
        .child(
            ui::h_flex()
                .gap(px(8.))
                .items_center()
                .flex_shrink_0()
                .child(step_badge("1", tr("选职业", "Profession"), first_on))
                .child(div().w(px(28.)).h(px(1.)).bg(c(theme::LINE)))
                .child(step_badge("2", tr("挑内容", "Picks"), !first_on)),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("onboarding-skip")
                .flex_shrink_0()
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(c(theme::INK_3))
                .hover(|s| s.text_color(c(theme::INK)))
                .child(tr("跳过引导 ›", "Skip ›"))
                .on_click(cx.listener(|this, _, _, cx| this.onboarding_skip(cx))),
        )
        .into_any_element()
}

/// 步骤条上的一档：当前步是实心主色圆 + 主色字，另一档是空心圆 + 灰字。
fn step_badge(index: &'static str, label: &'static str, current: bool) -> AnyElement {
    ui::h_flex()
        .gap(px(6.))
        .items_center()
        .child(
            div()
                .size(px(17.))
                .rounded(px(999.))
                .flex()
                .items_center()
                .justify_center()
                .bg(c(if current {
                    theme::BRAND
                } else {
                    theme::SURFACE
                }))
                .border_1()
                .border_color(c(if current {
                    theme::BRAND
                } else {
                    theme::LINE
                }))
                .text_size(px(10.))
                .text_color(c(if current {
                    theme::SURFACE
                } else {
                    theme::INK_4
                }))
                .child(index),
        )
        .child(
            ui::t(
                label,
                11.,
                if current { theme::BRAND } else { theme::INK_4 },
            )
            .font_weight(if current {
                ui::ui_semibold()
            } else {
                ui::ui_regular()
            }),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// 第一步：职业问卷
// -------------------------------------------------------------------------

fn profession_step(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let selected = app.onboarding.profession;
    let mut grid = v_flex().w_full().flex_wrap().flex_row().gap(px(11.));
    for (index, prof) in Profession::ALL.into_iter().enumerate() {
        grid = grid.child(profession_card(index, prof, selected == Some(prof), cx));
    }
    let can_next = selected.is_some();

    v_flex()
        .w_full()
        .max_w(px(820.))
        .gap(px(0.))
        .child(ui::eyebrow(
            tr("第 1 步 / 共 2 步", "Step 1 of 2"),
            theme::BRAND,
        ))
        .child(
            div().mt(px(8.)).child(ui::tb(
                tr("你是做什么的？", "What do you do?"),
                22.,
                theme::INK,
                ui::ui_semibold(),
            )),
        )
        .child(
            div().mt(px(8.)).mb(px(22.)).child(ui::t(
                tr(
                    "按职业给你摆好常用的技能、小程序和工具，之后随时能改。",
                    "We will set up the skills, mini apps and tools for your line of work — you can change them later.",
                ),
                12.,
                theme::INK_3,
            )),
        )
        .child(grid)
        .child(
            ui::h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .mt(px(20.))
                .pt(px(14.))
                .border_t_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::t(
                    tr("选一个最接近的就行", "Pick the closest one"),
                    10.5,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_ghost("onboarding-skip-inline", tr("跳过", "Skip"))
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_skip(cx))),
                )
                .child(if can_next {
                    ui::btn_primary("onboarding-next", tr("下一步 →", "Next →"))
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_next(cx)))
                        .into_any_element()
                } else {
                    next_button_inert()
                }),
        )
        .into_any_element()
}

fn profession_card(
    index: usize,
    prof: Profession,
    on: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    v_flex()
        .id(("onboarding-prof", index))
        .w(px(190.))
        .min_h(px(104.))
        .flex_shrink_0()
        .gap(px(6.))
        .p(px(13.))
        .rounded(px(12.))
        .border_1()
        .border_color(c(if on { theme::BRAND } else { theme::LINE }))
        .bg(c(if on {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(
            div()
                .size(px(28.))
                .mb(px(2.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(c(if on {
                    theme::BRAND
                } else {
                    theme::SURFACE_SOFT
                }))
                .child(ui::icon(
                    profession_icon(prof),
                    14.,
                    if on { theme::SURFACE } else { theme::INK_2 },
                )),
        )
        .child(
            ui::tb(
                prof.label(),
                12.5,
                if on { theme::BRAND_600 } else { theme::INK },
                ui::ui_semibold(),
            )
            .line_height(relative(1.3)),
        )
        .child(
            ui::t(prof.desc(), 10.5, if on { theme::INK_2 } else { theme::INK_3 })
                .line_height(relative(1.5)),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.onboarding_select_profession(prof, cx)))
        .into_any_element()
}

// -------------------------------------------------------------------------
// 第二步：按职业挑快捷内容
// -------------------------------------------------------------------------

fn picks_step(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let Some(prof) = app.onboarding.profession else {
        // 正常走不到（没选职业进不来）：给一句话兜底，别渲染空页。
        return v_flex()
            .child(ui::t(
                tr("先回到上一步选一个职业。", "Go back and pick a profession first."),
                12.,
                theme::INK_3,
            ))
            .into_any_element();
    };
    let plan = onboarding::plan(prof);
    let picks = app.onboarding.picks.clone();

    let mut column = v_flex()
        .w_full()
        .max_w(px(940.))
        .gap(px(0.))
        .child(ui::eyebrow(
            tr("第 2 步 / 共 2 步", "Step 2 of 2"),
            theme::BRAND,
        ))
        .child(
            div().mt(px(8.)).child(ui::tb(
                tr("先给你摆好这些", "Here is what we set up for you"),
                22.,
                theme::INK,
                ui::ui_semibold(),
            )),
        )
        .child(
            div().mt(px(8.)).mb(px(18.)).child(ui::t(
                crate::trf!(
                    "已按「{prof}」挑好 {count} 项 · 勾上的会直接生效",
                    "Picked {count} items for “{prof}” · whatever is on takes effect",
                    prof = tr(prof.plan_title(), prof_plan_title_en(prof)),
                    count = plan.skills.len() + plan.templates.len() + plan.tools.len(),
                ),
                12.,
                theme::INK_3,
            )),
        );

    // 技能：内置规则技能（`skill::builtin`）。
    let mut skills_grid = v_flex().w_full().flex_row().flex_wrap().gap(px(10.));
    for (index, id) in plan.skills.iter().enumerate() {
        if let Some(skill) = crate::skill::builtin(id) {
            let key = onboarding::skill_key(id);
            skills_grid = skills_grid.child(pick_card(
                ("onboarding-skill", index),
                IconName::Sparkles,
                skill.name.clone(),
                skill.desc.clone(),
                tr("内置规则", "Built-in"),
                picks.iter().any(|item| item == &key),
                key,
                cx,
            ));
        }
    }
    column = column.child(pick_section(tr("技能", "Skills"), plan.skills.len(), skills_grid));

    // 小程序：应用市场模板（`views::normal::market_templates`）。
    let templates = crate::views::normal::market_templates();
    let mut templates_grid = v_flex().w_full().flex_row().flex_wrap().gap(px(10.));
    for (slot, index) in plan.templates.iter().enumerate() {
        if let Some((name, desc, tag, icon, _prompt)) = templates.get(*index) {
            let key = onboarding::template_key(*index);
            templates_grid = templates_grid.child(pick_card(
                ("onboarding-template", slot),
                *icon,
                (*name).to_string(),
                (*desc).to_string(),
                *tag,
                picks.iter().any(|item| item == &key),
                key,
                cx,
            ));
        }
    }
    column = column.child(pick_section(
        tr("小程序", "Mini apps"),
        plan.templates.len(),
        templates_grid,
    ));

    // 工具：客户端里真实存在的开关（`core::onboarding::TOOL_SWITCHES`）。
    let mut tools_grid = v_flex().w_full().flex_row().flex_wrap().gap(px(10.));
    for (slot, key) in plan.tools.iter().enumerate() {
        if let Some(switch) = onboarding::tool_switch(key) {
            let name = pick_pair(switch.name);
            let desc = pick_pair(switch.desc);
            let pick = onboarding::tool_key(key);
            tools_grid = tools_grid.child(pick_card(
                ("onboarding-tool", slot),
                IconName::Wrench,
                name.to_string(),
                desc.to_string(),
                tr("客户端", "Client"),
                picks.iter().any(|item| item == &pick),
                pick,
                cx,
            ));
        }
    }
    column = column.child(pick_section(tr("工具", "Tools"), plan.tools.len(), tools_grid));

    column
        .child(
            ui::h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .mt(px(8.))
                .pt(px(14.))
                .border_t_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::t(
                    tr(
                        "这些之后都能在「技能」和「设置」里改",
                        "You can change all of this later in Skills and Settings",
                    ),
                    10.5,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_outline("onboarding-back", tr("← 上一步", "← Back"))
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_back(cx))),
                )
                .child(
                    ui::btn_primary("onboarding-finish", tr("完成，进入 aiapp", "Done — enter aiapp"))
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_finish(cx))),
                ),
        )
        .into_any_element()
}

/// 还不能点的「下一步」：灰底、不可点（gpui 的 Div 没有 disabled，自己画一枚）。
fn next_button_inert() -> AnyElement {
    ui::h_flex()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(8.))
        .bg(c(theme::LINE))
        .items_center()
        .opacity(0.75)
        .child(ui::tb(
            tr("下一步 →", "Next →"),
            12.,
            theme::SURFACE,
            ui::ui_semibold(),
        ))
        .into_any_element()
}

fn pick_pair(pair: (&'static str, &'static str)) -> &'static str {
    tr(pair.0, pair.1)
}

/// 职业名的英文版（`trf!` 里要按当前语言取一次名字）。
fn prof_plan_title_en(prof: Profession) -> &'static str {
    match prof {
        Profession::Developer => "Developer",
        Profession::Design => "Design",
        Profession::Creator => "Creator / content",
        Profession::Office => "Office / admin",
        Profession::Commerce => "E-commerce / sales",
        Profession::Student => "Student / research",
        Profession::Other => "Other",
    }
}

/// 一组标题 + 数量 + 三张卡片。
fn pick_section(title: &'static str, count: usize, grid: Div) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(8.))
        .mb(px(15.))
        .child(
            ui::h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::tb(title, 11.5, theme::INK, ui::ui_semibold()))
                .child(ui::pill(
                    count.to_string(),
                    theme::SURFACE_SOFT,
                    theme::INK_3,
                )),
        )
        .child(grid)
        .into_any_element()
}

/// 一张可勾选的条目卡片：勾上 = 主色边框 + 主色浅底 + 开关打开。
#[allow(clippy::too_many_arguments)]
fn pick_card(
    id: (&'static str, usize),
    icon: IconName,
    name: String,
    desc: String,
    tag: &'static str,
    on: bool,
    key: String,
    cx: &mut Context<App>,
) -> AnyElement {
    v_flex()
        .id(id)
        .w(px(294.))
        .min_h(px(92.))
        .flex_shrink_0()
        .gap(px(7.))
        .p(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(c(if on { theme::BRAND } else { theme::LINE }))
        .bg(c(if on {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(
            ui::h_flex()
                .gap(px(7.))
                .items_center()
                .min_w_0()
                .child(
                    div()
                        .size(px(22.))
                        .flex_shrink_0()
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(c(if on {
                            theme::BRAND
                        } else {
                            theme::SURFACE_SOFT
                        }))
                        .child(ui::icon(
                            icon,
                            11.,
                            if on { theme::SURFACE } else { theme::INK_2 },
                        )),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::tb(name, 12., theme::INK, ui::ui_semibold())),
                ),
        )
        .child(
            div()
                .flex_1()
                .child(ui::t(desc, 10.5, if on { theme::INK_2 } else { theme::INK_3 })
                    .line_height(relative(1.5))),
        )
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(6.))
                .items_center()
                .child(ui::pill(tag, theme::SURFACE_SOFT, theme::INK_4))
                .child(div().flex_1())
                .child(ui::switch(on)),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.onboarding_toggle_pick(&key, cx)))
        .into_any_element()
}
