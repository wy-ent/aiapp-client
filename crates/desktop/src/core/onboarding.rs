//! 初始引导：第一次打开客户端时的两步问卷。
//!
//! * 第一步：职业问卷（[`Profession`]，笼统几档就够）——记进 `prefs.profession`，
//!   用来知道用户群分布。
//! * 第二步：按职业给出的**快捷内容**（[`plan`]）：内置规则技能、应用市场模板、
//!   客户端开关。用户勾哪些就落地哪些，勾选结果记进 `prefs.onboarding_picks`。
//!
//! 这里只放「推荐什么 + 勾选怎么落地」，界面在 `views/onboarding.rs`、动作在
//! `app/onboarding.rs`。推荐的三类东西都是客户端里真实存在的条目：
//!
//! * `skill:<技能 id>` —— [`crate::skill::builtin`] 里的内置规则技能；
//! * `tpl:<序号>` —— 应用市场模板在 [`crate::views::normal::market_templates`] 里的下标；
//! * `tool:<开关名>` —— 客户端设置里的开关（见 [`TOOL_SWITCHES`]）。

use serde::{Deserialize, Serialize};

use crate::core::prefs::Prefs;

/// 勾选 key 的前缀：三类推荐内容共用一个 key 空间。
pub const SKILL_PREFIX: &str = "skill:";
pub const TEMPLATE_PREFIX: &str = "tpl:";
pub const TOOL_PREFIX: &str = "tool:";

/// 职业问卷的一档（笼统的几类，够用来挑推荐内容）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profession {
    /// 程序员 / 开发
    Developer,
    /// 设计
    Design,
    /// 自媒体 / 内容
    Creator,
    /// 办公 / 行政
    Office,
    /// 电商 / 销售
    Commerce,
    /// 学生 / 研究
    Student,
    /// 其他
    Other,
}

impl Profession {
    /// 问卷里的全部选项，按界面上的排列顺序。
    pub const ALL: [Profession; 7] = [
        Profession::Developer,
        Profession::Design,
        Profession::Creator,
        Profession::Office,
        Profession::Commerce,
        Profession::Student,
        Profession::Other,
    ];

    /// 落盘用的稳定 id（`prefs.profession` 与 `prefs.json` 里都是它）。
    pub fn id(self) -> &'static str {
        match self {
            Profession::Developer => "developer",
            Profession::Design => "design",
            Profession::Creator => "creator",
            Profession::Office => "office",
            Profession::Commerce => "commerce",
            Profession::Student => "student",
            Profession::Other => "other",
        }
    }

    /// 按 id 找回（`prefs.json` 里读出来用；认不出的 id 当作没选过）。
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|prof| prof.id() == id)
    }

    /// 卡片标题。
    pub fn label(self) -> &'static str {
        pick(match self {
            Profession::Developer => ("程序员 / 开发", "Developer"),
            Profession::Design => ("设计", "Design"),
            Profession::Creator => ("自媒体 / 内容", "Creator / content"),
            Profession::Office => ("办公 / 行政", "Office / admin"),
            Profession::Commerce => ("电商 / 销售", "E-commerce / sales"),
            Profession::Student => ("学生 / 研究", "Student / research"),
            Profession::Other => ("其他", "Other"),
        })
    }

    /// 卡片副标题：一句话说清这档人平时干什么。
    pub fn desc(self) -> &'static str {
        pick(match self {
            Profession::Developer => ("写代码、调接口、跑项目", "Code, APIs and running projects"),
            Profession::Design => ("出图、改稿、做原型", "Drafts, revisions and prototypes"),
            Profession::Creator => ("写文案、做封面、剪素材", "Copy, covers and content"),
            Profession::Office => ("报表、文档、会议纪要", "Reports, docs and minutes"),
            Profession::Commerce => ("商品、订单、客户跟进", "Products, orders and customers"),
            Profession::Student => ("查资料、写论文、做笔记", "Research, papers and notes"),
            Profession::Other => ("先随便看看，之后再挑", "Look around first"),
        })
    }

    /// 第二步里「已按「<职业>」挑好」那句话用的名字。
    pub fn plan_title(self) -> &'static str {
        self.label()
    }
}

/// 从 (中文, English) 两套文案里取当前语言的那一条。
fn pick(pair: (&'static str, &'static str)) -> &'static str {
    crate::ui::i18n::tr(pair.0, pair.1)
}

/// 一个客户端开关（「工具」那一组）：勾上 = 完成引导时把它打开。
pub struct ToolSwitch {
    /// key 名，也是 `tool:<key>` 里 `<key>` 的部分。
    pub key: &'static str,
    pub name: (&'static str, &'static str),
    pub desc: (&'static str, &'static str),
}

/// 「工具」这一组的全部条目：全部是客户端里真实存在的开关（`Prefs` 的字段）。
pub const TOOL_SWITCHES: &[ToolSwitch] = &[
    ToolSwitch {
        key: "debug_mode",
        name: ("选择元素", "Element picker"),
        desc: (
            "预览面板和顶栏出现「选择元素」，点页面元素就能发进对话",
            "Shows the element picker in the preview panel and the top bar",
        ),
    },
    ToolSwitch {
        key: "lsp_auto_start",
        name: ("语言服务自动启动", "Auto-start language servers"),
        desc: (
            "进代码页自动拉起开着的语言服务，回 AI 页停掉",
            "Starts the enabled language servers when entering the code page",
        ),
    },
    ToolSwitch {
        key: "auto_stage_ai",
        name: ("自动暂存 AI 改动", "Auto-stage AI edits"),
        desc: (
            "AI 写过的文件自动进暂存区，Git 面板里直接就能提交",
            "AI-edited files go straight into the Git staged area",
        ),
    },
    ToolSwitch {
        key: "auto_save",
        name: ("自动保存", "Auto-save"),
        desc: ("编辑器里的改动自动落盘", "Editor changes are saved automatically"),
    },
    ToolSwitch {
        key: "task_done_notification",
        name: ("任务完成通知", "Task-done notification"),
        desc: ("一个回合结束时发系统通知", "Sends a system notification when a turn ends"),
    },
    ToolSwitch {
        key: "task_done_sound",
        name: ("任务完成提示音", "Task-done sound"),
        desc: ("一个回合结束时响一声", "Plays a sound when a turn ends"),
    },
    ToolSwitch {
        key: "light_mode",
        name: ("轻量模式", "Light mode"),
        desc: (
            "不启动语言服务，也不在后台扫 Git 与文件树，省内存",
            "Skips language servers and background scans to save memory",
        ),
    },
];

/// 按 key 找一条客户端开关。
pub fn tool_switch(key: &str) -> Option<&'static ToolSwitch> {
    TOOL_SWITCHES.iter().find(|item| item.key == key)
}

/// 某一条开关现在是开着的吗（界面上那个开关的位置）。认不出的 key 当作关着。
pub fn tool_enabled(prefs: &Prefs, key: &str) -> bool {
    match key {
        "debug_mode" => prefs.debug_mode,
        "light_mode" => prefs.light_mode,
        "lsp_auto_start" => prefs.lsp_auto_start,
        "auto_stage_ai" => prefs.auto_stage_ai,
        "auto_save" => prefs.auto_save,
        "task_done_notification" => prefs.task_done_notification,
        "task_done_sound" => prefs.task_done_sound,
        _ => false,
    }
}

/// 打开一条开关；认不出的 key 什么也不做。返回是否真的改了。
pub fn set_tool_enabled(prefs: &mut Prefs, key: &str, on: bool) -> bool {
    let slot = match key {
        "debug_mode" => &mut prefs.debug_mode,
        "light_mode" => &mut prefs.light_mode,
        "lsp_auto_start" => &mut prefs.lsp_auto_start,
        "auto_stage_ai" => &mut prefs.auto_stage_ai,
        "auto_save" => &mut prefs.auto_save,
        "task_done_notification" => &mut prefs.task_done_notification,
        "task_done_sound" => &mut prefs.task_done_sound,
        _ => return false,
    };
    if *slot == on {
        return false;
    }
    *slot = on;
    true
}

/// 一个职业的第二步推荐内容。
pub struct Plan {
    /// 内置规则技能的 id（[`crate::skill::builtin`] 认得的）。
    pub skills: &'static [&'static str],
    /// 应用市场模板的下标（见 [`crate::views::normal::market_templates`]）。
    pub templates: &'static [usize],
    /// 客户端开关的 key（[`TOOL_SWITCHES`] 里的一条）。
    pub tools: &'static [&'static str],
}

/// 按职业挑出来的快捷内容。
pub fn plan(prof: Profession) -> Plan {
    match prof {
        Profession::Developer => Plan {
            skills: &["code-rules", "decompose", "perf-review"],
            templates: &[0, 3, 1],
            tools: &["debug_mode", "lsp_auto_start", "auto_stage_ai"],
        },
        Profession::Design => Plan {
            skills: &["design-draft", "design-preview", "palette"],
            templates: &[4, 3, 0],
            tools: &["debug_mode", "task_done_notification", "auto_save"],
        },
        Profession::Creator => Plan {
            skills: &["design-preview", "design-draft", "palette"],
            templates: &[4, 3, 0],
            tools: &["debug_mode", "task_done_notification", "light_mode"],
        },
        Profession::Office => Plan {
            skills: &["layout", "palette", "design-draft"],
            templates: &[5, 2, 3],
            tools: &["auto_save", "task_done_notification", "light_mode"],
        },
        Profession::Commerce => Plan {
            skills: &["layout", "design-preview", "palette"],
            templates: &[0, 1, 2],
            tools: &["task_done_notification", "auto_stage_ai", "auto_save"],
        },
        Profession::Student => Plan {
            skills: &["design-draft", "design-preview", "layout"],
            templates: &[3, 4, 2],
            tools: &["task_done_notification", "auto_save", "light_mode"],
        },
        Profession::Other => Plan {
            skills: &["design-draft", "design-preview", "code-rules"],
            templates: &[0, 4, 3],
            tools: &["debug_mode", "task_done_notification", "light_mode"],
        },
    }
}

/// 勾选 key：技能。
pub fn skill_key(id: &str) -> String {
    format!("{SKILL_PREFIX}{id}")
}

/// 勾选 key：应用市场模板。
pub fn template_key(index: usize) -> String {
    format!("{TEMPLATE_PREFIX}{index}")
}

/// 勾选 key：客户端开关。
pub fn tool_key(key: &str) -> String {
    format!("{TOOL_PREFIX}{key}")
}

/// 刚选完职业时的默认勾选：三组推荐内容全勾上（用户可以一个个取消）。
pub fn default_picks(prof: Profession) -> Vec<String> {
    let plan = plan(prof);
    let mut picks: Vec<String> = Vec::new();
    picks.extend(plan.skills.iter().map(|id| skill_key(id)));
    picks.extend(plan.templates.iter().map(|index| template_key(*index)));
    picks.extend(plan.tools.iter().map(|key| tool_key(key)));
    picks
}

/// 勾上的内置技能 id（按 picks 里的顺序）。
pub fn picked_skill_ids(picks: &[String]) -> Vec<String> {
    picks
        .iter()
        .filter_map(|key| key.strip_prefix(SKILL_PREFIX))
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// 勾上的应用市场模板下标（认不出的序号跳过）。
pub fn picked_template_indices(picks: &[String]) -> Vec<usize> {
    picks
        .iter()
        .filter_map(|key| key.strip_prefix(TEMPLATE_PREFIX))
        .filter_map(|index| index.parse::<usize>().ok())
        .collect()
}

/// 勾上的客户端开关 key。
pub fn picked_tool_keys(picks: &[String]) -> Vec<String> {
    picks
        .iter()
        .filter_map(|key| key.strip_prefix(TOOL_PREFIX))
        .filter(|key| tool_switch(key).is_some())
        .map(str::to_string)
        .collect()
}

/// 把勾上的客户端开关打开（只打开、不关闭：没勾的保持原样）。返回是否真的改了。
pub fn apply_tools(prefs: &mut Prefs, picks: &[String]) -> bool {
    let mut changed = false;
    for key in picked_tool_keys(picks) {
        changed |= set_tool_enabled(prefs, &key, true);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profession_round_trips_through_id() {
        for prof in Profession::ALL {
            assert_eq!(Profession::from_id(prof.id()), Some(prof));
            assert!(!prof.label().is_empty());
            assert!(!prof.desc().is_empty());
        }
        assert_eq!(Profession::from_id("nope"), None);
    }

    #[test]
    fn every_plan_points_at_real_items() {
        for prof in Profession::ALL {
            let plan = plan(prof);
            assert_eq!(plan.skills.len(), 3, "{:?}", prof);
            assert_eq!(plan.templates.len(), 3, "{:?}", prof);
            assert_eq!(plan.tools.len(), 3, "{:?}", prof);
            for id in plan.skills {
                assert!(
                    crate::skill::builtin(id).is_some(),
                    "内置技能里没有 {id}"
                );
            }
            for index in plan.templates {
                assert!(
                    *index < crate::views::normal::market_templates().len(),
                    "应用市场模板里没有第 {index} 个"
                );
            }
            for key in plan.tools {
                assert!(tool_switch(key).is_some(), "客户端开关里没有 {key}");
            }
        }
    }

    #[test]
    fn default_picks_cover_the_whole_plan() {
        for prof in Profession::ALL {
            let picks = default_picks(prof);
            let plan = plan(prof);
            assert_eq!(picks.len(), 9);
            assert_eq!(picked_skill_ids(&picks).len(), plan.skills.len());
            assert_eq!(picked_template_indices(&picks).len(), plan.templates.len());
            assert_eq!(picked_tool_keys(&picks).len(), plan.tools.len());
        }
    }

    #[test]
    fn apply_tools_only_turns_switches_on() {
        let mut prefs = Prefs::default();
        prefs.debug_mode = false;
        prefs.light_mode = false;
        let picks = vec![tool_key("debug_mode"), tool_key("light_mode"), "tool:nope".to_string()];
        assert!(apply_tools(&mut prefs, &picks));
        assert!(prefs.debug_mode);
        assert!(prefs.light_mode);
        // 再跑一次没有变化。
        assert!(!apply_tools(&mut prefs, &picks));
        // 没勾的开关不会被改动：`auto_stage_ai` 默认开着，这里也不该被关掉。
        let only_light = vec![tool_key("light_mode")];
        assert!(!apply_tools(&mut prefs, &only_light));
        assert!(prefs.auto_stage_ai);
    }
}
