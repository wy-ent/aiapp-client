//! 运行目标检测：从工作区（多仓库工作区则含其中每个仓库）里找出可运行的目标。
//!
//! 纯函数 + 只读磁盘，可以在后台线程上跑（`app::run` 就是这么用的）；这里**不**碰
//! 任何 UI 状态，扫完把一份很小的快照（最多 [`MAX_TARGETS`] 条）交给主线程。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{RunTarget, RunTargetKind};
use crate::core::prefs::NodePackageManager;
use crate::remote::ssh;
use crate::workspace::git;
use crate::workspace::target::RemoteTarget;

/// 单个扫描根向下最多走几层目录（`aiapp-client/crates/vue/src-tauri` 是第 4 层）。
const MAX_DEPTH: usize = 5;
/// 最多读这么多个目录：超大 monorepo 也不至于让后台扫描跑很久。
const MAX_DIRS: usize = 800;
/// 最多返回的目标条数（列表与常驻内存都有上限）：一个工程一条目标（Rust 的 release
/// 变体由面板左上角的配置下拉在运行时决定，不再单列一条）。
pub(crate) const MAX_TARGETS: usize = 32;
/// 内部先收这么多条再排序 / 截断：够用又不会让「共 N 个」的 N 无上限。
const MAX_COLLECT: usize = MAX_TARGETS * 4;
/// manifest 超过这个大小不解析（正常 manifest 只有几 KB）。
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;

/// 不进入的目录：依赖、构建产物与工具缓存。
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "vendor",
    "coverage",
    "venv",
    "__pycache__",
    ".gradle",
    ".idea",
    ".vscode",
    ".next",
    ".nuxt",
];

/// 后台扫描的结果。
#[derive(Clone, Debug, Default)]
pub(crate) struct DetectOutcome {
    /// 列表里展示的目标（已排序、已按 [`MAX_TARGETS`] 截断）。
    pub targets: Vec<RunTarget>,
    /// 截断前检测到的总数（> targets.len() 时列表底部提示「仅显示前 N 个」）。
    pub total: usize,
    /// 扫描失败的原因（远程工作区 SSH 扫不动时给面板提示；本地扫描为 `None`）。
    pub error: Option<String>,
}

/// 检测时读 manifest / 探路径的抽象：本地直接读盘，远程读一份 SSH 快照
/// （`ssh::remote_scan_script` 的输出，一次往返）。检测规则两边共用。
trait Source {
    /// 读一个 manifest 的文本（相对工作区根；过大 / 读不出来都按没有处理）。
    fn read_manifest(&self, rel: &str) -> Option<String>;
    /// 这个路径存在吗（文件或目录）。
    fn path_exists(&self, rel: &str) -> bool;
    /// `rel/src/bin` 下有 `.rs` 吗。
    fn has_src_bin(&self, rel: &str) -> bool;
    /// 目标自己的执行目录（本地是绝对路径，远程是远端绝对路径）。
    fn target_dir(&self, rel: &str) -> PathBuf;
}

/// 相对路径拼接（`rel` 为空表示工作区根本身）。
fn join_rel(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_string()
    } else {
        format!("{rel}/{name}")
    }
}

/// 相对路径最后一段（空串返回空串）。
fn rel_name(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

/// 本地目录：直接读盘。
struct LocalFs {
    root: PathBuf,
}

impl Source for LocalFs {
    fn read_manifest(&self, rel: &str) -> Option<String> {
        let path = self.root.join(rel);
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
            return None;
        }
        std::fs::read_to_string(path).ok()
    }

    fn path_exists(&self, rel: &str) -> bool {
        self.root.join(rel).exists()
    }

    fn has_src_bin(&self, rel: &str) -> bool {
        let dir = self.root.join(join_rel(rel, "src")).join("bin");
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries
            .flatten()
            .any(|entry| entry.path().extension().map(|ext| ext == "rs").unwrap_or(false))
    }

    fn target_dir(&self, rel: &str) -> PathBuf {
        if rel.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }
}

/// 远程快照：`ssh::remote_scan_script` 输出的路径集合 + manifest 文本（都在内存里，
/// 检测过程不再碰 SSH）。
struct RemoteSnap {
    root: String,
    texts: HashMap<String, String>,
    paths: HashSet<String>,
}

impl Source for RemoteSnap {
    fn read_manifest(&self, rel: &str) -> Option<String> {
        self.texts.get(rel).cloned()
    }

    fn path_exists(&self, rel: &str) -> bool {
        self.paths.contains(rel)
    }

    fn has_src_bin(&self, rel: &str) -> bool {
        let prefix = format!("{}/", join_rel(rel, "src/bin"));
        self.paths
            .iter()
            .any(|path| path.starts_with(&prefix) && path.ends_with(".rs"))
    }

    fn target_dir(&self, rel: &str) -> PathBuf {
        PathBuf::from(join_remote(&self.root, rel))
    }
}

/// 远端路径拼接（工作区根 + 相对目录）。
fn join_remote(root: &str, rel: &str) -> String {
    let root = root.trim_end_matches('/');
    if rel.is_empty() {
        if root.is_empty() {
            "/".to_string()
        } else {
            root.to_string()
        }
    } else if root.is_empty() {
        format!("/{rel}")
    } else {
        format!("{root}/{rel}")
    }
}

/// 解析 `ssh::remote_scan_script` 的输出：`AIAPP_F <rel>` + 内容 + `AIAPP_EOF` 是带内容
/// 的 manifest，`AIAPP_P <rel>` / `AIAPP_D <rel>` 是只需要「存在」的文件 / 目录。
fn parse_snapshot(text: &str) -> RemoteSnap {
    let mut snap = RemoteSnap {
        root: String::new(),
        texts: HashMap::new(),
        paths: HashSet::new(),
    };
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let line = raw.trim_end_matches('\r');
        if let Some(rel) = line.strip_prefix("AIAPP_F ") {
            let mut body = String::new();
            for inner in lines.by_ref() {
                let inner = inner.trim_end_matches('\r');
                if inner == "AIAPP_EOF" {
                    break;
                }
                body.push_str(inner);
                body.push('\n');
            }
            let rel = rel.trim().trim_start_matches("./");
            if !rel.is_empty() {
                snap.texts.insert(rel.to_string(), body);
                snap.paths.insert(rel.to_string());
            }
            continue;
        }
        if let Some(rel) = line
            .strip_prefix("AIAPP_P ")
            .or_else(|| line.strip_prefix("AIAPP_D "))
        {
            let rel = rel.trim().trim_start_matches("./");
            if !rel.is_empty() {
                snap.paths.insert(rel.to_string());
            }
        }
    }
    snap
}

/// 扫描 `root` 工作区里的可运行目标。多仓库工作区（根目录自己不是仓库、下面挂着多个
/// 仓库）会逐个仓库扫描，所以仓库嵌在子目录里也能识别出来。
///
/// `node_pm` 是用户设置的 Node 包管理器：每个 Node 项目只产出这一种命令（不再按
/// lockfile 猜），所以切换设置后重扫一次就换过来了。
pub(crate) fn detect_targets(root: &Path, node_pm: NodePackageManager) -> DetectOutcome {
    if !root.is_dir() {
        return DetectOutcome::default();
    }
    let mut detect = Detect {
        root,
        node_pm,
        source: Box::new(LocalFs {
            root: root.to_path_buf(),
        }),
        seen: HashSet::new(),
        dirs: 0,
        found: 0,
        targets: Vec::new(),
    };
    // 多仓库工作区：每个仓库各自按完整深度走；根目录再浅扫两层，兜住根上的 manifest
    // 与不属于任何仓库的普通子目录。
    let repos = git::discover_repos(root);
    let multi_repo = repos.iter().any(|repo| repo.path != root);
    if multi_repo {
        for repo in &repos {
            detect.walk(&repo.path, 0, MAX_DEPTH);
        }
        detect.walk(root, 0, 2);
    } else {
        detect.walk(root, 0, MAX_DEPTH);
    }
    // 工作区根有小程序（`index.html` / `aiapp.json`）时，最后追加一条「预览小应用」。
    detect.push_mini_app();
    detect.finish()
}

/// 远程工作区的目标检测：一次 SSH 往返抓一份 manifest 快照，再按本地同一套规则识别。
/// 会阻塞在 SSH 上，调用方必须在后台线程里跑（`app::run` 里 `background_spawn`）。
pub(crate) fn detect_remote_targets(
    remote: &RemoteTarget,
    node_pm: NodePackageManager,
) -> DetectOutcome {
    let out = ssh::exec(
        &remote.host,
        remote.password.as_deref(),
        &remote.dir,
        &ssh::remote_scan_script(),
    );
    if out.output.contains("AIAPP_ERR_FIND") {
        return DetectOutcome {
            error: Some(crate::ui::i18n::tr(
                "远端 find 不支持 -maxdepth（需要 GNU findutils），无法扫描运行目标",
                "The remote find does not support -maxdepth (GNU findutils required); cannot scan for run targets",
            )
            .to_string()),
            ..Default::default()
        };
    }
    if !out.output.contains("AIAPP_SNAP") {
        let detail = out.output.trim();
        let detail: String = detail.chars().take(200).collect();
        return DetectOutcome {
            error: Some(if detail.is_empty() {
                crate::ui::i18n::tr("无法读取远程工作区", "Unable to read the remote workspace")
                    .to_string()
            } else {
                detail
            }),
            ..Default::default()
        };
    }
    detect_snapshot(&remote.dir, &out.output, node_pm)
}

/// 按一份远程快照识别目标（纯函数，单独出测）。
pub(crate) fn detect_snapshot(
    remote_root: &str,
    snapshot: &str,
    node_pm: NodePackageManager,
) -> DetectOutcome {
    let mut snap = parse_snapshot(snapshot);
    snap.root = remote_root.to_string();
    // 候选目录 = 快照里所有路径的父目录（有 manifest 的目录才会产出目标）+ 工作区根。
    let mut candidates: Vec<String> = snap
        .paths
        .iter()
        .filter_map(|path| path.rsplit_once('/').map(|(dir, _)| dir.to_string()))
        .collect();
    candidates.push(String::new());
    candidates.sort();
    candidates.dedup();
    candidates.truncate(MAX_DIRS);
    let mut detect = Detect {
        root: Path::new(remote_root),
        node_pm,
        source: Box::new(snap),
        seen: HashSet::new(),
        dirs: 0,
        found: 0,
        targets: Vec::new(),
    };
    for dir in &candidates {
        detect.collect(dir);
    }
    // 远程不出「预览小应用」目标：预览用的是本地静态服务 + 内置 WebView，读不到远端文件；
    // 远端的前端服务通过 dev server + 端口转发预览。
    detect.finish()
}

struct Detect<'a> {
    root: &'a Path,
    node_pm: NodePackageManager,
    /// manifest 来源：本地读盘，远程读快照。
    source: Box<dyn Source>,
    /// 已经扫过的目录（仓库扫描与根目录浅扫可能走到同一个目录）。
    seen: HashSet<PathBuf>,
    dirs: usize,
    found: usize,
    targets: Vec<RunTarget>,
}

impl Detect<'_> {
    fn walk(&mut self, dir: &Path, depth: usize, max_depth: usize) {
        if depth > max_depth || self.dirs >= MAX_DIRS {
            return;
        }
        if !self.seen.insert(dir.to_path_buf()) {
            return;
        }
        self.dirs += 1;
        let rel = self.rel_of(dir);
        self.collect(&rel);
        if depth == max_depth {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            // `file_type()` 不跟随符号链接：避免软链成环，也避免扫到工作区外面。
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                // 隐藏目录、临时 / 基准目录（如 `tmp-bench`）与依赖 / 构建目录都不进。
                !name.starts_with('.')
                    && !name.starts_with("tmp")
                    && !SKIP_DIRS.contains(&name.as_str())
            })
            .collect();
        children.sort();
        for child in children {
            self.walk(&child, depth + 1, max_depth);
        }
    }

    /// 看一个目录里的 manifest，产出能运行的目标（`rel` 相对工作区根，空串 = 根）。
    fn collect(&mut self, rel: &str) {
        let node_pm = self.node_pm;
        let source = self.source.as_ref();
        let mut found = Vec::new();
        if let Some(target) = cargo_target(source, rel) {
            found.push(target);
        }
        if let Some(target) = node_target(source, rel, node_pm) {
            found.push(target);
        }
        if let Some(target) = java_target(source, rel) {
            found.push(target);
        }
        for target in found {
            self.push(target);
        }
    }

    fn push(&mut self, target: RunTarget) {
        self.found += 1;
        if self.targets.len() < MAX_COLLECT {
            self.targets.push(target);
        }
    }

    /// 「预览小应用」：不是进程，动作是打开内置浏览器的小程序页（原「启动预览」）。
    fn push_mini_app(&mut self) {
        let source = self.source.as_ref();
        let has_mini_app = source.path_exists("index.html")
            || source.path_exists("aiapp.json")
            || source.path_exists("app.json");
        if !has_mini_app {
            return;
        }
        let command = String::new();
        let dir = source.target_dir("");
        self.push(RunTarget {
            id: target_id(RunTargetKind::MiniApp, "", &command),
            label: dir_name(&dir),
            kind: RunTargetKind::MiniApp,
            command,
            dir,
            rel_dir: String::new(),
            install_command: None,
        });
    }

    fn rel_of(&self, dir: &Path) -> String {
        dir.strip_prefix(self.root)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| dir.to_string_lossy().replace('\\', "/"))
    }

    /// 去重、同名区分、排序、截断。
    fn finish(mut self) -> DetectOutcome {
        let mut seen_ids = HashSet::new();
        self.targets.retain(|target| seen_ids.insert(target.id.clone()));

        // 同名目标（如 `aiapp-desktop` 既是 Cargo 包又是 Node 包）：用目录名区分。
        disambiguate_labels(&mut self.targets);

        self.targets.sort_by(|a, b| {
            a.kind
                .order()
                .cmp(&b.kind.order())
                .then_with(|| a.rel_dir.cmp(&b.rel_dir))
                .then_with(|| a.command.cmp(&b.command))
        });
        let total = self.found.max(self.targets.len());
        self.targets.truncate(MAX_TARGETS);
        DetectOutcome {
            targets: self.targets,
            total,
            error: None,
        }
    }
}

/// 同名目标用目录名区分（`名字` → `名字 (目录名)`）。
fn disambiguate_labels(targets: &mut [RunTarget]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for target in targets.iter() {
        *counts.entry(target.label.clone()).or_default() += 1;
    }
    // 逐条算改名结果（同名标签各按自己的目录改，不同目录的同名包不会互相覆盖）。
    let renamed: Vec<Option<String>> = targets
        .iter()
        .map(|target| {
            if counts.get(&target.label).copied().unwrap_or(0) <= 1 {
                return None;
            }
            let name = dir_name(&target.dir);
            (!name.is_empty()).then(|| format!("{} ({name})", target.label))
        })
        .collect();
    for (index, label) in renamed.into_iter().enumerate() {
        if let Some(label) = label {
            targets[index].label = label;
        }
    }
}

fn target_id(kind: RunTargetKind, rel: &str, command: &str) -> String {
    format!("{}|{}|{}", kind.key(), rel, command)
}

fn dir_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

// -------------------------------------------------------------------------
// Rust
// -------------------------------------------------------------------------

/// 一个 Rust bin 包只出一条目标（`cargo run`）：dev / release 由面板左上角的配置下拉
/// 在点运行时决定（`core::prefs::CargoProfile`），列表里不再成对出现。
///
/// `dir` 是这个包自己所在的目录（检测走到哪儿就是哪儿），运行就在那里跑，不是工作区根：
/// 虚拟 workspace 根（只有 `[workspace]` 没有 `[package]`）本来就不出目标，成员包各自
/// 带着自己的目录进列表。
fn cargo_target(source: &dyn Source, rel: &str) -> Option<RunTarget> {
    let text = source.read_manifest(&join_rel(rel, "Cargo.toml"))?;
    // 虚拟 workspace 根（只有 `[workspace]` 没有 `[package]`）不出目标：成员包自己会被
    // 单独扫到，在这里再出一条只会给列表添一个跑不起来的 `cargo run`。
    let name = cargo_package_name(&text)?;
    let has_bin = source.path_exists(&join_rel(rel, "src/main.rs"))
        || source.has_src_bin(rel)
        || text.lines().any(|line| line.trim() == "[[bin]]");
    if !has_bin {
        return None;
    }
    Some(RunTarget {
        id: target_id(RunTargetKind::Rust, rel, "cargo run"),
        label: name,
        kind: RunTargetKind::Rust,
        command: "cargo run".to_string(),
        dir: source.target_dir(rel),
        rel_dir: rel.to_string(),
        install_command: None,
    })
}

/// `[package]` 段里的 `name = "..."`（不看 `[lib]` / `[workspace.package]` 里的同名键）。
fn cargo_package_name(text: &str) -> Option<String> {
    let mut section = "";
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
            continue;
        }
        if section != "[package]" {
            continue;
        }
        let rest = match trimmed.strip_prefix("name") {
            Some(rest) => rest.trim_start(),
            None => continue,
        };
        let value = match rest.strip_prefix('=') {
            Some(value) => value.trim().trim_matches(['"', '\'']).trim(),
            None => continue,
        };
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

// -------------------------------------------------------------------------
// Node / Vue
// -------------------------------------------------------------------------

/// Node / Vue 项目：脚本优先级 dev > serve > start，只出一条目标；包管理器用用户设
/// 置的那一种（`npm` / `pnpm`），不再按 lockfile 猜。
fn node_target(source: &dyn Source, rel: &str, node_pm: NodePackageManager) -> Option<RunTarget> {
    let raw = source.read_manifest(&join_rel(rel, "package.json"))?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let scripts = json.get("scripts")?.as_object()?;
    let script = ["dev", "serve", "start"].into_iter().find(|key| {
        scripts
            .get(*key)
            .and_then(|value| value.as_str())
            .is_some_and(|cmd| !cmd.trim().is_empty())
    })?;
    let label = json
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| dir_name(&source.target_dir(rel)));
    let command = node_pm.run_command(script);
    // 缺 `node_modules` 就先给一个「安装」按钮（不自动装）：装完再点运行。
    let install_command = if source.path_exists(&join_rel(rel, "node_modules")) {
        None
    } else {
        Some(node_pm.install_command().to_string())
    };
    Some(RunTarget {
        id: target_id(RunTargetKind::Node, rel, &command),
        label,
        kind: RunTargetKind::Node,
        command,
        dir: source.target_dir(rel),
        rel_dir: rel.to_string(),
        install_command,
    })
}

// -------------------------------------------------------------------------
// Java
// -------------------------------------------------------------------------

fn java_target(source: &dyn Source, rel: &str) -> Option<RunTarget> {
    if let Some(text) = source.read_manifest(&join_rel(rel, "pom.xml")) {
        if let Some(task) = pom_task(&text) {
            let mvn = if source.path_exists(&join_rel(rel, "mvnw")) {
                "./mvnw"
            } else {
                "mvn"
            };
            let command = format!("{mvn} {task}");
            let label = pom_artifact_id(&text).unwrap_or_else(|| dir_name(&source.target_dir(rel)));
            return Some(RunTarget {
                id: target_id(RunTargetKind::Java, rel, &command),
                label,
                kind: RunTargetKind::Java,
                command,
                dir: source.target_dir(rel),
                rel_dir: rel.to_string(),
                install_command: None,
            });
        }
    }
    for file in ["build.gradle", "build.gradle.kts"] {
        let Some(text) = source.read_manifest(&join_rel(rel, file)) else {
            continue;
        };
        let Some(task) = gradle_task(&text) else {
            continue;
        };
        let gradle = if source.path_exists(&join_rel(rel, "gradlew")) {
            "./gradlew"
        } else {
            "gradle"
        };
        let command = format!("{gradle} {task}");
        let label =
            gradle_root_name(&text).unwrap_or_else(|| dir_name(&source.target_dir(rel)));
        return Some(RunTarget {
            id: target_id(RunTargetKind::Java, rel, &command),
            label,
            kind: RunTargetKind::Java,
            command,
            dir: source.target_dir(rel),
            rel_dir: rel.to_string(),
            install_command: None,
        });
    }
    None
}

/// Maven 的运行方式：Spring Boot → `spring-boot:run`；Quarkus → `quarkus:dev`；
/// 显式写了 `<mainClass>` 才用 exec 插件；都没有就不猜。
fn pom_task(text: &str) -> Option<String> {
    if text.contains("spring-boot") {
        return Some("spring-boot:run".to_string());
    }
    if text.contains("quarkus") {
        return Some("quarkus:dev".to_string());
    }
    let class = xml_tag_value(text, "<mainClass>", "</mainClass>")?;
    Some(format!("-q compile exec:java -Dexec.mainClass={class}"))
}

fn gradle_task(text: &str) -> Option<String> {
    if text.contains("org.springframework.boot") {
        return Some("bootRun".to_string());
    }
    let application = text.contains("id 'application'")
        || text.contains("id(\"application\")")
        || text.contains("apply plugin: 'application'")
        || text.contains("apply plugin: \"application\"");
    if application {
        return Some("run".to_string());
    }
    None
}

fn gradle_root_name(text: &str) -> Option<String> {
    let idx = text.find("rootProject.name")?;
    let rest = &text[idx + "rootProject.name".len()..];
    let quote = rest.find(['\'', '"'])?;
    let quote_char = rest[quote..].chars().next()?;
    let after = &rest[quote + 1..];
    let end = after.find(quote_char)?;
    let value = after[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// 取 `<tag>值</tag>` 里的值（第一个匹配）。
fn xml_tag_value(text: &str, open: &str, close: &str) -> Option<String> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    let value = text[start..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// pom 的项目 artifactId：先跳过 `<parent>` 块（里面的 artifactId 是父工程）。
fn pom_artifact_id(text: &str) -> Option<String> {
    let without_parent = match (text.find("<parent>"), text.find("</parent>")) {
        (Some(start), Some(end)) if end > start => {
            format!("{}{}", &text[..start], &text[end + "</parent>".len()..])
        }
        _ => text.to_string(),
    };
    xml_tag_value(&without_parent, "<artifactId>", "</artifactId>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-run-detect-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str, body: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    #[test]
    fn multi_repo_workspace_finds_targets_in_every_repository() {
        let root = temp_root("multi");
        // 工作区根自己不是仓库，下面挂两个仓库：一个 Cargo workspace、一个 Node 前端。
        write(&root, "repo-a/.git/HEAD", "ref: refs/heads/main\n");
        write(
            &root,
            "repo-a/Cargo.toml",
            "[workspace]\nmembers = [\"crates/server\"]\n",
        );
        write(
            &root,
            "repo-a/crates/server/Cargo.toml",
            "[package]\nname = \"demo-server\"\nversion = \"0.1.0\"\n",
        );
        write(&root, "repo-a/crates/server/src/main.rs", "fn main() {}");
        // 只有 lib 的成员不出目标。
        write(
            &root,
            "repo-a/crates/util/Cargo.toml",
            "[package]\nname = \"demo-util\"\n",
        );
        write(&root, "repo-a/crates/util/src/lib.rs", "");

        write(&root, "repo-b/.git/HEAD", "ref: refs/heads/main\n");
        write(
            &root,
            "repo-b/package.json",
            r#"{"name":"demo-admin","scripts":{"dev":"vite"}}"#,
        );
        write(&root, "repo-b/pnpm-lock.yaml", "lockfileVersion: 9\n");
        // 依赖目录里的 manifest 不算。
        write(
            &root,
            "repo-a/node_modules/dep/package.json",
            r#"{"name":"dep","scripts":{"dev":"vite"}}"#,
        );

        let outcome = detect_targets(&root, NodePackageManager::Pnpm);
        let commands: Vec<&str> = outcome.targets.iter().map(|t| t.command.as_str()).collect();
        // 一个 Cargo 包只出一条（release 由面板上的配置下拉决定），Node 只用设置里的包管理器一条。
        assert_eq!(commands, vec!["cargo run", "pnpm dev"]);
        assert_eq!(outcome.targets[0].label, "demo-server");
        assert_eq!(outcome.targets[0].rel_dir, "repo-a/crates/server");
        // 运行目录是包自己所在目录，不是工作区根。
        assert_eq!(
            outcome.targets[0].dir,
            root.join("repo-a").join("crates").join("server")
        );
        assert_eq!(outcome.targets[1].label, "demo-admin");
        assert_eq!(outcome.targets[1].rel_dir, "repo-b");
        assert_eq!(outcome.targets[1].dir, root.join("repo-b"));
        // 没装依赖的 Node 目标带「安装」命令；Rust 目标不带。
        assert_eq!(outcome.targets[1].install_command.as_deref(), Some("pnpm install"));
        assert!(!outcome.targets[0].needs_install());
        assert_eq!(outcome.total, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn node_target_follows_the_package_manager_setting_and_script_priority() {
        let root = temp_root("node");
        // 有 lockfile 也不影响：命令只按用户设置的那一种出。
        write(&root, "yarn.lock", "");
        write(&root, "pnpm-lock.yaml", "lockfileVersion: 9\n");
        write(&root, "package-lock.json", "{}");
        write(
            &root,
            "web/package.json",
            r#"{"name":"web","scripts":{"serve":"vite serve","start":"node server.js"}}"#,
        );
        // 有 dev 时优先 dev；只有 start 时用 start；都没脚本不出目标。
        write(
            &root,
            "admin/package.json",
            r#"{"scripts":{"build":"vite build"}}"#,
        );
        write(&root, "cli/package.json", r#"{"scripts":{"start":"node index.js"}}"#);
        // 装了依赖的目录不再给「安装」命令。
        write(&root, "installed/package.json", r#"{"scripts":{"dev":"vite"}}"#);
        write(&root, "installed/node_modules/.keep", "");

        let npm = detect_targets(&root, NodePackageManager::Npm);
        let commands: Vec<&str> = npm.targets.iter().map(|t| t.command.as_str()).collect();
        // 同类型按相对路径排序：cli 在 installed 在 web 前面。
        assert_eq!(
            commands,
            vec!["npm run start", "npm run dev", "npm run serve"]
        );
        // package.json 没 name 时用目录名。
        assert_eq!(npm.targets[0].label, "cli");
        assert_eq!(npm.targets[0].install_command.as_deref(), Some("npm install"));
        assert_eq!(npm.targets[1].label, "installed");
        assert_eq!(npm.targets[1].install_command, None);
        assert_eq!(npm.targets[2].label, "web");

        // 同一个工作区换成 pnpm 重扫：命令整体换过来，不多出第二条目标。
        let pnpm = detect_targets(&root, NodePackageManager::Pnpm);
        let commands: Vec<&str> = pnpm.targets.iter().map(|t| t.command.as_str()).collect();
        assert_eq!(commands, vec!["pnpm start", "pnpm dev", "pnpm serve"]);
        assert_eq!(pnpm.targets[0].install_command.as_deref(), Some("pnpm install"));
        assert_eq!(pnpm.total, 3);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn java_targets_need_a_framework_or_main_class() {
        let root = temp_root("java");
        write(
            &root,
            "svc/pom.xml",
            "<project><parent><artifactId>spring-boot-starter-parent</artifactId></parent>\
             <artifactId>order-service</artifactId><dependencies><artifactId>spring-boot</artifactId></dependencies></project>",
        );
        write(&root, "svc/mvnw", "#!/bin/sh\n");
        // 纯库工程（没有框架、没有 mainClass）不猜。
        write(&root, "lib-pom/pom.xml", "<project><artifactId>plain-lib</artifactId></project>");
        write(
            &root,
            "gradle-app/build.gradle.kts",
            "plugins { id(\"org.springframework.boot\") }\n",
        );
        write(&root, "gradle-app/build.gradle", "plugins { id(\"org.springframework.boot\") }\nrootProject.name = \"gradle-svc\"\n");

        let outcome = detect_targets(&root, NodePackageManager::Npm);
        let svc = outcome
            .targets
            .iter()
            .find(|t| t.rel_dir == "svc")
            .expect("spring-boot 目标");
        assert_eq!(svc.command, "./mvnw spring-boot:run");
        // 父工程的 artifactId 不能被当成本项目名。
        assert_eq!(svc.label, "order-service");
        assert!(!outcome.targets.iter().any(|t| t.rel_dir == "lib-pom"));
        let gradle = outcome
            .targets
            .iter()
            .find(|t| t.rel_dir == "gradle-app")
            .expect("gradle 目标");
        assert_eq!(gradle.command, "gradle bootRun");
        assert_eq!(gradle.label, "gradle-svc");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn root_index_html_becomes_a_mini_app_target_and_labels_are_disambiguated() {
        let root = temp_root("mini");
        write(&root, "index.html", "<html></html>");
        // 同名包（Cargo 与 Node）用目录名区分。
        write(
            &root,
            "desktop-app/Cargo.toml",
            "[package]\nname = \"aiapp-desktop\"\n[workspace]\n[[bin]]\nname = \"aiapp-desktop\"\npath = \"src/main.rs\"\n",
        );
        write(
            &root,
            "shell/package.json",
            r#"{"name":"aiapp-desktop","scripts":{"dev":"tauri dev"}}"#,
        );

        let outcome = detect_targets(&root, NodePackageManager::Npm);
        let labels: Vec<&str> = outcome.targets.iter().map(|t| t.label.as_str()).collect();
        assert!(labels.contains(&"aiapp-desktop (desktop-app)"), "{labels:?}");
        assert!(labels.contains(&"aiapp-desktop (shell)"), "{labels:?}");
        // 同名时只加目录后缀：Cargo 目标不再有 `--release` 变体（那是面板下拉选的）。
        assert!(
            !labels.iter().any(|label| label.contains("--release")),
            "{labels:?}"
        );
        let mini = outcome
            .targets
            .iter()
            .find(|t| t.kind == RunTargetKind::MiniApp)
            .expect("小程序预览目标");
        assert!(mini.command.is_empty());
        assert_eq!(mini.rel_dir, "");
        // 小程序目标排在最后。
        assert_eq!(outcome.targets.last().map(|t| t.kind), Some(RunTargetKind::MiniApp));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cargo_package_yields_one_target_and_runs_in_its_own_directory() {
        // 虚拟 workspace 根不出目标：成员包各自一条 `cargo run`，运行目录是包自己的目录
        // （自动识别出来的），不是项目根。release 由面板上的配置下拉决定，不单列一条。
        let root = temp_root("cargo-single");
        write(
            &root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"services/sanfa-server\"]\n",
        );
        write(
            &root,
            "services/sanfa-server/Cargo.toml",
            "[package]\nname = \"sanfa-server\"\nversion = \"0.1.0\"\n",
        );
        write(&root, "services/sanfa-server/src/main.rs", "fn main() {}");

        let outcome = detect_targets(&root, NodePackageManager::Npm);
        assert_eq!(outcome.targets.len(), 1);
        let target = &outcome.targets[0];
        // 列表里只显示包名，命令统一是 `cargo run`。
        assert_eq!(target.label, "sanfa-server");
        assert_eq!(target.command, "cargo run");
        assert_eq!(target.id, "cargo|services/sanfa-server|cargo run");
        assert_eq!(target.rel_dir, "services/sanfa-server");
        // 运行目录 = 包目录，不是工作区根。
        assert_eq!(target.dir, root.join("services").join("sanfa-server"));
        assert_ne!(target.dir, root);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cargo_package_name_ignores_lib_and_workspace_sections() {
        let text = "[workspace]\n\n[workspace.package]\nname = \"not-me\"\n\n[lib]\nname = \"lib-name\"\n\n[package]\nname = \"real-name\"\n";
        assert_eq!(cargo_package_name(text).as_deref(), Some("real-name"));
        assert_eq!(cargo_package_name("[workspace]\nmembers = []\n"), None);
    }

    // ---------------------------------------------------------------------
    // 远程快照（ssh::remote_scan_script 的输出）
    // ---------------------------------------------------------------------

    /// 一份手写的远程快照：Cargo 包（包目录深一层）、Node 项目（缺 node_modules）、
    /// 根上的 index.html。
    fn sample_snapshot() -> String {
        let mut text = String::from("AIAPP_SNAP\n");
        text.push_str("AIAPP_F services/sanfa-server/Cargo.toml\n[package]\nname = \"sanfa_server\"\nAIAPP_EOF\n");
        text.push_str("AIAPP_P services/sanfa-server/src/main.rs\n");
        text.push_str("AIAPP_F web/package.json\n{\"name\":\"sanfa-admin\",\"scripts\":{\"dev\":\"vite\"}}\nAIAPP_EOF\n");
        text.push_str("AIAPP_P index.html\n");
        text
    }

    #[test]
    fn remote_snapshot_yields_the_same_targets_as_a_local_scan() {
        let outcome = detect_snapshot("/home/dev/app", &sample_snapshot(), NodePackageManager::Pnpm);
        let labels: Vec<&str> = outcome.targets.iter().map(|t| t.label.as_str()).collect();
        // 没有「预览小应用」：它是本地静态服务 + 内置 WebView，读不到远端文件。
        assert_eq!(labels, vec!["sanfa_server", "sanfa-admin"]);
        let commands: Vec<&str> = outcome.targets.iter().map(|t| t.command.as_str()).collect();
        assert_eq!(commands, vec!["cargo run", "pnpm dev"]);
        // 运行目录是远端主机上的包目录（不是 SSH 的工作区根）。
        assert_eq!(
            outcome.targets[0].dir.to_string_lossy(),
            "/home/dev/app/services/sanfa-server"
        );
        assert_eq!(outcome.targets[1].dir.to_string_lossy(), "/home/dev/app/web");
        // 快照里没有 node_modules → 带「安装」命令。
        assert_eq!(outcome.targets[1].install_command.as_deref(), Some("pnpm install"));
        assert!(outcome.error.is_none());
    }

    #[test]
    fn remote_snapshot_with_node_modules_skips_the_install_button() {
        let mut text = sample_snapshot();
        text.push_str("AIAPP_D web/node_modules\n");
        let outcome = detect_snapshot("/srv/app", &text, NodePackageManager::Npm);
        let web = outcome
            .targets
            .iter()
            .find(|t| t.rel_dir == "web")
            .expect("web target");
        assert_eq!(web.install_command, None);
        assert_eq!(web.command, "npm run dev");
    }

    #[test]
    fn parse_snapshot_reads_manifests_and_paths() {
        let snap = parse_snapshot(&sample_snapshot());
        assert!(snap.texts.contains_key("services/sanfa-server/Cargo.toml"));
        assert!(snap.paths.contains("services/sanfa-server/src/main.rs"));
        assert!(snap.paths.contains("index.html"));
        assert!(!snap.paths.contains("services/sanfa-server"));
        // manifest 内容里的引号与换行原样保留（后面按 JSON / TOML 解析）。
        assert!(snap
            .texts
            .get("web/package.json")
            .unwrap()
            .contains("\"scripts\""));
    }

    #[test]
    fn detect_remote_targets_reports_ssh_failure() {
        // 坏主机地址：ssh 直接失败 → 一份带 error 的空结果（不是 panic）。
        let remote = RemoteTarget {
            host_name: "bad".to_string(),
            host: crate::core::prefs::HostConfig {
                name: "bad".to_string(),
                host: "127.0.0.1".to_string(),
                port: 1,
                user: "nobody".to_string(),
                ..Default::default()
            },
            dir: "/tmp".to_string(),
            password: None,
        };
        let outcome = detect_remote_targets(&remote, NodePackageManager::Npm);
        assert!(outcome.targets.is_empty());
        assert!(outcome.error.is_some(), "SSH 失败应带 error 提示");
    }
}
