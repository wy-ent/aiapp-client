//! 偏好设置：语言、主题、模式与各类开关。
//!
//! 这些动作只改 `App::prefs` 并落盘（`apply_pref_save`），再按需重建输入框占位符或
//! 刷新界面。

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::core::prefs::{self, CodeView, Language, ThemeMode, UiMode};
use super::shell::{open_folder, window_title};
use super::state::{Activity, App, DevTab, Modal, NormalNav, Screen, SplitWidth, ViewTransition};

/// 切换模式 / 页面时过渡遮罩的总时长（毫秒）。
pub(crate) const VIEW_TRANSITION_MS: f32 = 320.;
/// 过渡遮罩的重绘间隔（毫秒）：进度条与淡出都靠它重绘。
pub(crate) const TRANSITION_TICK_MS: u64 = 16;

/// 开发者设置里「调试」那一项的导航下标（`views::settings::render` 的 `settings_selected`）。
pub(crate) const SETTINGS_DEBUG: usize = 11;

/// SOLO / IDE 各自的图标（开关与过渡徽标共用）。
pub(crate) fn code_view_icon(view: CodeView) -> IconName {
    match view {
        CodeView::Solo => IconName::MessageSquare,
        CodeView::Ide => IconName::Code,
    }
}

impl App {
    /// 把某个分栏拖动后的宽度写回 `prefs` 并落盘。
    ///
    /// 只在宽度真的变了的时候写，避免每次松手都落一份文件。
    pub(crate) fn commit_split_width(&mut self, which: SplitWidth, cx: &mut Context<Self>) {
        let (state, index, saved) = match which {
            SplitWidth::DevSidebar => (
                self.dev_split.clone(),
                0,
                self.prefs.dev_sidebar_width,
            ),
            SplitWidth::NormalSidebar => (
                self.normal_split.clone(),
                0,
                self.prefs.normal_sidebar_width,
            ),
            SplitWidth::AiPanel => (
                self.workbench_split.clone(),
                1,
                self.prefs.ai_panel_width,
            ),
            SplitWidth::Browser => (
                self.browser_split.clone(),
                1,
                self.prefs.browser_width,
            ),
            SplitWidth::Preview => (
                self.preview_split.clone(),
                1,
                self.prefs.preview_panel_width,
            ),
        };
        let Some(width) = state.read(cx).sizes().get(index).map(|size| size.as_f32()) else {
            return;
        };
        if (width - saved).abs() <= 0.5 {
            return;
        }
        match which {
            SplitWidth::DevSidebar => self.prefs.dev_sidebar_width = width,
            SplitWidth::NormalSidebar => self.prefs.normal_sidebar_width = width,
            SplitWidth::AiPanel => self.prefs.ai_panel_width = width,
            SplitWidth::Browser => self.prefs.browser_width = width,
            SplitWidth::Preview => self.prefs.preview_panel_width = width,
        }
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.language == language {
            return;
        }
        self.prefs.language = language;
        crate::ui::i18n::set_language(language);
        // 菜单文案跟着界面语言走：下次渲染把菜单重推一次。
        self.menus_dirty = true;
        // Placeholders are baked into the input states when they are created,
        // so a language switch has to push the new strings in explicitly.
        self.refresh_placeholders(window, cx);
        let _ = prefs::save_prefs(&self.prefs);
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    /// 界面上正在显示的外观：外观菜单里鼠标停在某一行时是那一行（预览，只有点下去
    /// 才写进 `prefs`），否则是已保存的外观。
    pub(crate) fn shown_theme(&self) -> ThemeMode {
        self.theme_preview.unwrap_or(self.prefs.theme)
    }

    /// 选定并保存外观（设置页的胶囊、外观菜单里点下某一行）。
    pub(crate) fn set_theme(&mut self, theme: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        // 点下去就把预览定下来：`theme_preview` 一并清掉，别让随后的「移开即回退」
        // 又把它换回去。
        let previewed = self.theme_preview.take();
        if self.prefs.theme == theme {
            // 已保存的就是这个外观；正停在别处的预览上时要先把它换回来。
            if previewed.is_some_and(|mode| mode != theme) {
                self.show_theme(theme, window, cx);
            }
            cx.notify();
            return;
        }
        self.prefs.theme = theme;
        // 菜单「视图 → 外观」里的勾跟着换。
        self.menus_dirty = true;
        self.show_theme(theme, window, cx);
        let _ = prefs::save_prefs(&self.prefs);
    }

    /// 鼠标停到外观菜单的某一行：界面立刻按它显示（预览，不写盘）。
    pub(crate) fn preview_theme(
        &mut self,
        theme: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_preview == Some(theme) {
            return;
        }
        self.theme_preview = Some(theme);
        self.show_theme(theme, window, cx);
    }

    /// 撤掉外观预览（鼠标离开那一行 / 菜单收起）：回到已保存的外观。
    pub(crate) fn revert_theme_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.theme_preview.take() else {
            return;
        };
        let saved = self.prefs.theme;
        if preview != saved {
            self.show_theme(saved, window, cx);
        }
        cx.notify();
    }

    /// 把界面（配色 token / 组件主题 / 窗口外观）切到 `theme`，不碰 `prefs`：
    /// 保存外观与悬停预览共用这一条路径。`theme` 与当前实际生效的一致时不白刷。
    fn show_theme(&mut self, theme: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        if crate::ui::theme::choice() != theme {
            let palette = crate::ui::theme::theme();
            crate::ui::theme::set_theme(theme);
            crate::ui::theme::apply_component_theme(cx);
            // 解析缓存里的行内样式（行内代码、链接、删除线的颜色）是照当时的配色
            // 烘焙好的：生效的配色真的变了就把旧条目丢掉，别留着占内存。
            if crate::ui::theme::theme() != palette {
                crate::ui::md::clear_caches();
            }
            window.refresh();
        }
        cx.notify();
    }

    /// 顶栏右上角「外观」下拉：展开 / 收起（展开时把其它下拉一起收掉，同时只留一个）。
    pub(crate) fn theme_menu_toggle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_menu_open = !self.theme_menu_open;
        if self.theme_menu_open {
            self.run_menu_open = false;
            self.run_profile_menu_open = false;
            self.more_menu_open = false;
            self.chat_more_menu_open = false;
            self.project_menu = None;
            self.branch_menu_open = false;
        } else {
            // 收起菜单 = 放弃还没点下去的预览。
            self.revert_theme_preview(window, cx);
        }
        cx.notify();
    }

    /// 收起「外观」下拉（点菜单外部 / 选了某个外观后），没点下去的预览一并回退。
    pub(crate) fn close_theme_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_menu_open {
            self.theme_menu_open = false;
            self.revert_theme_preview(window, cx);
            cx.notify();
        }
    }

    /// 系统在浅色 / 深色之间切换（窗口外观回调）。返回配色有没有真的变，变了调用方
    /// 要重绘窗口。
    ///
    /// 只有外观选「跟随系统」时才跟着变：明确选了浅色 / 深色 / 深蓝色时窗口外观是
    /// 被钉住的，系统切换不该影响界面（而且钉外观本身也会触发这个回调，忽略它才不会
    /// 来回打转）。
    pub(crate) fn follow_system_appearance(&mut self, cx: &mut Context<Self>) -> bool {
        //「当前选定的外观」= 界面正在显示的那个（可能还停在外观菜单的悬停预览上）。
        if !crate::ui::theme::choice().follows_system() {
            return false;
        }
        if !crate::ui::theme::apply_component_theme(cx) {
            return false;
        }
        // 生效配色在浅色 / 深色之间换了，同样丢掉照旧配色烘焙的行内样式缓存。
        crate::ui::md::clear_caches();
        cx.notify();
        true
    }

    pub(crate) fn set_mode(&mut self, mode: UiMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.mode == mode && self.screen != Screen::ModeSelect {
            self.modal = Modal::None;
            cx.notify();
            return;
        }
        self.prefs.mode = mode;
        let _ = prefs::save_prefs(&self.prefs);
        self.modal = Modal::None;
        self.more_menu_open = false;
        self.branch_menu_open = false;
        self.dev_notice = None;
        self.normal_notice = None;
        match mode {
            UiMode::Normal | UiMode::Team => {
                self.screen = Screen::Normal;
                self.normal_nav = NormalNav::Generate;
                self.close_preview_state(cx);
                if mode.forces_team_collab() {
                    // Team mode only pays off once a member is enabled: point at
                    // the project's AI team tab right away when none is.
                    let roster_empty = self
                        .chat
                        .active_conversation
                        .as_deref()
                        .map(|id| self.team_roster(id).is_empty())
                        .unwrap_or(true);
                    if roster_empty {
                        self.normal_notice = Some(crate::ui::i18n::tr(
                            "AI 团队模式已开启，但当前项目还没有启用团队成员：请到「AI 团队」勾选成员，否则请求会由主 agent 单独完成。",
                            "AI team mode is on but no team member is enabled for this project: pick members under AI team, otherwise the lead agent handles requests alone.",
                        ).to_string());
                    }
                }
                self.start_view_transition(
                    IconName::Sparkles,
                    "AI",
                    crate::ui::i18n::tr("我的应用 · AI 团队 · 应用市场", "My apps · AI team · Marketplace"),
                    cx,
                );
            }
            UiMode::Developer => {
                self.screen = Screen::Developer;
                self.dev_tab = DevTab::Workbench;
                // 进代码页回到对话：SOLO 是聊天列表 + 对话，IDE 是右侧对话列。
                self.activity = Activity::Chat;
                let view = self.prefs.code_view;
                self.start_view_transition(
                    code_view_icon(view),
                    crate::trf!("CODE · {}", "CODE · {}", view.label()),
                    view.tagline(),
                    cx,
                );
                self.refresh_workspace(window, cx);
            }
        }
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    /// 代码页左上角的 SOLO / IDE 开关：只换代码页的内部布局，工作区与对话不动。
    pub(crate) fn set_code_view(&mut self, view: CodeView, _window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.code_view == view {
            return;
        }
        self.prefs.code_view = view;
        let _ = prefs::save_prefs(&self.prefs);
        self.dev_tab = DevTab::Workbench;
        self.activity = match view {
            CodeView::Solo => Activity::Chat,
            CodeView::Ide => Activity::Code,
        };
        self.branch_menu_open = false;
        self.dev_notice = None;
        self.start_view_transition(code_view_icon(view), view.label(), view.tagline(), cx);
        // 切换视图只换布局，不碰工作区与对话：整份工作区刷新会跑 git、重载编辑器
        // 里没改过的标签页，还会把这一轮的改动摘重新写回回复 —— 正在输出的那条回复
        // 会被这些副作用打断。IDE 侧栏要的文件树只做一次纯目录重扫（`refresh_tree`）。
        if view == CodeView::Ide {
            self.refresh_tree();
        }
        cx.notify();
    }

    /// 当前页面右上角跳转按钮之间的切换（AI 页右上「CODE↗」/ 代码页右上「AI↗」）。
    pub(crate) fn open_code_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Developer, window, cx);
    }

    pub(crate) fn go_ai_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Normal, window, cx);
    }

    /// 种下一次过渡遮罩（居中模式徽标卡），并确保重绘 ticker 在跑。
    pub(crate) fn start_view_transition(
        &mut self,
        icon: IconName,
        title: impl Into<String>,
        detail: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        // 有对话正在跑：不盖过渡遮罩。那张徽标铺满整个窗口，会挡在正在输出的回复
        // 前面，看着就像对话被切断了；开关与布局照旧立刻换过去。
        if self.has_running_chat_turn() {
            self.view_transition = None;
            return;
        }
        self.view_transition = Some(ViewTransition {
            icon,
            title: title.into(),
            detail: detail.into(),
            started: Instant::now(),
        });
        self.ensure_transition_ticker(cx);
    }

    /// 过渡遮罩的重绘 ticker：每 [`TRANSITION_TICK_MS`] 重绘一次，直到遮罩
    /// 播完（[`VIEW_TRANSITION_MS`]）自己停掉 —— 和 spinner 的写法一样。
    pub(crate) fn ensure_transition_ticker(&mut self, cx: &mut Context<Self>) {
        if self.transition_ticking || self.view_transition.is_none() {
            return;
        }
        self.transition_ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TRANSITION_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.view_transition.is_some() {
                            cx.notify();
                            true
                        } else {
                            this.transition_ticking = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// 过渡遮罩演到了哪一步（0..=1）；播完就把遮罩清掉，返回 `None`。
    pub(crate) fn view_transition_progress(&mut self, cx: &mut Context<Self>) -> Option<f32> {
        let started = self.view_transition.as_ref()?.started;
        let elapsed = started.elapsed().as_secs_f32() * 1000.;
        let progress = elapsed / VIEW_TRANSITION_MS;
        if progress >= 1. {
            self.view_transition = None;
            cx.notify();
            return None;
        }
        Some(progress.max(0.))
    }

    pub(crate) fn toggle_check_secrets(&mut self, cx: &mut Context<Self>) {
        self.prefs.check_secrets = !self.prefs.check_secrets;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn toggle_pull_rebase(&mut self, cx: &mut Context<Self>) {
        self.prefs.pull_rebase = !self.prefs.pull_rebase;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 「改动自动暂存」：开 = AI 每轮改完的文件、编辑器保存的文件都 `git add` 进暂存区
    /// （本地与远程工作区都生效）。
    pub(crate) fn toggle_auto_stage_ai(&mut self, cx: &mut Context<Self>) {
        self.prefs.auto_stage_ai = !self.prefs.auto_stage_ai;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn toggle_auto_save(&mut self, cx: &mut Context<Self>) {
        self.prefs.auto_save = !self.prefs.auto_save;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn toggle_show_indent(&mut self, cx: &mut Context<Self>) {
        self.prefs.show_indent = !self.prefs.show_indent;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 设置 → 「进入 IDE 时自动启动语言服务」。
    ///
    /// 关掉时正在跑的服务不打断：把它们记成「这次手动要求过」（`manual`），本会话继续
    /// 跑，下次进 IDE 才不自动起。打开时立刻对齐目标——该起的就起。
    pub(crate) fn toggle_lsp_auto_start(&mut self, cx: &mut Context<Self>) {
        self.prefs.lsp_auto_start = !self.prefs.lsp_auto_start;
        let _ = prefs::save_prefs(&self.prefs);
        if !self.prefs.lsp_auto_start {
            for runtime in &mut self.lsp.servers {
                if runtime.has_process() || runtime.phase.is_live() {
                    runtime.manual = true;
                }
            }
        }
        self.lsp_refresh(cx);
        cx.notify();
    }

    /// 设置 → 「轻量模式」：不启动语言服务，并暂停 Git / 文件树的后台自动刷新与可运行
    /// 目标的自动扫描（都改成手动刷新）。
    ///
    /// 打开时语言服务立刻全停（`lsp_refresh` 会把工作区目标清空）；关掉时补一次工作区
    /// 刷新，把暂停期间的文件树 / Git 状态补回来。
    pub(crate) fn toggle_light_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.light_mode = !self.prefs.light_mode;
        let _ = prefs::save_prefs(&self.prefs);
        let light = self.prefs.light_mode;
        self.lsp_refresh(cx);
        if !light {
            self.refresh_workspace(window, cx);
        }
        cx.notify();
    }

    /// 设置 → 「调试模式」：开启后预览面板工具栏与界面顶栏都显示「选择元素」按钮，
    /// 点一下即可把选中的元素发给对话。与构建类型无关，正式版里打开它按钮也会出现。
    ///
    /// 关掉时顺手把正在进行的界面拾取停掉：那层高亮得收掉，按钮也跟着消失了。
    /// 预览面板里的 Web 拾取由 [`Self::sync_preview_debug_mode`] 一并退出。
    pub(crate) fn toggle_debug_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.debug_mode = !self.prefs.debug_mode;
        let _ = prefs::save_prefs(&self.prefs);
        if !self.prefs.debug_mode && window.is_inspector_picking(cx) {
            window.toggle_inspector(cx);
        }
        self.sync_preview_debug_mode(cx);
        cx.notify();
    }

    /// 任务完成提醒：提示音开关。
    pub(crate) fn toggle_task_done_sound(&mut self, cx: &mut Context<Self>) {
        self.prefs.task_done_sound = !self.prefs.task_done_sound;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 任务完成提醒：系统通知开关。
    pub(crate) fn toggle_task_done_notification(&mut self, cx: &mut Context<Self>) {
        self.prefs.task_done_notification = !self.prefs.task_done_notification;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 设置页的「试听」：按当前开关立刻发一条示例提醒（提示音 + 通知）。
    pub(crate) fn preview_task_alert(&mut self, cx: &mut Context<Self>) {
        crate::core::notify::preview(
            self.prefs.task_done_sound,
            self.prefs.task_done_notification,
        );
        crate::core::notify::bounce_dock_icon();
        cx.notify();
    }

    pub(crate) fn step_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.prefs.code_font_size = (self.prefs.code_font_size + delta).clamp(10., 22.);
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 设置页的「对话字号」步进器：一次 1px，钳在可选区间内，立刻生效并写回
    /// prefs.json（对话正文下一帧就按新字号重排）。
    pub(crate) fn step_chat_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.prefs.chat_font_size =
            prefs::clamp_chat_font_size(self.prefs.chat_font_size_clamped() + delta);
        crate::ui::set_chat_font_size(self.prefs.chat_font_size);
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn step_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.prefs.terminal_line_height =
            ((self.prefs.terminal_line_height + delta) * 10.).round() / 10.;
        self.prefs.terminal_line_height = self.prefs.terminal_line_height.clamp(1.0, 2.2);
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn cycle_shell(&mut self, cx: &mut Context<Self>) {
        const SHELLS: [&str; 4] = ["跟随系统", "zsh", "bash", "fish"];
        let index = SHELLS
            .iter()
            .position(|s| *s == self.prefs.shell)
            .unwrap_or(0);
        self.prefs.shell = SHELLS[(index + 1) % SHELLS.len()].to_string();
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// 调整一个限流参数（`kind`：0 并发上限 / 1 最小间隔毫秒 / 2 默认冷却秒），
    /// 立刻同步到进程级请求闸门并写回 `prefs.json`。
    pub(crate) fn step_rate_limit(&mut self, kind: u8, delta: i64, cx: &mut Context<Self>) {
        use crate::model::rate_limit as rl;
        match kind {
            0 => {
                let next = self.prefs.rate_limit_max_concurrency as i64 + delta;
                self.prefs.rate_limit_max_concurrency =
                    next.clamp(*rl::CONCURRENCY_RANGE.start() as i64, *rl::CONCURRENCY_RANGE.end() as i64)
                        as usize;
            }
            1 => {
                let next = self.prefs.rate_limit_min_gap_ms as i64 + delta;
                self.prefs.rate_limit_min_gap_ms = next.clamp(0, rl::MIN_GAP_MS_MAX as i64) as u64;
            }
            _ => {
                let next = self.prefs.rate_limit_cooldown_secs as i64 + delta;
                self.prefs.rate_limit_cooldown_secs =
                    next.clamp(*rl::COOLDOWN_RANGE.start() as i64, *rl::COOLDOWN_RANGE.end() as i64)
                        as u64;
            }
        }
        rl::configure(self.prefs.rate_limit_config());
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub(crate) fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        let dir = prefs::config_dir().join("logs");
        let _ = std::fs::create_dir_all(&dir);
        open_folder(&dir);
        self.normal_notice = Some(crate::trf!("已打开日志文件夹：{}", "Opened logs folder: {}", dir.display()));
        cx.notify();
    }
}
