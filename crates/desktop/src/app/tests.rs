//! `app` 的单元测试：回合时间线、重试退避、请求上下文拼装、远程路径与团队开关。

use super::LiveOutput;
use crate::chat::{AgentRound, ToolKind, ToolTrace};

#[test]
fn artifacts_scan_is_recursive_so_repository_sub_folders_stay_reachable() {
    use super::scan_artifacts_dir;

    let dir = std::env::temp_dir().join(format!(
        "aiapp-artifacts-scan-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("aiapp-client")).unwrap();
    std::fs::write(dir.join("root.html"), "<html>").unwrap();
    std::fs::write(dir.join("aiapp-client").join("draft-v1.html"), "<html>").unwrap();
    std::fs::write(dir.join("aiapp-client").join("draft-v1.md"), "# draft").unwrap();
    // Hidden entries and folders beyond the scan depth are not listed.
    std::fs::write(dir.join(".hidden.html"), "<html>").unwrap();
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    std::fs::write(dir.join("a/b/c/too-deep.html"), "<html>").unwrap();

    let (entries, error) = scan_artifacts_dir(&dir);
    assert!(error.is_none());
    let rels: Vec<&str> = entries
        .iter()
        .filter(|(_, is_dir)| !is_dir)
        .map(|(rel, _)| rel.as_str())
        .collect();
    assert!(rels.contains(&"root.html"));
    assert!(rels.contains(&"aiapp-client/draft-v1.html"));
    assert!(rels.contains(&"aiapp-client/draft-v1.md"));
    assert!(!rels.contains(&".hidden.html"));
    assert!(!rels.iter().any(|rel| rel.contains("too-deep")));
    // Folders keep their own row so the tree reads top-down.
    assert!(entries
        .iter()
        .any(|(rel, is_dir)| *is_dir && rel == "aiapp-client"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_chat_without_a_project_gets_native_tools_but_no_project_level_tools() {
    use super::no_project_tool_whitelist;
    use crate::chat::{ChatMode, PermissionMode};

    let tools = no_project_tool_whitelist(PermissionMode::AutoEdit, ChatMode::Edit);
    // 没有项目归属的对话（临时文件夹，或者连文件夹都没选、用对话自己的临时目录）
    // 照样能干活：读写文件、跑命令（联网也走它）都给。
    assert!(tools.iter().any(|name| name == "read_file"));
    assert!(tools.iter().any(|name| name == "write_file"));
    assert!(tools.iter().any(|name| name == "run_command"));
    // 问答类工具还在。
    assert!(tools.iter().any(|name| name == crate::agent::CONFIRMATION_TOOL));
    // 三个落在项目上的工具拿掉：没有项目，结果用户无处可看。
    assert!(!tools
        .iter()
        .any(|name| name == crate::agent::items::ITEMS_TOOL));
    assert!(!tools
        .iter()
        .any(|name| name == crate::agent::capture::CAPTURE_TOOL));
    // 员工记忆也一样：没有项目就没有 AI 团队，记不到任何人名下。
    assert!(!tools
        .iter()
        .any(|name| name == crate::agent::capture::EMPLOYEE_MEMORY_TOOL));
    // 问答模式（只读）下命令工具照旧不给 —— 权限判断没被放开。
    let readonly = no_project_tool_whitelist(PermissionMode::AutoEdit, ChatMode::Ask);
    assert!(!readonly.iter().any(|name| name == "run_command"));
}

#[test]
fn a_chat_without_a_workspace_gets_its_own_scratch_directory() {
    use crate::core::prefs::{conversation_scratch_dir, scratch_root};

    let first = conversation_scratch_dir("conv-aaa");
    let second = conversation_scratch_dir("conv-bbb");
    // 一条对话一个自己的目录，落在 ~/.aiapp/scratch 下面，互不干扰。
    assert!(first.starts_with(scratch_root()));
    assert_ne!(first, second);
    // 同一个对话 id 每次算出同一个目录（重启后文件还在）。
    assert_eq!(first, conversation_scratch_dir("conv-aaa"));
}

#[test]
fn a_temp_chat_keeps_its_drafts_in_its_own_artifacts_folder() {
    use crate::core::prefs::{conversation_scratch_dir, project_artifacts_dir};
    use crate::preview::drafts::draft_dir;
    use crate::workspace::target::WorkspaceTarget;

    // 没绑定项目的对话（连文件夹都没选）：工作目录是它自己的临时目录，产物目录
    // 跟着它走 —— 与任何项目的产物目录分开，稿子写在那儿，预览面板也去那儿找。
    let scratch = conversation_scratch_dir("conv-aaa");
    let target = WorkspaceTarget::local(scratch.clone());
    let dir = draft_dir(&target).expect("scratch target has a local artifacts folder");
    assert_eq!(dir, project_artifacts_dir(&target.project_key()));
    assert!(dir.starts_with(crate::core::prefs::artifacts_root()));
    let project_dir = project_artifacts_dir(&crate::chat::canonical_key(std::path::Path::new(
        "/tmp/some-project",
    )));
    assert_ne!(dir, project_dir);
}

#[test]
fn ai_team_mode_forces_team_collaboration_on() {
    use super::team_collab_effective;
    use crate::core::prefs::UiMode;

    // AI team mode: the whole team runs whatever the chat picked.
    assert!(team_collab_effective(UiMode::Team, 0));
    assert!(team_collab_effective(UiMode::Team, 2));
    // Normal / developer only run the members the chat named (1 or 2 of them).
    assert!(!team_collab_effective(UiMode::Normal, 0));
    assert!(team_collab_effective(UiMode::Normal, 1));
    assert!(team_collab_effective(UiMode::Normal, 2));
    assert!(!team_collab_effective(UiMode::Developer, 0));
    assert!(team_collab_effective(UiMode::Developer, 1));
}

#[test]
fn into_rounds_keeps_earlier_text_and_hands_trailing_text_to_the_message() {
    let live = LiveOutput {
        rounds: std::sync::Arc::new(vec![AgentRound {
            reasoning: "先读文件".into(),
            content: "我先看看渲染逻辑。".into(),
            tools: vec![ToolTrace::new("read_file", "src/app.js")
                .with_kind(ToolKind::Read)
                .with_target("src/app.js")],
            confirmation: None,
        }]),
        current_reasoning: "再确认排序".into(),
        current_traces: vec![ToolTrace::new("run_command", "cargo test")
            .with_kind(ToolKind::Command)
            .with_target("cargo test")],
        current_content: "已经改好，接下来跑测试。".into(),
    };
    assert_eq!(live.current_text(), "已经改好，接下来跑测试。");

    let rounds = live.into_rounds();
    assert_eq!(rounds.len(), 2);
    // Earlier round keeps the text it streamed before its tool calls.
    assert_eq!(rounds[0].content, "我先看看渲染逻辑。");
    assert_eq!(rounds[0].tools.len(), 1);
    assert_eq!(rounds[1].reasoning, "再确认排序");
    assert_eq!(rounds[1].tools.len(), 1);
    // Trailing text is the message body, so the round does not repeat it.
    assert!(rounds[1].content.is_empty());
}

#[test]
fn live_timeline_records_mid_turn_mode_switch_and_plan() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;
    use crate::chat::{ChatMode, PlanStep, PlanStepStatus};

    let mut turn = LiveTurn::default();
    assert!(turn.mode.is_none());
    apply_live_progress(
        &mut turn,
        &Progress::ModeChanged {
            mode: ChatMode::Plan,
        },
    );
    assert_eq!(turn.mode, Some(ChatMode::Plan));
    assert!(turn.status.contains("规划") || turn.status.contains("Plan"));

    let steps = vec![PlanStep {
        title: "改代码".into(),
        status: PlanStepStatus::Pending,
    }];
    apply_live_progress(
        &mut turn,
        &Progress::PlanUpdated {
            steps: steps.clone(),
        },
    );
    assert_eq!(turn.plan.as_deref(), Some(steps.as_slice()));
}

/// 设计稿固定规则：稿子写出来只在状态行报一句，不自动打开预览 —— 对话不能被切走，
/// 用户自己点对话里的入口才打开。
#[test]
fn live_timeline_reports_the_design_draft_without_taking_over_the_screen() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let mut turn = LiveTurn::default();
    apply_live_progress(
        &mut turn,
        &Progress::DraftPublished {
            name: "导出面板-v1.html".into(),
        },
    );
    // 状态行说清楚稿子出了，且不提「正在打开预览」。
    assert!(turn.status.contains("导出面板-v1.html"));
    assert!(!turn.status.contains("正在为你打开预览"));
}

#[test]
fn live_timeline_keeps_pre_tool_text_above_the_running_tool() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let mut turn = LiveTurn::default();
    apply_live_progress(&mut turn, &Progress::CallingModel { round: 1, model: "deepseek-chat".into() });
    apply_live_progress(
        &mut turn,
        &Progress::ReasoningDelta {
            text: "先读一下渲染代码".into(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::ContentDelta {
            text: "我先看看渲染逻辑。".into(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "read_file".into(),
            detail: "src/app.js".into(),
            category: None,
        },
    );
    // Text streamed before the tool call is closed into its own segment so
    // it renders above the tool card, never under a running tool.
    assert_eq!(turn.output.rounds.len(), 1);
    assert_eq!(turn.output.rounds[0].content, "我先看看渲染逻辑。");
    assert_eq!(turn.output.rounds[0].reasoning, "先读一下渲染代码");
    assert!(turn.output.rounds[0].tools.is_empty());
    assert!(turn.output.current_content.is_empty());
    assert!(turn.output.current_reasoning.is_empty());
    assert_eq!(turn.output.current_traces.len(), 1);

    // Streamed command output fills the running tool only.
    apply_live_progress(
        &mut turn,
        &Progress::ToolOutput {
            text: "fn render() {}\n".into(),
        },
    );
    assert!(turn.output.current_content.is_empty());
    assert_eq!(turn.output.rounds.len(), 1);
    assert!(turn.output.current_traces[0].preview.contains("fn render"));

    // A second tool of the same round adds no empty segment.
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "read_file".into(),
            detail: "src/chat.rs".into(),
            category: None,
        },
    );
    assert_eq!(turn.output.rounds.len(), 1);
    assert_eq!(turn.output.current_traces.len(), 2);

    // The next model round streams its answer below the tools.
    apply_live_progress(&mut turn, &Progress::CallingModel { round: 2, model: "deepseek-chat".into() });
    apply_live_progress(
        &mut turn,
        &Progress::ContentDelta {
            text: "已经改好。".into(),
        },
    );
    assert_eq!(turn.output.rounds.len(), 2);
    assert!(turn.output.rounds[1].content.is_empty());
    assert_eq!(turn.output.rounds[1].tools.len(), 2);
    let rounds = super::unwrap_live(turn.output).into_rounds();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[0].content, "我先看看渲染逻辑。");
    assert_eq!(rounds[1].tools.len(), 2);
}

/// 员工 / 群聊里的状态行必须带发言人的名字：`Progress::Speaking` 声明之后，
/// 「正在调用模型（第 N 轮）…」「正在执行 …」都挂在这位员工名下（前缀只加一次，
/// 心跳沿用带前缀的文案），换人时名字与头像跟着换；普通对话没声明过发言人，文案
/// 保持原样。
#[test]
fn status_line_carries_the_employee_that_is_speaking() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let speaker = "前端工程师 · 前端实现";
    let other = "产品经理 · 需求分析";
    let calling = |round: usize| Progress::CallingModel {
        round,
        model: "deepseek-chat".into(),
    };

    // 普通对话（没有 Speaking）：状态行还是原来那句，不带任何前缀。
    let mut plain = LiveTurn::default();
    apply_live_progress(&mut plain, &calling(18));
    assert!(plain.speaker.is_none() && plain.speaker_id.is_none());
    let plain_status = plain.status.clone();
    assert!(!plain_status.starts_with(speaker));

    let mut turn = LiveTurn::default();
    // detail 为空 = 正在思考：宣言之后这一轮就有发言人了。
    apply_live_progress(
        &mut turn,
        &Progress::Speaking {
            id: "fe".into(),
            name: speaker.into(),
            detail: String::new(),
        },
    );
    assert_eq!(turn.speaker.as_deref(), Some(speaker));
    assert_eq!(turn.speaker_id.as_deref(), Some("fe"));
    assert!(turn.status.starts_with(speaker), "{:?}", turn.status);
    let thinking = turn.status.clone();

    // 带 detail 是「正在发言（…）」，与「正在思考」区别得开。
    apply_live_progress(
        &mut turn,
        &Progress::Speaking {
            id: "fe".into(),
            name: speaker.into(),
            detail: "看需求".into(),
        },
    );
    assert_ne!(turn.status, thinking);
    assert!(turn.status.starts_with(speaker), "{:?}", turn.status);

    // 之后每一句进度都带这位员工的名字。
    apply_live_progress(&mut turn, &calling(18));
    assert_eq!(turn.status, format!("{speaker} {plain_status}"));

    // 工具进度与心跳都带着前缀，且前缀只加一次。
    let tool = Progress::RunningTool {
        name: "run_command".into(),
        detail: "cargo test".into(),
        category: Some("编译验证".into()),
    };
    apply_live_progress(&mut turn, &tool);
    let mut probe = LiveTurn::default();
    apply_live_progress(&mut probe, &tool);
    assert_eq!(turn.status, format!("{speaker} {}", probe.status));
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 42,
            silent_secs: 0,
            waiting: false,
        },
    );
    assert_eq!(turn.status.matches(speaker).count(), 1, "{:?}", turn.status);
    assert!(turn.status.starts_with(&format!("{speaker} {}", probe.status)));

    // 换人（群聊里成员说完，组长接手）：名字与 id 一起换。
    apply_live_progress(
        &mut turn,
        &Progress::Speaking {
            id: "pm".into(),
            name: other.into(),
            detail: String::new(),
        },
    );
    assert_eq!(turn.speaker_id.as_deref(), Some("pm"));
    apply_live_progress(&mut turn, &calling(2));
    let mut probe = LiveTurn::default();
    apply_live_progress(&mut probe, &calling(2));
    assert_eq!(turn.status, format!("{other} {}", probe.status));

    // 快照把发言人带给界面（状态行的头像跟着它）。
    let snapshot = super::snapshot_live(&turn);
    assert_eq!(snapshot.speaker_id.as_deref(), Some("pm"));
}

/// 状态行要说清楚当前用的是哪个模型：「正在调用模型（第 18 轮 · deepseek-chat）…」，
/// 员工发言时模型名跟着挂在发言人名下，不被前缀吃掉；模型名未知时才退回只报轮次。
#[test]
fn calling_model_status_names_the_model_in_use() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let mut turn = LiveTurn::default();
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 18,
            model: "deepseek-chat".into(),
        },
    );
    assert_eq!(turn.status, "正在调用模型（第 18 轮 · deepseek-chat）…");

    // 带发言人时名字与模型名都在同一句状态行里。
    apply_live_progress(
        &mut turn,
        &Progress::Speaking {
            id: "fe".into(),
            name: "前端工程师 · 前端实现".into(),
            detail: String::new(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 2,
            model: "gpt-5-codex".into(),
        },
    );
    assert_eq!(
        turn.status,
        "前端工程师 · 前端实现 正在调用模型（第 2 轮 · gpt-5-codex）…"
    );

    // 模型名未知（空串 / 只有空白）：回到原来那句，只报轮次。
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 3,
            model: "  ".into(),
        },
    );
    assert_eq!(turn.status, "前端工程师 · 前端实现 正在调用模型（第 3 轮）…");
}

/// 状态行不重复署同一位：协作成员的卡片状态本身已经点了名（「正在执行 前端工程师
/// · 前端实现：…」），组长接手后同一句话不再前缀一遍；没有发言人时原样返回。
#[test]
fn status_line_does_not_repeat_the_speaker_name() {
    use super::with_speaker;

    let speaker = "前端工程师 · 前端实现";
    let calling = "正在调用模型（第 18 轮 · deepseek-chat）…".to_string();
    assert_eq!(
        with_speaker(Some(speaker), calling.clone()),
        format!("{speaker} {calling}")
    );
    // 文案里已经点了这位的名：不再加前缀。
    let member_status = "正在执行 前端工程师 · 前端实现：把列表页改成卡片视图…".to_string();
    assert_eq!(with_speaker(Some(speaker), member_status.clone()), member_status);
    // 没声明过发言人（这一轮没有协作）：文案保持原样。
    assert_eq!(with_speaker(None, calling.clone()), calling);
    assert_eq!(with_speaker(Some(""), calling.clone()), calling);
}

/// 开局发言人：单聊是那位员工，群聊是组长（用户 @ 到谁就由谁落地执行）；有虚拟
/// AI 协作的对话（AI 团队模式、拉群协作）是这一轮协作成员里的组长，与群聊同一套
/// 点名规则；这一轮没有协作成员的普通对话没有固定发言人。员工被删掉 / 存着旧 id
/// 时照样解析得出姓名与角色。
#[test]
fn opening_speaker_follows_the_conversation_kind() {
    use crate::app::team::opening_speaker;
    use crate::chat::{ChatMode, Conversation, PermissionMode, TeamChatKind};

    let roster = crate::chat::default_roster();
    // `turn_roster` 是这一轮实际参与协作的员工（`App::team_roster_for_turn`）：
    // 普通对话 / 开发者模式没点名时是空的，点名了就是那几位，AI 团队模式是全员。
    let collab = |ids: &[&str]| -> Vec<crate::agent::team::Teammate> {
        ids.iter()
            .filter_map(|id| {
                crate::chat::resolve_member(&roster, id)
                    .map(|member| crate::app::team::teammate_of(&member))
            })
            .collect()
    };
    let conv = |kind: TeamChatKind, messages: Vec<crate::chat::AiMessage>| {
        let mut conv = Conversation::new(
            "conv",
            "标题",
            PermissionMode::Ask,
            ChatMode::Edit,
            messages,
            0,
        );
        conv.kind = kind;
        conv
    };

    // 普通对话（这一轮没有协作成员）：主 agent 干活，没有固定发言人。
    assert!(opening_speaker(&conv(TeamChatKind::Agent, Vec::new()), &roster, &[]).is_none());

    // 单聊：那位员工。
    let direct = conv(
        TeamChatKind::Direct {
            member: "fe".into(),
        },
        Vec::new(),
    );
    let speaker = opening_speaker(&direct, &roster, &[]).expect("direct chat has a speaker");
    assert_eq!(speaker.id, "fe");
    assert!(speaker.label().contains("前端工程师"), "{}", speaker.label());

    // 群聊：组长（群里排第一位的成员）。
    let group = conv(
        TeamChatKind::Group {
            members: vec!["pm".into(), "fe".into()],
        },
        vec![crate::chat::AiMessage::user("给客户列表加个导出按钮")],
    );
    let speaker = opening_speaker(&group, &roster, &[]).expect("group chat has a lead");
    assert_eq!(speaker.id, "pm");

    // 群里 @ 了谁，就由谁落地执行。
    let mut group = group;
    group.messages.push(crate::chat::AiMessage::user("@前端工程师 你来改"));
    let speaker = opening_speaker(&group, &roster, &[]).expect("mentioned member leads");
    assert_eq!(speaker.id, "fe");

    // 拉群协作（普通 / 开发者模式里点名了员工）：协作成员里的组长，排第一位的
    // 那位；执行阶段的状态行同样带它的头像与名字。
    let collab_chat = conv(
        TeamChatKind::Agent,
        vec![crate::chat::AiMessage::user("把列表页改成卡片视图")],
    );
    let speaker = opening_speaker(&collab_chat, &roster, &collab(&["fe", "qa"]))
        .expect("collab chat has a lead");
    assert_eq!(speaker.id, "fe");
    assert!(speaker.label().contains("前端工程师"), "{}", speaker.label());

    // 点名了谁就由谁执行，与群聊同一套规则。
    let mut collab_chat = collab_chat;
    collab_chat
        .messages
        .push(crate::chat::AiMessage::user("@测试工程师 你来验证"));
    let speaker = opening_speaker(&collab_chat, &roster, &collab(&["fe", "qa"]))
        .expect("mentioned member leads");
    assert_eq!(speaker.id, "qa");

    // AI 团队模式：这一轮是全员协作，组长是名单里排第一位的那位。
    let team = collab(&["pm", "ux", "fe"]);
    let speaker = opening_speaker(&collab_chat, &roster, &team).expect("team mode has a lead");
    assert_eq!(speaker.id, "pm");

    // 员工被删掉（名单为空）也解析得出名字：内置名单兜底，状态行不会变成无名进度。
    let direct = conv(
        TeamChatKind::Direct {
            member: "fe".into(),
        },
        Vec::new(),
    );
    let speaker = opening_speaker(&direct, &[], &[]).expect("builtin fallback");
    assert_eq!(speaker.id, "fe");
    assert!(speaker.label().contains("前端工程师"), "{}", speaker.label());
}

/// A running command that stays quiet keeps updating the status line: first
/// the command itself, then how long it has been running and how long it
/// has been silent, so a slow build never looks frozen.
#[test]
fn running_command_status_carries_the_command_and_heartbeat() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let mut turn = LiveTurn::default();
    apply_live_progress(&mut turn, &Progress::CallingModel { round: 1, model: "deepseek-chat".into() });
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "run_command".into(),
            detail: "cargo build --offline".into(),
            category: None,
        },
    );
    assert!(turn.status.contains("run_command"), "status: {}", turn.status);
    assert!(
        turn.status.contains("cargo build --offline"),
        "status: {}",
        turn.status
    );
    assert!(!turn.status.contains("已运行"), "status: {}", turn.status);

    // First beat: the command is still printing, so only the running time is
    // appended — no silence warning yet.
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 2,
            silent_secs: 0,
            waiting: false,
        },
    );
    assert!(turn.status.contains("已运行 2s"), "status: {}", turn.status);
    assert!(!turn.status.contains("无新输出"), "status: {}", turn.status);

    // Quiet for a long while: the silent time is reported as well.
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 74,
            silent_secs: 65,
            waiting: false,
        },
    );
    assert!(turn.status.contains("已运行 1m14s"), "status: {}", turn.status);
    assert!(
        turn.status.contains("1m05s 无新输出"),
        "status: {}",
        turn.status
    );
    assert!(
        turn.status.contains("cargo build --offline"),
        "status: {}",
        turn.status
    );

    // The tool finished: a late heartbeat must not extend that status.
    apply_live_progress(
        &mut turn,
        &Progress::ToolDone {
            trace: crate::chat::ToolTrace::new("run_command", "cargo build --offline"),
        },
    );
    assert!(!turn.status.contains("已运行"), "status: {}", turn.status);
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 75,
            silent_secs: 66,
            waiting: false,
        },
    );
    assert!(!turn.status.contains("无新输出"), "status: {}", turn.status);
}

#[test]
fn elapsed_times_read_compactly() {
    use super::format_elapsed_secs;
    assert_eq!(format_elapsed_secs(0), "0s");
    assert_eq!(format_elapsed_secs(42), "42s");
    assert_eq!(format_elapsed_secs(60), "1m00s");
    assert_eq!(format_elapsed_secs(74), "1m14s");
    assert_eq!(format_elapsed_secs(3600), "1h00m");
    assert_eq!(format_elapsed_secs(3725), "1h02m");
}

/// 编译 / 测试类命令的状态行写死成分类：用户要一眼看出「正在执行-编译验证」，
/// 而不是「正在执行 run_command：整条 shell 流水线」；等另一个对话放开构建锁
/// 时换成「待其他对话释放后验证」，只报已等待多久，不再说「无新输出」。
#[test]
fn verification_command_status_names_its_category_and_the_wait() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;

    let mut turn = LiveTurn::default();
    apply_live_progress(&mut turn, &Progress::CallingModel { round: 1, model: "deepseek-chat".into() });
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "run_command".into(),
            detail: "cargo build --offline".into(),
            category: Some(crate::agent::command_tools::verification_category()),
        },
    );
    assert_eq!(
        turn.status,
        "正在执行-编译验证：cargo build --offline…",
        "status: {}",
        turn.status
    );

    // 自己在跑：只追加已运行时间 / 静默时间，不提「等待」。
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 91,
            silent_secs: 91,
            waiting: false,
        },
    );
    assert_eq!(
        turn.status,
        "正在执行-编译验证：cargo build --offline…（已运行 1m31s，1m31s 无新输出）",
        "status: {}",
        turn.status
    );

    // 卡在等项目闸门（或 cargo 自己打印 `Blocking waiting for file lock`）：
    // 这条命令根本没在跑，得说清是「等其他对话」而不是「无新输出」。
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 12,
            silent_secs: 12,
            waiting: true,
        },
    );
    assert_eq!(
        turn.status,
        "待其他对话释放后验证：cargo build --offline…（已等待 12s）",
        "status: {}",
        turn.status
    );
    assert!(!turn.status.contains("无新输出"), "status: {}", turn.status);

    // 别的工具没有分类：状态行保持原样，不会自称「编译验证」。
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "read_file".into(),
            detail: "src/app/turn.rs".into(),
            category: None,
        },
    );
    assert_eq!(turn.status, "正在执行 read_file：src/app/turn.rs…");
    // 别的工具没有「等待」文案：即使来了等待心跳也不会凭空说出
    // 「待其他对话释放后验证」，只把底文原样带上。
    apply_live_progress(
        &mut turn,
        &Progress::ToolHeartbeat {
            elapsed_secs: 5,
            silent_secs: 5,
            waiting: true,
        },
    );
    assert_eq!(
        turn.status,
        "正在执行 read_file：src/app/turn.rs…（已等待 5s）",
        "status: {}",
        turn.status
    );
}

/// 状态行的分类与等待文案只由命令本身决定（写死），不依赖模型怎么叫工具名。
#[test]
fn running_tool_status_keeps_the_wait_variant_only_for_verification() {
    use super::{heartbeat_status, running_tool_status};

    let verify = running_tool_status("run_command", "cargo test", Some("编译验证"));
    assert_eq!(verify.base, "正在执行-编译验证：cargo test…");
    assert_eq!(verify.waiting, "待其他对话释放后验证：cargo test…");
    assert_eq!(
        heartbeat_status(&verify.base, &verify.waiting, 8, 8, true),
        "待其他对话释放后验证：cargo test…（已等待 8s）"
    );

    let plain = running_tool_status("run_command", "git status", None);
    assert_eq!(plain.base, "正在执行 run_command：git status…");
    assert!(plain.waiting.is_empty(), "waiting: {}", plain.waiting);
    // 没有等待文案时退回原文案，不会把 base 弄丢。
    assert_eq!(
        heartbeat_status(&plain.base, &plain.waiting, 3, 3, true),
        "正在执行 run_command：git status…（已等待 3s）"
    );
}

#[test]
fn model_error_text_is_recognised_for_the_retry_button() {
    assert!(super::is_model_error_text(
        "调用模型失败：HTTP 401：Authentication Fails, Your api key: ****750e is invalid"
    ));
    assert!(super::is_model_error_text(
        "Model request failed: HTTP 401: invalid api key"
    ));
    // A reply that failed mid-continuation keeps the error as its last line.
    assert!(super::is_model_error_text(
        "已经改好文件。\n\n调用模型失败：HTTP 500：upstream error"
    ));
    // Normal replies and the "no model configured" notice stay untouched.
    assert!(!super::is_model_error_text("已经完成修改。"));
    assert!(!super::is_model_error_text(
        "尚未配置可用的大模型 API（设置 → 大模型 API）。"
    ));
    assert!(!super::is_model_error_text(""));
}

#[test]
fn joins_and_walks_remote_browse_paths() {
    assert_eq!(super::join_remote_path("/home/dev", "src"), "/home/dev/src");
    assert_eq!(super::join_remote_path("/home/dev/", "src"), "/home/dev/src");
    assert_eq!(super::join_remote_path("~", "proj"), "~/proj");
    assert_eq!(super::remote_parent_path("/home/dev/src"), "/home/dev");
    assert_eq!(super::remote_parent_path("/home"), "/");
    assert_eq!(super::remote_parent_path("/"), "/");
    assert_eq!(super::remote_parent_path("~"), "~");
}

#[test]
fn parses_remote_project_keys_back_into_host_and_dir() {
    // Absolute remote directories survive the `ssh://host/dir` round trip.
    assert_eq!(
        super::parse_remote_project_key("ssh://dev-box/home/dev/app"),
        Some(("dev-box".to_string(), "/home/dev/app".to_string()))
    );
    assert_eq!(
        super::parse_remote_project_key("ssh://dev-box/srv"),
        Some(("dev-box".to_string(), "/srv".to_string()))
    );
    // Home-relative directories are ambiguous in a key and need the store.
    assert_eq!(super::parse_remote_project_key("ssh://dev-box/~/app"), None);
    // Not a remote key at all.
    assert_eq!(super::parse_remote_project_key("/home/dev/app"), None);
    assert_eq!(super::parse_remote_project_key("ssh://"), None);
}

#[test]
fn remote_sub_project_keys_round_trip_through_host_and_dir() {
    // 绝对目录：key 里少了前导 `/`，拆回来时补上（`RemoteProjectRef.dir` 要它）。
    let absolute = super::remote_subproject_key("dev-box", "/home/dev/ws", "aiapp-client");
    assert_eq!(absolute, "ssh://dev-box/home/dev/ws/aiapp-client");
    assert_eq!(
        super::split_remote_project_key(&absolute),
        Some(("dev-box".to_string(), "/home/dev/ws/aiapp-client".to_string()))
    );
    // `~` 目录原样保留：`parse_remote_project_key` 不认它，但子项目得能拆回来。
    let home = super::remote_subproject_key("dev-box", "~/ws", "aiapp-lib");
    assert_eq!(home, "ssh://dev-box/~/ws/aiapp-lib");
    assert_eq!(
        super::split_remote_project_key(&home),
        Some(("dev-box".to_string(), "~/ws/aiapp-lib".to_string()))
    );
    assert_eq!(super::parse_remote_project_key(&home), None);
    // 子项目 key 就是切到这个子项目时用的项目 key。
    assert_eq!(crate::chat::remote_host_of(&absolute), Some("dev-box"));
    // 总目录末尾多打的斜杠不会拼出双斜杠。
    assert_eq!(
        super::remote_subproject_key("dev-box", "/home/dev/ws/", "client"),
        "ssh://dev-box/home/dev/ws/client"
    );
    assert_eq!(super::split_remote_project_key("ssh://dev-box/"), None);
}

#[test]
fn remote_browser_rows_keep_dotfiles_and_drop_nested_entries() {
    let entry = |name: &str, is_dir: bool, depth: usize| crate::remote::ssh::RemoteEntry {
        path: name.to_string(),
        name: name.to_string(),
        is_dir,
        depth,
    };
    let rows = super::browse_items_from_entries(vec![
        entry("README.md", false, 0),
        entry("src", true, 0),
        entry("main.rs", false, 1),
        entry(".bashrc", false, 0),
        entry(".ssh", true, 0),
    ]);
    let names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
    // Directories come first, and dotfiles are listed instead of being
    // silently dropped (which made a dotfile-only home dir look empty).
    assert_eq!(names, vec![".ssh", "src", ".bashrc", "README.md"]);
}

#[test]
fn composer_draft_stays_with_its_own_conversation() {
    use super::swap_composer_draft;
    use std::collections::HashMap;

    let mut drafts: HashMap<String, String> = HashMap::new();
    let mut owner = Some("conv-a".to_string());

    // Typing in chat A, then opening chat B: B starts empty, A keeps its text.
    let shown = swap_composer_draft(
        &mut drafts,
        &mut owner,
        Some("conv-b".to_string()),
        "给表格加导出按钮",
    );
    assert_eq!(shown, "");
    assert_eq!(owner.as_deref(), Some("conv-b"));
    assert_eq!(
        drafts.get("conv-a").map(String::as_str),
        Some("给表格加导出按钮")
    );

    // Typing in B, then going back to A: A's draft comes back, B's is kept.
    let shown = swap_composer_draft(
        &mut drafts,
        &mut owner,
        Some("conv-a".to_string()),
        "另一条需求",
    );
    assert_eq!(shown, "给表格加导出按钮");
    assert_eq!(drafts.get("conv-b").map(String::as_str), Some("另一条需求"));

    // A chat that was never typed in opens with an empty composer.
    let shown = swap_composer_draft(
        &mut drafts,
        &mut owner,
        Some("conv-c".to_string()),
        "给表格加导出按钮",
    );
    assert_eq!(shown, "");
    assert!(!drafts.contains_key("conv-c"));

    // Whitespace-only text leaves no draft behind.
    let shown = swap_composer_draft(
        &mut drafts,
        &mut owner,
        Some("conv-a".to_string()),
        "  \n ",
    );
    assert_eq!(shown, "给表格加导出按钮");
    assert!(!drafts.contains_key("conv-c"));

    // Staying in the same chat changes nothing.
    let shown = swap_composer_draft(
        &mut drafts,
        &mut owner,
        Some("conv-a".to_string()),
        "改到一半",
    );
    assert_eq!(shown, "改到一半");
    assert_eq!(drafts.get("conv-a").map(String::as_str), Some("给表格加导出按钮"));
}

#[test]
fn switching_chats_folds_expanded_project_groups() {
    use super::folded_expanded_groups;
    use std::collections::HashSet;

    let mut expanded: HashSet<String> = HashSet::new();
    expanded.insert("/w/a".to_string());

    // Switching to another chat inside the preview collapses the expanded group.
    folded_expanded_groups(&mut expanded, true, "/w/a", false);
    assert!(expanded.is_empty());

    // The same chat re-opened keeps the sidebar as it is.
    expanded.insert("/w/a".to_string());
    folded_expanded_groups(&mut expanded, false, "/w/a", false);
    assert!(expanded.contains("/w/a"));

    // Newly selected chat past the preview limit: its group stays expanded so
    // the selected row is still on screen, any other group folds back.
    expanded.insert("/w/b".to_string());
    folded_expanded_groups(&mut expanded, true, "/w/b", true);
    assert_eq!(
        expanded.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["/w/b"]
    );
}

#[test]
fn restored_draft_puts_the_caret_at_the_end() {
    use super::draft_caret_position;
    use gpui_kit::component::input::Position;

    // Nothing to place a caret after in an empty draft.
    assert_eq!(draft_caret_position(""), None);
    // Single line: caret after the last character.
    assert_eq!(draft_caret_position("加导出按钮"), Some(Position::new(0, 5)));
    // Multi-line: last line, column counted in characters (not bytes), so
    // CJK and multi-byte text land at the real end of the text.
    assert_eq!(
        draft_caret_position("第一行\n第二行 ok"),
        Some(Position::new(1, 6))
    );
    // A trailing newline means an empty last line.
    assert_eq!(draft_caret_position("abc\n"), Some(Position::new(1, 0)));
}

#[test]
fn caret_index_counts_characters_not_bytes() {
    use super::caret_char_index;

    // 纯 ASCII：字节偏移与字符下标一致。
    assert_eq!(caret_char_index(0, "abc"), 0);
    assert_eq!(caret_char_index(2, "abc"), 2);
    // 中文按字符算：`帮我@src` 里 `@` 是第 3 个字符，光标在末尾是 6。
    assert_eq!(caret_char_index("帮我@src".len(), "帮我@src"), 6);
    assert_eq!(caret_char_index("帮我".len(), "帮我@src"), 2);
    // 越界、落在多字节字符中间时退到最近的字符边界，不 panic。
    assert_eq!(caret_char_index(99, "帮我"), 2);
    assert_eq!(caret_char_index(1, "帮"), 0);
}

#[test]
fn caret_position_lands_in_the_middle_of_a_line() {
    use super::caret_position_at;
    use gpui_kit::component::input::Position;

    // 句中：`帮我把@sr` 一共 6 个字符，光标停在 `@` 后面敲出来的查询串末尾。
    assert_eq!(caret_position_at("帮我把@sr", 6), Position::new(0, 6));
    assert_eq!(caret_position_at("帮我把@sr", 4), Position::new(0, 4));
    // 文本末尾与 `draft_caret_position` 一致。
    assert_eq!(caret_position_at("加导出按钮", 5), Position::new(0, 5));
    // 跨行按行 / 列算。
    assert_eq!(caret_position_at("第一行\n第二行", 5), Position::new(1, 1));
    assert_eq!(caret_position_at("abc\n", 4), Position::new(1, 0));
}

#[test]
fn confirmation_continuation_merges_only_into_the_last_message() {
    use super::continuation_target_index;
    use crate::chat::{AiMessage, Role};

    // Picking an offered option records the answer on the card itself and
    // keeps the turn inside the same reply.
    let messages = vec![AiMessage::user("改一下首页"), AiMessage::ai("要改哪个页面？")];
    assert_eq!(continuation_target_index(&messages, 1), Some(1));

    // A custom "其他" answer appends a user message after the card, so the
    // continuation must become a new reply below that answer instead of
    // merging into the earlier reply (which would leave the answer at the
    // very bottom of the timeline).
    let messages = vec![
        AiMessage::user("改一下首页"),
        AiMessage::ai("要改哪个页面？"),
        AiMessage::user("其他：只改顶部导航栏"),
    ];
    assert_eq!(continuation_target_index(&messages, 1), None);
    assert_eq!(messages[2].role, Role::User);
    assert_eq!(continuation_target_index(&messages, 2), Some(2));
}

#[test]
fn executing_chats_are_the_responding_ones_plus_auto_retries() {
    use super::{executing_chat_ids, retry_counting_down, RetryState};
    use std::collections::{HashMap, HashSet};

    let retry_state = |seconds_left: Option<u32>| RetryState {
        message_index: 0,
        auto_attempts: 0,
        seconds_left,
        max_attempts: super::AUTO_RETRY_MAX,
        timer_id: 0,
    };
    let responding: HashSet<String> = ["conv-live".to_string()].into_iter().collect();
    let retry: HashMap<String, RetryState> = [
        // Automatic retry still counting down: the chat keeps spinning.
        ("conv-retrying".to_string(), retry_state(Some(3))),
        // Automatic retries exhausted: only the manual "重试" button is
        // offered, nothing is running and nothing spins.
        ("conv-failed".to_string(), retry_state(None)),
    ]
    .into_iter()
    .collect();

    assert_eq!(
        executing_chat_ids(&responding, &retry),
        vec!["conv-live".to_string(), "conv-retrying".to_string()]
    );
    assert!(retry_counting_down(&retry_state(Some(1))));
    assert!(!retry_counting_down(&retry_state(None)));
}

#[test]
fn retry_delay_backs_off_and_honours_retry_after() {
    use super::{
        retry_delay_secs, AUTO_RETRY_DELAY_CAP_SECS, AUTO_RETRY_DELAY_SECS,
        AUTO_RETRY_RATE_LIMIT_CAP_SECS,
    };

    // 普通错误：5s 起步的指数退避（每次翻倍）+ 0–2s 抖动，封顶 60s。
    for (attempt, expected_base) in [(0u32, 5u32), (1, 10), (2, 20), (3, 40), (4, 60), (9, 60)] {
        let delay = retry_delay_secs(attempt, "HTTP 500：boom");
        assert!(
            (expected_base..=expected_base + 2.min(AUTO_RETRY_DELAY_CAP_SECS - expected_base))
                .contains(&delay),
            "attempt {attempt} -> {delay}s"
        );
    }
    // 限流：分钟级窗口，至少等够服务端给的 Retry-After，且封顶 120s。
    let err = "HTTP 429：Rate limit reached（Retry-After: 45s）";
    let delay = retry_delay_secs(0, err);
    assert!((45..=AUTO_RETRY_RATE_LIMIT_CAP_SECS).contains(&delay), "{delay}s");
    let huge = "HTTP 429：Too Many Requests（Retry-After: 900s）";
    assert_eq!(retry_delay_secs(0, huge), AUTO_RETRY_RATE_LIMIT_CAP_SECS);
}

#[test]
fn running_titles_follow_the_order_of_the_chat_list() {
    use super::titles_in_chat_list_order;
    use crate::chat::{ChatMode, ChatStore, PermissionMode};

    let mut store = ChatStore::default();
    let first = store.ensure_project("/tmp/one", "one", 1);
    let second = store.ensure_project("/tmp/two", "two", 2);
    let new_chat = |store: &mut ChatStore, project, title: &str, now: u64| {
        store.create_conversation(
            project,
            title,
            PermissionMode::Ask,
            ChatMode::Edit,
            Vec::new(),
            now,
        )
    };
    let a = new_chat(&mut store, first, "第一个对话", 10);
    let b = new_chat(&mut store, second, "第二个对话", 20);
    let c = new_chat(&mut store, first, "第三个对话", 30);

    // Ids arrive scrambled (a HashSet has no order); the dialog lists them
    // in project order, then conversation order inside each project.
    let ids = vec![b.clone(), a.clone(), c.clone()];
    assert_eq!(
        titles_in_chat_list_order(&store, &ids),
        vec!["第一个对话", "第三个对话", "第二个对话"]
    );

    // An id whose conversation was just deleted is simply skipped.
    assert!(titles_in_chat_list_order(&store, &["conv-gone".to_string()]).is_empty());
}

#[test]
fn long_conversations_keep_their_full_history_in_the_request() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    // A conversation far beyond the model window must still produce every
    // message: the request builder no longer drops history (that was the
    // bug that wiped the context — and collapsed the context stats to ~0 —
    // the moment a conversation first went over the budget). Compaction
    // with a summary handles the window instead.
    let mut conv = Conversation::new(
        "conv-long",
        "长对话",
        PermissionMode::Ask,
        ChatMode::Edit,
        Vec::new(),
        0,
    );
    for index in 0..40 {
        conv.messages.push(AiMessage::user_request(&format!(
            "第 {index} 条需求：{}",
            "很长的描述".repeat(400)
        )));
        conv.messages.push(AiMessage::ai("收到，我来处理。".repeat(200)));
    }
    let messages = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None);
    assert_eq!(messages.len(), conv.messages.len() + 1);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
}

#[test]
fn context_estimate_key_tracks_every_input_of_the_estimate() {
    use super::context_estimate_key;
    use crate::chat::{
        AiMessage, ChatMode, Conversation, PermissionMode, PlanStep, PlanStepStatus,
    };

    let conv = Conversation::new(
        "conv-key",
        "标题",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("你好"), AiMessage::ai("你好，需要我做什么？")],
        1,
    );
    let base = context_estimate_key(&conv, "/tmp/ws", "", None);

    // Same inputs: the memo hits.
    assert_eq!(base, context_estimate_key(&conv, "/tmp/ws", "", None));

    // New message.
    let mut more = conv.clone();
    more.messages.push(AiMessage::ai("补充一句"));
    assert_ne!(base, context_estimate_key(&more, "/tmp/ws", "", None));

    // Edited message text (same length, so only hashing the text catches it).
    let mut edited = conv.clone();
    edited.messages[0].text = "您好".into();
    assert_ne!(base, context_estimate_key(&edited, "/tmp/ws", "", None));

    // Mode / permission change the tool definitions and the system prompt.
    let mut plan_mode = conv.clone();
    plan_mode.mode = ChatMode::Plan;
    assert_ne!(base, context_estimate_key(&plan_mode, "/tmp/ws", "", None));
    let mut read_only = conv.clone();
    read_only.permission = PermissionMode::ReadOnly;
    assert_ne!(base, context_estimate_key(&read_only, "/tmp/ws", "", None));

    // Plan progress is part of the system prompt.
    let mut planned = conv.clone();
    planned.set_plan(
        None,
        vec![PlanStep {
            title: "第一步".into(),
            status: PlanStepStatus::Pending,
        }],
        None,
    );
    assert_ne!(base, context_estimate_key(&planned, "/tmp/ws", "", None));

    // Workspace root and project memory.
    assert_ne!(base, context_estimate_key(&conv, "/tmp/other", "", None));
    assert_ne!(base, context_estimate_key(&conv, "/tmp/ws", "\n记忆", None));
}

#[test]
fn plan_step_titles_follow_the_user_language() {
    use super::{build_agent_messages, text_is_chinese};
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    assert!(text_is_chinese("把客户列表加一个导出按钮"));
    assert!(!text_is_chinese("add an export button"));
    assert!(!text_is_chinese("src/app.rs"));

    let conversation = |text: &str| {
        let mut conv = Conversation::new(
            "conv-lang",
            "语言",
            PermissionMode::AutoEdit,
            ChatMode::Plan,
            Vec::new(),
            0,
        );
        conv.messages.push(AiMessage::user(text));
        conv
    };
    let system_of = |conv: &Conversation| -> String {
        build_agent_messages(conv, &[], "/tmp/ws", "", None, None)[0]["content"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // A Chinese user gets an explicit Simplified Chinese instruction, so
    // the plan rendered above the composer is not in English.
    let zh = system_of(&conversation("给客户列表加导出按钮"));
    assert!(zh.contains("the user writes in Chinese"));
    assert!(zh.contains("plan step title"));
    assert!(zh.contains("Simplified Chinese"));

    // An English user keeps the neutral "same language as the user" rule.
    let en = system_of(&conversation("add an export button to the customer list"));
    assert!(en.contains("plan step title"));
    assert!(en.contains("in the same language as the user's latest message"));
    assert!(!en.contains("the user writes in Chinese"));
}

#[test]
fn a_stopped_request_is_continued_with_the_next_message() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    let conversation = |first: &str, stopped: &str, next: &str| {
        Conversation::new(
            "conv-stop",
            "标题",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![
                AiMessage::user_request(first),
                AiMessage::ai_interrupted(stopped),
                AiMessage::user_request(next),
            ],
            0,
        )
    };
    let user_turn = |conv: &Conversation| -> String {
        let messages = build_agent_messages(conv, &[], "/tmp/ws", "", None, None);
        // system + a single user turn: the stopped reply is not an answer,
        // so both requests reach the model together.
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "user");
        messages[1]["content"].as_str().unwrap().to_string()
    };

    // Stopped before anything streamed: the placeholder does not count as
    // a reply and the next message carries both requests.
    let mut conv = conversation(
        "把客户列表加上导出按钮",
        "已停止生成。",
        "顺便把单元测试跑一遍",
    );
    let content = user_turn(&conv);
    assert!(content.contains("把客户列表加上导出按钮"));
    assert!(content.contains("顺便把单元测试跑一遍"));
    assert!(content.contains("上一条请求的执行被停止"));
    assert!(!content.contains("已停止生成。"));
    assert!(content.find("导出按钮").unwrap() < content.find("单元测试").unwrap());

    // The same holds for a reply that was cut off mid-sentence.
    let partial = conversation("重构导出逻辑", "我已经改了 a.rs，接下来", "测试也要跑");
    let content = user_turn(&partial);
    assert!(content.contains("重构导出逻辑"));
    assert!(content.contains("测试也要跑"));
    assert!(!content.contains("我已经改了 a.rs"));

    // English users get the English note.
    let english = conversation("add an export button", "Generation stopped.", "and run the tests");
    assert!(user_turn(&english).contains("previous request was interrupted"));

    // Once a real reply lands, the turns stay apart and nothing is merged.
    conv.messages.push(AiMessage::ai("两件事都做完了。"));
    conv.messages.push(AiMessage::user_request("再补一个空态提示"));
    let messages = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None);
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[3]["role"], "user");
    assert_eq!(messages[3]["content"], "再补一个空态提示");
    // The stopped request is answered now; only the fresh request that was
    // just appended is still pending.
    assert_eq!(
        conv.pending_user_requests(),
        vec![conv.messages.len() - 1]
    );
}

#[test]
fn a_message_that_only_carries_attachments_still_reaches_the_model() {
    use super::{build_agent_messages, build_agent_messages_with_agent_vision};
    use crate::chat::{
        AiMessage, Attachment, AttachmentKind, ChatMode, Conversation, PermissionMode,
    };

    let image = Attachment {
        id: "att-1".to_string(),
        name: "shot.png".to_string(),
        size: 2048,
        kind: AttachmentKind::Image,
        path: "att-1/shot.png".to_string(),
        remote_path: None,
    };
    let log = Attachment {
        id: "att-2".to_string(),
        name: "err.log".to_string(),
        size: 20,
        kind: AttachmentKind::File,
        path: "att-2/err.log".to_string(),
        remote_path: None,
    };
    let mut message = AiMessage::user_request("");
    message.attachments = vec![image, log];
    let conv = Conversation::new(
        "conv-attachments",
        "标题",
        PermissionMode::Ask,
        ChatMode::Edit,
        vec![message],
        0,
    );

    // 只有附件、正文空着的一条也不能被当成空消息跳过：附件清单进了这条消息的正文。
    let messages = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None);
    assert_eq!(messages.len(), 2);
    let content = messages[1]["content"].as_str().unwrap();
    assert!(content.contains("[附件]"), "{content}");
    assert!(content.contains("- 图片：shot.png"), "{content}");
    assert!(content.contains("- 文件：err.log"), "{content}");

    // 模型不支持视觉 / 图片文件不在了：正文保持纯文本（图片不按 data URL 发出去）。
    let plain =
        build_agent_messages_with_agent_vision(&conv, &[], "/tmp/ws", "", None, None, None, true);
    assert!(plain[1]["content"].is_string());
    assert_eq!(crate::chat::message_content_text(&plain[1]), content);
}

#[test]
fn design_draft_rule_is_built_in_and_names_the_project_artifacts_folder() {
    use super::{build_agent_messages, design_draft_rule};
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    // 固定规则在系统提示里，且把当前项目的产物目录路径写清楚，模型不用猜 slug。
    let conv = Conversation::new(
        "conv-draft",
        "设计稿",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("做一个新的导出面板")],
        0,
    );
    let system = build_agent_messages(&conv, &[], "/tmp/ws", "", Some("/tmp/artifacts/proj-1234"), None)[0]
        ["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("Design drafts (fixed rule)"));
    assert!(system.contains("/tmp/artifacts/proj-1234"));
    assert!(system.contains("do not write or edit any implementation code in the same turn"));
    // 出稿后要弹确认弹窗：单独调用 request_confirmation，选项固定三个。
    assert!(system.contains("request_confirmation (alone"));
    assert!(system.contains("「开始实现」「确认需求」「不实现」"));
    // 稿子是写死示例数据的 UI 界面稿（明暗两套），不是需求稿；md 需求稿由模型自己判断。
    assert!(system.contains("UI mock"));
    assert!(system.contains("hardcoded"));
    assert!(system.contains("light and dark"));
    assert!(system.contains("is your own call"));

    // 文件名的 `<功能>` 段写死为用户的语言：这条对话的用户写中文，提示里就要求中文文件名。
    assert!(system.contains("The draft file name must be in the user's language"));
    assert!(system.contains("导出面板-v1.html"), "{system}");
    assert!(!system.contains("export-panel-v1.html"), "{system}");

    // 远程工作区没有本地产物目录：规则照样在，只是不给具体路径。
    let rule = design_draft_rule(None, true);
    assert!(rule.contains("~/.aiapp/artifacts/"));
    assert!(!rule.contains("/tmp/artifacts"));
    // 中文用户要中文文件名（只有 -vN 与 .html 保持 ASCII），不许自选英文 slug。
    assert!(rule.contains("never an English slug"), "{rule}");
    assert!(rule.contains("导出面板-v1.html"), "{rule}");

    // 英文用户走另一支：文件名用英文，不再要求中文名。
    let en = design_draft_rule(None, false);
    assert!(en.contains("for this user that is English"), "{en}");
    assert!(en.contains("export-panel-v1.html"), "{en}");
    assert!(!en.contains("导出面板"), "{en}");

    // 远程工作区：产物在工作区里面（要改的那个仓库下 `.aiapp/artifacts/`），提示里给
    // 相对工作区根的路径，示例命令也在工作区根里跑 —— 稿子留在工作区里，文件树看得见、
    // 预览服务能直接渲染，不用往本机镜像。
    let remote = design_draft_rule(Some(".aiapp/artifacts"), true);
    assert!(remote.contains("on the remote host"), "{remote}");
    assert!(remote.contains("inside the workspace"), "{remote}");
    assert!(remote.contains("`.aiapp/artifacts/<feature>-v1.html`"), "{remote}");
    assert!(
        remote.contains("`<repo>/.aiapp/artifacts/<feature>-v1.html`"),
        "{remote}"
    );
    assert!(
        remote.contains("mkdir -p '.aiapp/artifacts' && cat > '.aiapp/artifacts/<feature>-v1.html'"),
        "{remote}"
    );
    // 稿子在工作区里，不是「唯一允许写到工作区外的目录」那一套。
    assert!(!remote.contains("$HOME"), "{remote}");
    assert!(!remote.contains("outside the workspace"), "{remote}");
}

#[test]
fn design_draft_file_name_follows_the_conversation_language() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    // 中文提问 → 系统提示要求中文文件名。
    let zh = Conversation::new(
        "conv-draft-zh",
        "设计稿",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("做一个导出面板")],
        0,
    );
    let system = build_agent_messages(&zh, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("导出面板-v1.html"), "{system}");
    assert!(!system.contains("export-panel-v1.html"), "{system}");

    // 英文提问 → 同一套规则改成英文文件名。
    let en = Conversation::new(
        "conv-draft-en",
        "draft",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("build a new export panel")],
        0,
    );
    let system = build_agent_messages(&en, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("export-panel-v1.html"), "{system}");
    assert!(!system.contains("导出面板-v1.html"), "{system}");
}

#[test]
fn project_capture_rule_is_in_the_system_prompt() {
    use super::{build_agent_messages, project_capture_rule};
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    let conv = Conversation::new(
        "conv-capture",
        "能力沉淀",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("遇到这种情况不要直接 uni.request")],
        0,
    );
    // 项目沉淀下来的规则 / 记忆（由 Project::prompt_context 拼好传进来）就在系统提示里。
    let project_context = "\nProject rules (hard constraints established in this project — follow them, do not argue):\n- 不要在页面里直接 uni.request\n";
    let system = build_agent_messages(&conv, &[], "/tmp/ws", project_context, None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("Project capability capture (fixed rule)"));
    assert!(system.contains("remember_project_capability"));
    // 三类去向都点到了名。
    for needle in ["skill", "rule", "memory"] {
        assert!(system.contains(needle), "capture rule should mention {needle}");
    }
    assert!(system.contains("confidence: \"high\""));
    assert!(system.contains("never claim", ) || system.contains("Never claim"));
    assert!(system.contains("- 不要在页面里直接 uni.request"));
    // 规则文本本身：写清高置信度自动落盘、低置信度等用户确认。
    let rule = project_capture_rule();
    assert!(rule.contains("saved immediately with an undo button"));
    assert!(rule.contains("wait for the user to confirm"));
    assert!(rule.contains("secrets are never captured"));
}

#[test]
fn capability_skills_and_connectors_go_into_the_system_prompt() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, Capability, ChatMode, Conversation, PermissionMode};

    let mut conv = Conversation::new(
        "conv-capability",
        "创意设计",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("给我出一版导出面板的设计稿")],
        0,
    );
    conv.set_capability(Capability::Design);
    let system = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("Capability: 创意设计"), "{system}");
    assert!(system.contains("ONLY produces design drafts"));
    // 能力只捆技能：技能逐个写进提示。
    assert!(system.contains("Skills enabled on this chat"));
    assert!(system.contains("设计稿产出"), "{system}");
    // 连接器只放外部服务，且能力不捆连接器：没手动挂上就一个都不写进提示。
    assert!(!system.contains("Connectors attached to this chat"), "{system}");

    // 挂上一个外部服务（飞书）：连上、挂上之后才写进提示。
    conv.toggle_connector("feishu");
    let system = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("Connectors attached to this chat"), "{system}");
    assert!(system.contains("飞书"), "{system}");

    // 普通能力不加能力约束，技能捆绑照样在。
    let mut plain = conv.clone();
    plain.set_capability(Capability::Plain);
    let system = build_agent_messages(&plain, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!system.contains("Capability: 创意设计"));
    assert!(system.contains("Capability: 普通"));
    // 换能力不动连接器：飞书还挂着；工作区文件那类旧连接器不会再出现在提示里。
    assert!(system.contains("飞书"), "{system}");
    assert!(!system.contains("工作区文件"), "{system}");
}

#[test]
fn mentioned_paths_are_handed_to_the_model_with_the_message() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    let conv = Conversation::new(
        "conv-mention",
        "改样式",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![
            AiMessage::user("把 @src/app/chat.rs 的样式修一下"),
            AiMessage::ai("看过了，改哪儿？"),
        ],
        0,
    );
    // 提及跟着那条用户消息走，不塞进系统提示。
    let messages = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None);
    let system = messages[0]["content"].as_str().unwrap();
    assert!(!system.contains("src/app/chat.rs"));
    let user = messages[1]["content"].as_str().unwrap();
    assert!(user.contains("Paths the user mentioned with @"));
    assert!(user.contains("src/app/chat.rs"));

    // 没提及的消息一个字都不多。
    let plain = Conversation::new(
        "conv-no-mention",
        "改样式",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("把样式修一下")],
        0,
    );
    let messages = build_agent_messages(&plain, &[], "/tmp/ws", "", None, None);
    assert_eq!(messages[1]["content"].as_str().unwrap(), "把样式修一下");
}

#[test]
fn skill_references_ride_along_with_the_user_message() {
    use super::build_agent_messages;
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    let conv = Conversation::new(
        "conv-skill-ref",
        "按规则改",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![
            AiMessage::user("按 /代码规则 把这段逻辑理一下"),
            AiMessage::ai("好，先看规则。"),
        ],
        0,
    );
    let messages = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None);
    // 技能引用和 `@` 提及一样附在那条用户消息末尾，不进系统提示。
    let system = messages[0]["content"].as_str().unwrap();
    assert!(!system.contains("Skills the user referenced with /"));
    let user = messages[1]["content"].as_str().unwrap();
    assert!(user.contains("Skills the user referenced with /"));
    assert!(user.contains("代码规则") || user.contains("Code rules"));

    // 一条都没引用的消息一个字都不多；解析不到的技能也不加段。
    let plain = Conversation::new(
        "conv-skill-ref-none",
        "普通",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("看一下这段逻辑")],
        0,
    );
    let messages = build_agent_messages(&plain, &[], "/tmp/ws", "", None, None);
    assert_eq!(
        messages[1]["content"].as_str().unwrap(),
        "看一下这段逻辑"
    );
}

#[test]
fn the_context_estimate_refreshes_when_capability_or_mentions_change() {
    use super::context_estimate_key;
    use crate::chat::{AiMessage, Capability, ChatMode, Conversation, PermissionMode};

    let conv = Conversation::new(
        "conv-key-capability",
        "标题",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("看看 @src/app/")],
        1,
    );
    let base = context_estimate_key(&conv, "/tmp/ws", "", None);

    let mut design = conv.clone();
    design.set_capability(Capability::Design);
    assert_ne!(base, context_estimate_key(&design, "/tmp/ws", "", None));

    // 同一能力下摘掉一项技能也改了系统提示。
    let mut fewer_skills = design.clone();
    fewer_skills.toggle_skill("palette");
    assert_ne!(
        context_estimate_key(&design, "/tmp/ws", "", None),
        context_estimate_key(&fewer_skills, "/tmp/ws", "", None)
    );

    // 提及变了（同样的消息文本，只是提到别的路径）。
    let mut other_mention = conv.clone();
    other_mention.messages[0].mentions = vec!["src/other.rs".to_string()];
    assert_ne!(base, context_estimate_key(&other_mention, "/tmp/ws", "", None));
}

#[test]
fn local_patch_summary_counts_untracked_and_staged_files() {
    use super::local_patches_from_status;
    use crate::workspace::git;

    let root = std::env::temp_dir().join(format!(
        "aiapp-patches-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
    };
    if run(&["init", "-q"]).is_err() {
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(root.join("keep.txt"), "a\nb\nc\n").unwrap();
    std::fs::write(root.join("staged.txt"), "one\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);

    // Worktree edit (2 added, 1 removed), a staged edit, and an untracked file.
    std::fs::write(root.join("keep.txt"), "a\nB\nc\nd\n").unwrap();
    std::fs::write(root.join("staged.txt"), "one\ntwo\n").unwrap();
    run(&["add", "staged.txt"]);
    std::fs::write(root.join("new.txt"), "x\ny\nz\n").unwrap();
    git::set_active_repo(None);

    let status = git::status(&root);
    let patches = local_patches_from_status(&root, &status);
    let by_rel = |rel: &str| patches.iter().find(|p| p.rel == rel).cloned();

    let keep = by_rel("keep.txt").expect("worktree edit is listed");
    assert_eq!((keep.added, keep.removed), (2, 1));
    let staged = by_rel("staged.txt").expect("staged edit is listed");
    assert_eq!((staged.added, staged.removed), (1, 0));
    let untracked = by_rel("new.txt").expect("untracked file is listed");
    assert_eq!((untracked.added, untracked.removed), (3, 0));
    // A clean repo produces no rows at all (and spawns no git process).
    assert!(local_patches_from_status(&root, &git::GitStatus::default()).is_empty());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_change_list_only_reports_files_the_conversation_touched() {
    use super::narrow_status;
    use crate::workspace::git::{GitFile, GitStatus};

    let status = GitStatus {
        is_repo: true,
        staged: vec![GitFile {
            path: "src/staged.rs".into(),
            status: 'M',
        }],
        unstaged: vec![
            GitFile {
                path: "src/mine.rs".into(),
                status: 'M',
            },
            GitFile {
                path: "src/other.rs".into(),
                status: 'A',
            },
        ],
        ..GitStatus::default()
    };

    // 拿不到这条对话的改动记录（空 allowed）：原样返回，与过滤前一致。
    assert_eq!(narrow_status(&status, &[]), status);

    // 只留下这条对话改过的文件，已暂存 / 未暂存两个列表都算。
    let narrowed = narrow_status(
        &status,
        &["src/mine.rs".to_string(), "src/staged.rs".to_string()],
    );
    assert_eq!(narrowed.unstaged.len(), 1);
    assert_eq!(narrowed.unstaged[0].path, "src/mine.rs");
    assert_eq!(narrowed.staged.len(), 1);
    assert_eq!(narrowed.staged[0].path, "src/staged.rs");
    // 仓库本身的其它信息（是否仓库、分支…）不动。
    assert!(narrowed.is_repo);
    assert_eq!(narrowed.branch, status.branch);

    // 一个都对不上：两个列表都空，汇总时直接短路，不再跑 git。
    let none = narrow_status(&status, &["src/nowhere.rs".to_string()]);
    assert!(none.unstaged.is_empty() && none.staged.is_empty());
}

#[test]
fn only_a_single_changed_file_gets_an_auto_commit_message() {
    use super::auto_commit_message;
    use crate::workspace::git::{GitFile, GitStatus};

    let file = |path: &str| GitFile {
        path: path.into(),
        status: 'M',
    };

    // 一个文件：自动填 `update <文件名>`，子目录里的文件只取文件名。
    let one = GitStatus {
        is_repo: true,
        unstaged: vec![file("src/app/main.rs")],
        ..GitStatus::default()
    };
    assert_eq!(auto_commit_message(&one).as_deref(), Some("update main.rs"));

    // 同一个文件同时挂在已暂存 / 未暂存两个列表里也只算一个文件。
    let both = GitStatus {
        is_repo: true,
        staged: vec![file("src/lib.rs")],
        unstaged: vec![file("src/lib.rs")],
        ..GitStatus::default()
    };
    assert_eq!(auto_commit_message(&both).as_deref(), Some("update lib.rs"));

    // 多个文件：不自动填，留给用户写。
    let many = GitStatus {
        is_repo: true,
        staged: vec![file("src/lib.rs")],
        unstaged: vec![file("README.md")],
        ..GitStatus::default()
    };
    assert_eq!(auto_commit_message(&many), None);

    // 没有改动：也不填。
    assert_eq!(auto_commit_message(&GitStatus::default()), None);
}

#[test]
fn a_merge_commit_can_be_given_an_ai_title_and_body() {
    use super::merge_message_context;
    use crate::workspace::git;
    use crate::workspace::target::WorkspaceTarget;

    // 一个真的仓库：主分支上先有一条提交，feature 改一个文件，再 `--no-ff` 合并
    // —— 合并提交的两个父提交、带进来的提交与文件差异都要能被认出来，提交信息也
    // 要能改写成「标题 + 正文」。
    let base = std::env::temp_dir().join(format!(
        "aiapp-merge-message-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let try_run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&base)
            .args(args)
            .output()
    };
    if try_run(&["init", "-q"]).is_err() {
        // 环境里没有 git：这条测试没东西可验证。
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    let run = |args: &[&str]| try_run(args).expect("无法执行 git");
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(base.join("a.txt"), "1\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    git::set_active_repo(None);
    let target = WorkspaceTarget::local(&base);
    let from = target.git_head_commit().expect("init 提交之后有 HEAD");
    assert!(!target.git_is_merge_commit(&from), "init 不是合并提交");

    let branch = String::from_utf8_lossy(&run(&["branch", "--show-current"]).stdout)
        .trim()
        .to_string();
    run(&["checkout", "-q", "-b", "feature"]);
    std::fs::write(base.join("b.txt"), "hello\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "feat: 加一个 b.txt"]);
    run(&["checkout", "-q", branch.as_str()]);
    let merged = run(&["merge", "--no-ff", "-m", "Merge branch 'feature'", "feature"]);
    assert!(
        merged.status.success(),
        "合并应当成功：{}",
        String::from_utf8_lossy(&merged.stderr)
    );

    // 合并之后 HEAD 变了，而且是一条合并提交。
    let to = target.git_head_commit().expect("合并之后有 HEAD");
    assert_ne!(to, from);
    assert!(target.git_is_merge_commit(&to));

    // 送模型的素材：带进来的提交标题 + 改动文件 + 差异。
    assert_eq!(
        target.git_subjects_between(&from, &to),
        vec!["feat: 加一个 b.txt".to_string()]
    );
    let stats = target.git_numstat_between(&from, &to);
    assert_eq!(stats.get("b.txt").map(|s| s.added), Some(1));
    let context = merge_message_context(&target, &from, &to);
    assert!(context.contains("feat: 加一个 b.txt"), "缺提交标题：{context}");
    assert!(context.contains("b.txt"), "缺改动文件：{context}");
    assert!(context.contains("+hello"), "缺差异文本：{context}");

    // 改写合并提交的提交信息：标题 + 正文都写进去，而且它仍然是合并提交（父提交
    // 没被 --amend 丢掉）。
    assert!(target
        .git_amend_message(&to, "chore: 合并 feature\n\n带进来 b.txt")
        .unwrap());
    let message = String::from_utf8_lossy(&run(&["log", "-1", "--format=%B"]).stdout).to_string();
    assert!(message.contains("chore: 合并 feature"), "标题没写进去：{message}");
    assert!(message.contains("带进来 b.txt"), "正文没写进去：{message}");
    let amended = target.git_head_commit().unwrap();
    let parents = String::from_utf8_lossy(&run(&["rev-list", "--parents", "-n", "1", &amended]).stdout)
        .to_string();
    assert_eq!(parents.split_whitespace().count(), 3, "改写后应当还有两个父提交：{parents}");

    // 传进来的不是当前 HEAD（期间又提交过 / 切了分支）：放弃改写，不动别人的提交。
    assert!(!target
        .git_amend_message(&from, "不该写进去")
        .unwrap());
    // 空的提交信息直接拒绝（git 自己也不接受）。
    assert!(target.git_amend_message(&amended, "  ").is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_changes_view_only_shows_what_this_conversation_touched() {
    use super::{ChangesDiff, conversation_changes_diff};
    use crate::workspace::target::WorkspaceTarget;
    use crate::workspace::{checkpoint, git};
    // 检查点落在 `config_dir()` 下：与临时改这个环境变量的测试串起来。
    let _guard = crate::core::prefs::lock_config_dir();

    // 「更改」视图：这条对话动手之前的内容（检查点前镜像）对现在的内容，所以只
    // 有它自己动过的那几行 —— 别的对话 / 用户手改的部分不该混进来。
    let base = std::env::temp_dir().join(format!(
        "aiapp-changes-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let repo = base.join("alpha");
    std::fs::create_dir_all(&repo).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
    };
    if run(&["init", "-q"]).is_err() {
        // 环境里没有 git：这条测试没东西可验证。
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    let original: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    std::fs::write(repo.join("a.txt"), &original).unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    git::set_active_repo(None);

    // 对话开始之前这个文件已经被别处改过一行（第 12 行）：那是别人的改动，不该
    // 算到这条对话头上。
    let before_conversation = original.replace("line 12\n", "line twelve\n");
    std::fs::write(repo.join("a.txt"), &before_conversation).unwrap();

    // 这条对话只改了第 3 行。
    let conv = format!("conv-changes-{}", std::process::id());
    checkpoint::begin_turn(&base, &conv, 1, "改第 3 行");
    checkpoint::note_write(&base, &conv, "alpha/a.txt");
    let edited = before_conversation.replace("line 3\n", "line three\n");
    std::fs::write(repo.join("a.txt"), &edited).unwrap();
    checkpoint::end_turn(&base, &conv, 1);

    let target = WorkspaceTarget::local(&base);
    let text = match conversation_changes_diff(&target, &conv, "a.txt") {
        ChangesDiff::Scoped(text) => text,
        ChangesDiff::Fallback => panic!("这条对话有检查点，不该退回整份差异"),
    };
    assert!(
        text.contains("-line 3\n+line three\n"),
        "改动应当出现在差异里：{text}"
    );
    assert!(
        !text.contains("twelve"),
        "对话之前别人改的行不属于这条对话：{text}"
    );
    // 只有改动附近的上下文（上下各 3 行），远处的行不该出现。
    assert!(!text.contains("line 10"), "没动过的行不该出现：{text}");

    // 这条对话没碰过的文件：没有记录，只能退回整份差异（面板上会说明）。
    assert!(matches!(
        conversation_changes_diff(&target, &conv, "other.txt"),
        ChangesDiff::Fallback
    ));
    // 没有对话 id（列表没过滤）时同样退回。
    assert!(matches!(
        conversation_changes_diff(&target, "  ", "a.txt"),
        ChangesDiff::Fallback
    ));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_change_list_matches_conversation_records_in_a_sub_folder_repository() {
    use super::patches_from_status_for;
    use crate::workspace::target::WorkspaceTarget;
    use crate::workspace::{checkpoint, git};
    // 检查点落在 `config_dir()` 下：与临时改这个环境变量的测试串起来。
    let _guard = crate::core::prefs::lock_config_dir();

    // 工作区根不是仓库、仓库在子目录里（`alpha`）：改动列表里的路径是仓库相对的
    // （`a.txt`），对话记录里存的是工作区相对的（`alpha/a.txt`），两边得先换算
    // 到同一个路径空间，否则一个文件都留不下来（点开也就读不到文件）。
    let base = std::env::temp_dir().join(format!(
        "aiapp-patch-prefix-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let repo = base.join("alpha");
    std::fs::create_dir_all(&repo).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
    };
    if run(&["init", "-q"]).is_err() {
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    // 两个文件都被改了，但只有 a.txt 是这条对话改的。
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    std::fs::write(repo.join("other.txt"), "1\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("a.txt"), "1\n2\n").unwrap();
    std::fs::write(repo.join("other.txt"), "1\n2\n").unwrap();
    git::set_active_repo(None);

    // 工作区根不是 git 仓库，影分支不记；检查点记的是工作区相对路径。
    let conv = format!("conv-patch-prefix-{}", std::process::id());
    checkpoint::begin_turn(&base, &conv, 1, "改 a.txt");
    checkpoint::note_write(&base, &conv, "alpha/a.txt");
    checkpoint::end_turn(&base, &conv, 1);

    let target = WorkspaceTarget::local(&base);
    let status = target.git_status();
    let patches = patches_from_status_for(&target, &status, Some(&conv));
    let listed: Vec<&str> = patches.iter().map(|p| p.rel.as_str()).collect();
    assert_eq!(listed, vec!["a.txt"]);
    assert_eq!((patches[0].added, patches[0].removed), (1, 0));

    // 点开它时能按工作区相对路径读到内容（预览面板就是这么读的）。
    let ws_rel = target.workspace_rel(&patches[0].rel);
    assert_eq!(ws_rel, "alpha/a.txt");
    assert_eq!(target.read_text_file(&ws_rel).unwrap().content, "1\n2\n");

    // 没有记录时退回整份仓库改动列表（与过滤前一致）。
    let all = patches_from_status_for(&target, &status, None);
    assert_eq!(all.len(), 2);

    // 没有对话 id（空串）时同样不过滤。
    assert_eq!(patches_from_status_for(&target, &status, Some("  ")).len(), 2);

    // 有对话 id、本地工作区、但没有这条对话的任何改动记录（纯问答）：列表是空的
    // —— 不能再退回整份仓库改动，否则一问一答的对话也会显示「文件变更 2」。
    let quiet = format!("conv-ask-only-{}", std::process::id());
    assert!(patches_from_status_for(&target, &status, Some(&quiet)).is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn stale_patches_outside_the_conversation_records_are_dropped() {
    use super::retain_recorded_patches;
    use super::state::PatchItem;

    // 老版本退回整份仓库时存下来的列表：三行里有只有一行是这条对话自己改的。
    let mut patches = vec![
        PatchItem { rel: "src/app.js".into(), added: 3, removed: 1 },
        PatchItem { rel: "crates/desktop/src/main.rs".into(), added: 7, removed: 2 },
        PatchItem { rel: "README.md".into(), added: 1, removed: 0 },
    ];
    let allowed = vec!["crates/desktop/src/main.rs".to_string()];
    assert!(retain_recorded_patches(&mut patches, &allowed));
    let left: Vec<&str> = patches.iter().map(|p| p.rel.as_str()).collect();
    assert_eq!(left, vec!["crates/desktop/src/main.rs"]);

    // 全是这条对话自己的：一行都不动，也不报告改动（不触发重存）。
    assert!(!retain_recorded_patches(&mut patches, &allowed));
    assert_eq!(patches.len(), 1);

    // 一条都对不上（纯问答对话上的残留）：列表清空。
    let mut stale = vec![PatchItem { rel: "README.md".into(), added: 1, removed: 0 }];
    assert!(retain_recorded_patches(&mut stale, &allowed));
    assert!(stale.is_empty());
}

#[test]
fn closing_a_terminal_picks_the_next_one_or_steps_back() {
    use super::state::term_active_after_close;

    // 关掉当前终端：接手它的后一个。
    assert_eq!(term_active_after_close(1, 3, 1), 1);
    // 当前终端是最后一个：退一格。
    assert_eq!(term_active_after_close(2, 3, 2), 1);
    // 关掉当前终端前面的那个：整体前移一位。
    assert_eq!(term_active_after_close(2, 3, 0), 1);
    assert_eq!(term_active_after_close(1, 2, 0), 0);
    // 关掉当前终端后面的那个：当前终端不动。
    assert_eq!(term_active_after_close(0, 3, 2), 0);
    // 只剩一个（界面不会去关它）：回到 0。
    assert_eq!(term_active_after_close(0, 1, 0), 0);
}

#[test]
fn agent_profile_prompt_and_tool_whitelist_land_in_the_system_prompt() {
    use super::{build_agent_messages, build_agent_messages_with_agent};
    use crate::core::prefs::{AgentKind, AgentProfile};
    use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

    let conv = Conversation::new(
        "conv-agent",
        "代码审查",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        vec![AiMessage::user("看看这次改动有没有问题")],
        0,
    );
    // 没有选智能体（内置通用助手）：系统提示一个字都不变。
    let plain = build_agent_messages(&conv, &[], "/tmp/ws", "", None, None)[0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    let with_none =
        build_agent_messages_with_agent(&conv, &[], "/tmp/ws", "", None, None, None)[0]["content"]
            .as_str()
            .unwrap()
            .to_string();
    assert_eq!(plain, with_none);
    assert!(!plain.contains("Active agent for this chat"));

    let agent = AgentProfile {
        id: "review".into(),
        name: "代码审查员".into(),
        desc: "只读代码审查".into(),
        kind: AgentKind::Model,
        prompt: "只指出真实存在的缺陷。".into(),
        tools_explicit: true,
        tools: vec!["list_files".into(), "read_file".into()],
        ..AgentProfile::default()
    };
    let system =
        build_agent_messages_with_agent(&conv, &[], "/tmp/ws", "", None, None, Some(&agent))[0]
            ["content"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(system.contains("Active agent for this chat: 代码审查员 — 只读代码审查"));
    assert!(system.contains("只指出真实存在的缺陷。"));
    assert!(system.contains("Only these tools are available to you in this chat: list_files, read_file"));
    // 外部 CLI 档案不走模型循环，系统提示不带它。
    let cli = AgentProfile {
        kind: AgentKind::Cli,
        ..agent.clone()
    };
    let cli_system =
        build_agent_messages_with_agent(&conv, &[], "/tmp/ws", "", None, None, Some(&cli))[0]
            ["content"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(!cli_system.contains("Active agent for this chat"));
}

#[test]
fn builtin_agent_is_the_assistant_and_has_no_id() {
    use super::{builtin_agent, AGENT_TOOLS};
    use crate::core::prefs::AgentKind;

    let agent = builtin_agent();
    assert!(agent.id.is_empty());
    assert_eq!(agent.kind, AgentKind::Model);
    // 内置的通用助手不设白名单：工具集跟随对话设置。
    assert!(!agent.tools_explicit);
    // 可勾选的工具名单里每一项都是非空的名字 + 说明。
    assert!(AGENT_TOOLS.iter().all(|(name, desc)| !name.is_empty() && !desc.is_empty()));
    assert!(AGENT_TOOLS.iter().any(|(name, _)| *name == "run_command"));
}

#[test]
fn window_origin_restores_inside_the_screen_and_pulls_offscreen_positions_back() {
    use super::clamp_window_origin;
    use gpui_kit::{point, px, size, Bounds};

    let screen = Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(1440.), px(900.)),
    };
    let window_size = (1320., 860.);

    // 记下的位置在屏幕里：原样还原。
    assert_eq!(
        clamp_window_origin((60., 40.), window_size, Some(screen)),
        (60., 40.)
    );
    // 记在右边 / 下边（换了小屏或拔掉外接屏）：拉回到窗口能完整放下的位置。
    assert_eq!(
        clamp_window_origin((2400., 1200.), window_size, Some(screen)),
        (1440. - 1320., 900. - 860.)
    );
    // 记在左边的（外接屏在主屏左侧）：同样拉回来，且不跑到屏幕上方。
    assert_eq!(
        clamp_window_origin((-1200., -80.), window_size, Some(screen)),
        (0., 0.)
    );
    // 屏幕比窗口还窄（尺寸那边漏了收）：至少落在屏幕左上角，不往右溢出。
    assert_eq!(
        clamp_window_origin((70., 50.), (1800., 1065.), Some(screen)),
        (0., 0.)
    );
    // 平台没给屏幕信息：原样返回，不做兜底。
    assert_eq!(
        clamp_window_origin((2400., 1200.), window_size, None),
        (2400., 1200.)
    );
}

#[test]
fn window_bounds_shrink_into_the_screen_after_a_maximized_quit() {
    use super::clamp_window_bounds;
    use gpui_kit::{point, px, size, Bounds};

    // macOS 上 1800×1169 的屏（菜单栏 37、底部程序坞 67）：可见区域 1800×1065。
    let screen = Bounds {
        origin: point(px(0.), px(37.)),
        size: size(px(1800.), px(1065.)),
    };

    // 报的正是这个情形：上次退出时窗口占满整屏（记下的尺寸＝可见区域），位置没记过
    // （默认 70,50）。开出来不能往右下溢出，而是刚好铺满可见区域。
    assert_eq!(
        clamp_window_bounds((70., 50.), (1800., 1065.), Some(screen)),
        ((0., 37.), (1800., 1065.))
    );
    // 记下的尺寸比屏幕还大（换了小屏 / 拔掉外接屏）：尺寸也收到屏幕那么大。
    assert_eq!(
        clamp_window_bounds((70., 50.), (2560., 1440.), Some(screen)),
        ((0., 37.), (1800., 1065.))
    );
    // 正常状态（位置与尺寸都在屏幕里）：原样还原。
    assert_eq!(
        clamp_window_bounds((120., 90.), (1320., 860.), Some(screen)),
        ((120., 90.), (1320., 860.))
    );
    // 平台没给屏幕信息：原样返回，不做兜底。
    assert_eq!(
        clamp_window_bounds((70., 50.), (1800., 1065.), None),
        ((70., 50.), (1800., 1065.))
    );
}

#[test]
fn a_window_filling_the_visible_screen_counts_as_maximized() {
    use super::fills_visible_screen;
    use gpui_kit::{point, px, size, Bounds};

    let visible = Bounds {
        origin: point(px(0.), px(37.)),
        size: size(px(1800.), px(1065.)),
    };
    // 缩放到整屏：算最大化。
    assert!(fills_visible_screen(
        Bounds {
            origin: point(px(0.), px(37.)),
            size: size(px(1800.), px(1065.)),
        },
        Some(visible)
    ));
    // 动画收尾差一两个像素：仍然按最大化算。
    assert!(fills_visible_screen(
        Bounds {
            origin: point(px(0.), px(37.)),
            size: size(px(1799.), px(1064.)),
        },
        Some(visible)
    ));
    // 只是宽度碰巧一样（高度还有富余）：不算最大化。
    assert!(!fills_visible_screen(
        Bounds {
            origin: point(px(0.), px(37.)),
            size: size(px(1800.), px(860.)),
        },
        Some(visible)
    ));
    // 平台没给屏幕信息：不猜。
    assert!(!fills_visible_screen(
        Bounds {
            origin: point(px(0.), px(37.)),
            size: size(px(1800.), px(1065.)),
        },
        None
    ));
}

#[test]
fn permission_choice_labels_round_trip_and_old_answers_still_parse() {
    use super::{
        PermissionChoice, PermissionScope, ALLOW_CHAT, ALLOW_FOREVER, ALLOW_ONCE, DENY_CHAT,
        DENY_FOREVER, DENY_ONCE,
    };
    use crate::ui::i18n::tr;

    let choices = [
        ALLOW_ONCE,
        ALLOW_CHAT,
        ALLOW_FOREVER,
        DENY_ONCE,
        DENY_CHAT,
        DENY_FOREVER,
    ];
    for choice in choices {
        assert_eq!(PermissionChoice::from_label(&choice.label()), Some(choice));
    }

    // 旧卡片上的「允许 / 拒绝」两个按钮只当「本次」，不做范围上的改动。
    assert_eq!(
        PermissionChoice::from_label(tr("允许修改", "Allow changes")),
        Some(ALLOW_ONCE)
    );
    assert_eq!(
        PermissionChoice::from_label(tr("允许执行", "Run")),
        Some(ALLOW_ONCE)
    );
    assert_eq!(
        PermissionChoice::from_label(tr("拒绝修改", "Deny changes")),
        Some(DENY_ONCE)
    );
    assert_eq!(
        PermissionChoice::from_label(tr("拒绝执行", "Deny")),
        Some(DENY_ONCE)
    );

    // 自定义输入不是选择，仍然当拒绝并把它当说明带给模型。
    assert_eq!(PermissionChoice::from_label("换一条命令试试"), None);

    // 六个文案两两不同，允许 / 拒绝与范围各自对得上。
    let mut labels: Vec<String> = choices.iter().map(|choice| choice.label()).collect();
    labels.sort();
    labels.dedup();
    assert_eq!(labels.len(), choices.len());
    assert!(ALLOW_CHAT.allow && ALLOW_FOREVER.allow && !DENY_CHAT.allow);
    assert_eq!(ALLOW_CHAT.scope, PermissionScope::Chat);
    assert_eq!(DENY_FOREVER.scope, PermissionScope::Always);
    assert_eq!(DENY_ONCE.scope, PermissionScope::Once);
}

#[test]
fn high_risk_deny_flags_default_to_off_for_old_data() {
    use crate::chat::{ChatMode, Conversation, PermissionMode};
    use crate::core::prefs::Prefs;

    // 老对话 / 老配置里没有这两个字段，读进来必须是「没拒绝过」。
    let conv: Conversation = serde_json::from_str(
        r#"{"id":"c1","title":"旧对话","permission":"auto_edit","mode":"edit","messages":[]}"#,
    )
    .expect("old conversation should still parse");
    assert!(!conv.deny_high_risk);

    let prefs: Prefs = serde_json::from_str("{}").expect("old prefs should still parse");
    assert!(!prefs.deny_high_risk_commands);

    let mut conv = Conversation::new(
        "c2",
        "新对话",
        PermissionMode::AutoEdit,
        ChatMode::Edit,
        Vec::new(),
        0,
    );
    conv.deny_high_risk = true;
    let saved = serde_json::to_string(&conv).expect("conversation should serialize");
    let back: Conversation =
        serde_json::from_str(&saved).expect("conversation should round trip");
    assert!(back.deny_high_risk);
}

/// 上下文统计：只有主循环的请求（round ≥ 1）代表这条对话的上下文，摘要压缩调用与
/// 团队成员的用量不能盖掉它；用量事件带的 `calls` 才是真正发出去的调用次数。
#[test]
fn live_timeline_pairs_the_main_request_with_the_context_footprint() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;
    use crate::chat::ContextBreakdown;
    use crate::model::api::Usage;

    let mut turn = LiveTurn::default();
    let sent = ContextBreakdown {
        system: 100,
        tools: 200,
        history: 300,
        tool_results: 0,
        other: 0,
    };
    let full = ContextBreakdown {
        system: 100,
        tools: 200,
        history: 300,
        tool_results: 400,
        other: 0,
    };
    // 这一轮请求被压缩掉了 500 token 的历史（每轮先压缩，再报请求估算）。
    apply_live_progress(
        &mut turn,
        &Progress::ContextCompacted {
            summarized: 4,
            dropped: 0,
            removed_tokens: 500,
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::ContextEstimate {
            total: 600,
            breakdown: sent,
            full_total: 1_500,
            full_breakdown: full,
        },
    );
    // 完整请求 = 本轮报的完整请求 + 被压缩掉的部分；它才是这条对话的真实体积。
    let footprint = turn.context.expect("footprint");
    assert_eq!(footprint.sent.total, 600);
    assert_eq!(footprint.full.total, 2_000);
    assert_eq!(footprint.full.breakdown.tool_results, 400);
    assert_eq!(footprint.full.breakdown.history, 800);
    assert_eq!(footprint.compacted, 500);

    // 服务器的真实数字：发出去的请求是 700 token，我们估的是 600。
    apply_live_progress(
        &mut turn,
        &Progress::ModelUsage {
            round: 1,
            usage: Usage {
                prompt_tokens: 700,
                completion_tokens: 20,
                total_tokens: 720,
                cached_tokens: 350,
                reasoning_tokens: 0,
            },
            calls: 1,
        },
    );
    assert_eq!(turn.last_sent_estimate, 600);
    assert_eq!(turn.last_usage.prompt_tokens, 700);
    assert_eq!(turn.model_calls, 1);

    // 摘要压缩调用（round 0）与协作成员（round 0）都是辅助调用：算进累计用量与
    // 调用次数，但不能当作这条对话的上下文占用，也不能按 1 次调用计数。
    apply_live_progress(
        &mut turn,
        &Progress::ModelUsage {
            round: 0,
            usage: Usage {
                prompt_tokens: 40,
                completion_tokens: 10,
                total_tokens: 50,
                cached_tokens: 0,
                reasoning_tokens: 0,
            },
            calls: 1,
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::ModelUsage {
            round: 0,
            usage: Usage {
                prompt_tokens: 3_000,
                completion_tokens: 600,
                total_tokens: 3_600,
                cached_tokens: 2_000,
                reasoning_tokens: 0,
            },
            calls: 3,
        },
    );
    assert_eq!(turn.last_usage.prompt_tokens, 700);
    assert_eq!(turn.last_sent_estimate, 600);
    assert_eq!(turn.model_calls, 5);
    assert_eq!(turn.usage.prompt_tokens, 3_740);
}

/// 外部 CLI 报回来的用量（codex 的 turn.completed）：累计值进累计统计，摊出来的
/// 「一次请求」用量当这条对话的上下文占用，一次请求的输入 / 缓存 / 输出也都记下来。
#[test]
fn cli_usage_records_totals_and_the_per_request_context_size() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;
    use crate::model::api::Usage;

    let mut turn = LiveTurn::default();
    apply_live_progress(
        &mut turn,
        &Progress::CliUsage {
            total: Usage {
                prompt_tokens: 33_714,
                completion_tokens: 226,
                total_tokens: 33_940,
                cached_tokens: 33_280,
                reasoning_tokens: 145,
            },
            last: Usage {
                prompt_tokens: 16_857,
                completion_tokens: 113,
                total_tokens: 16_970,
                cached_tokens: 16_640,
                reasoning_tokens: 72,
            },
            calls: 2,
        },
    );
    // 累计统计用 turn.completed 的原数，不摊。
    assert_eq!(turn.usage.prompt_tokens, 33_714);
    assert_eq!(turn.usage.completion_tokens, 226);
    assert_eq!(turn.usage.cached_tokens, 33_280);
    assert_eq!(turn.model_calls, 2);
    // 「最近一次请求」是摊出来的那次：上下文占用与缓存命中率都按它算。
    assert_eq!(turn.last_usage.prompt_tokens, 16_857);
    assert_eq!(turn.last_usage.cached_tokens, 16_640);
    assert_eq!(turn.last_usage.completion_tokens, 113);
    assert_eq!(turn.last_usage.reasoning_tokens, 72);

    // 一条没报用量的 CLI（没带 --json / 别的 CLI）：什么都不记。
    let mut quiet = LiveTurn::default();
    apply_live_progress(&mut quiet, &Progress::ToolOutput { text: "hi\n".to_string() });
    assert!(quiet.last_usage.is_zero());
    assert_eq!(quiet.model_calls, 0);
}

/// 外部 CLI（codex 的 `exec --json`）的过程和内置模型一样排在时间线上：思考进思考
/// 面板、命令进工具卡片（跑完换成带输出的那张）、回复进正文，不是统统收进一张
/// 「外部 CLI」卡片里。
#[test]
fn cli_timeline_renders_like_the_model_loop() {
    use super::{apply_live_progress, LiveTurn};
    use crate::agent::Progress;
    use crate::chat::{ToolKind, ToolTrace};

    let mut turn = LiveTurn::default();
    // 第 1 轮：思考。
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 1,
            model: "gpt-5.4".into(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::ReasoningDelta {
            text: "先看一眼目录".into(),
        },
    );
    // 第 2 轮：命令先亮出占位卡片，跑完换成带输出与退出码的那张。
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 2,
            model: "gpt-5.4".into(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::RunningTool {
            name: "run_command".into(),
            detail: "ls -1 src".into(),
            category: None,
        },
    );
    assert!(turn.status.contains("ls -1 src"));
    apply_live_progress(
        &mut turn,
        &Progress::ToolDone {
            trace: ToolTrace::new("run_command", "ls -1 src")
                .with_kind(ToolKind::Command)
                .with_target("ls -1 src")
                .with_preview("a.rs\n"),
        },
    );
    // 第 3 轮：正文（最后一条 agent_message）流进回复正文。
    apply_live_progress(
        &mut turn,
        &Progress::CallingModel {
            round: 3,
            model: "gpt-5.4".into(),
        },
    );
    apply_live_progress(
        &mut turn,
        &Progress::ContentDelta {
            text: "第一个文件是 a.rs".into(),
        },
    );

    // 前两轮已经收尾：第 1 轮是思考，第 2 轮是那张命令卡片（占位卡片被换掉了，不是两张）。
    assert_eq!(turn.output.rounds.len(), 2);
    assert_eq!(turn.output.rounds[0].reasoning, "先看一眼目录");
    assert!(turn.output.rounds[0].tools.is_empty());
    assert_eq!(turn.output.rounds[1].tools.len(), 1);
    let trace = &turn.output.rounds[1].tools[0];
    assert_eq!(trace.kind, ToolKind::Command);
    assert!(trace.preview.contains("a.rs"));
    // 正文还在这一轮里流：和内置模型一样最后落成这条回复的正文。
    assert_eq!(turn.output.current_content, "第一个文件是 a.rs");
    assert!(turn.output.current_reasoning.is_empty());
    assert!(turn.output.current_traces.is_empty());
    // 没有「外部 CLI」那张总卡片。
    assert!(turn
        .output
        .rounds
        .iter()
        .flat_map(|round| round.tools.iter())
        .all(|trace| trace.name != "外部 CLI"));

    let rounds = super::unwrap_live(turn.output).into_rounds();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[0].reasoning, "先看一眼目录");
    assert_eq!(rounds[1].tools.len(), 1);
}

#[test]
fn reverting_one_file_leaves_the_other_changes_alone() {
    use crate::workspace::{checkpoint, conv_branch, git};
    // 检查点与对话分支记录都落在 `config_dir()` 下：与临时改这个环境变量的测试串起来。
    let _guard = crate::core::prefs::lock_config_dir();

    // 文件变更列表里逐行的「撤销」：只把这一个文件还原成这条对话动手之前的样子，
    // 同一轮改过的别的文件、别的对话的改动都不动。
    let base = std::env::temp_dir().join(format!(
        "aiapp-revert-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&base)
            .args(args)
            .output()
    };
    if run(&["init", "-q"]).is_err() {
        // 环境里没有 git：这条测试没东西可验证。
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(base.join("a.txt"), "v0\n").unwrap();
    std::fs::write(base.join("b.txt"), "v0\n").unwrap();
    std::fs::write(base.join("d.txt"), "v0\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    git::set_active_repo(None);

    // 这一轮改了 a.txt 与 b.txt，还新建了 c.txt。
    let conv = format!("conv-revert-file-{}", std::process::id());
    checkpoint::begin_turn(&base, &conv, 1, "改 a、b 两个文件");
    checkpoint::note_write(&base, &conv, "a.txt");
    checkpoint::note_write(&base, &conv, "b.txt");
    checkpoint::note_write(&base, &conv, "c.txt");
    std::fs::write(base.join("a.txt"), "v1\n").unwrap();
    std::fs::write(base.join("b.txt"), "v1\n").unwrap();
    std::fs::write(base.join("c.txt"), "fresh\n").unwrap();
    checkpoint::end_turn(&base, &conv, 1);

    // 撤销 a.txt：只有它回到 v0，同一轮改的 b.txt 原样留着。
    assert!(conv_branch::restore_file(&base, &conv, "a.txt").unwrap());
    assert_eq!(std::fs::read_to_string(base.join("a.txt")).unwrap(), "v0\n");
    assert_eq!(std::fs::read_to_string(base.join("b.txt")).unwrap(), "v1\n");

    // 这一轮新建的 c.txt：撤销就是删掉它。
    assert!(conv_branch::restore_file(&base, &conv, "c.txt").unwrap());
    assert!(!base.join("c.txt").exists(), "这一轮新建的文件应当被删除");

    // 这条对话没碰过的文件没有记录：返回 false，交给调用方退回 `git checkout`。
    assert!(!conv_branch::restore_file(&base, &conv, "d.txt").unwrap());

    // 检查点被清理掉之后：退到对话基线提交里的原样（这里只有对话分支的记录）。
    let conv2 = format!("conv-revert-base-{}", std::process::id());
    conv_branch::register_write(&base, &conv2, "d.txt");
    std::fs::write(base.join("d.txt"), "v2\n").unwrap();
    assert!(conv_branch::restore_file(&base, &conv2, "d.txt").unwrap());
    assert_eq!(std::fs::read_to_string(base.join("d.txt")).unwrap(), "v0\n");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn commit_outcome_stages_the_worktree_and_reports_what_it_did() {
    use super::git::commit_outcome;
    use crate::core::prefs::Prefs;
    use crate::workspace::git;
    use crate::workspace::target::WorkspaceTarget;

    // 一个真的仓库：面板上点「提交」时后台跑的就是这个函数，它得自己把该带上的
    // 改动暂存进索引，再把结果（成功 / 没有可提交的更改）交回 UI 线程。
    let base = std::env::temp_dir().join(format!(
        "aiapp-commit-outcome-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let try_run = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&base)
            .args(args)
            .output()
    };
    if try_run(&["init", "-q"]).is_err() {
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    let run = |args: &[&str]| try_run(args).expect("无法执行 git");
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(base.join("a.txt"), "1\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    git::set_active_repo(None);
    let target = WorkspaceTarget::local(&base);
    let prefs = Prefs::default();

    // 工作区是干净的：报失败，不提交也不刷新面板。
    let clean = commit_outcome(&target, "update a.txt", &prefs, false, true, true);
    assert!(clean.result.is_err(), "{:?}", clean.result);
    assert!(clean.submitted.is_none());
    assert!(!clean.refresh);

    // 改了文件没勾选任何东西（「自动暂存」开着）：整份工作区带着一起提交。
    std::fs::write(base.join("a.txt"), "2\n").unwrap();
    let done = commit_outcome(&target, "update a.txt", &prefs, false, true, true);
    assert!(done.result.is_ok(), "{:?}", done.result);
    assert_eq!(
        done.submitted.as_deref(),
        Some("update a.txt"),
        "提交成功要记下提交用的那条信息，回来据此清提交框、恢复自动暂存"
    );
    assert!(done.refresh, "提交改了仓库状态，面板要重新取快照");
    assert!(done.secret_blocked.is_none());
    let subject = String::from_utf8_lossy(&run(&["log", "-1", "--format=%s"]).stdout).to_string();
    assert_eq!(subject.trim(), "update a.txt");
    assert_eq!(target.git_status().changed_count(), 0, "提交后工作区应当干净");

    // 「自动暂存」关掉、又没有勾选文件：不提交，说清楚是没有勾选。
    std::fs::write(base.join("a.txt"), "3\n").unwrap();
    let skipped = commit_outcome(&target, "update a.txt", &prefs, false, true, false);
    assert!(skipped.result.is_err(), "{:?}", skipped.result);
    assert!(skipped.submitted.is_none());
    assert_eq!(target.git_status().changed_count(), 1, "没勾选就不该动索引");

    let _ = std::fs::remove_dir_all(&base);
}
