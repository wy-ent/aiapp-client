//! 版本与更新：检查更新的状态机、下载安装包与几个开关（设置 › 关于 › 版本与更新）。
//!
//! 检查与下载都跑在独立线程里（网络可能慢），结果经 channel 送回；界面靠一个
//! 200ms 的 ticker 轮询（有活干时才起，干完自己停），写法与 `app/run.rs`、
//! `app/lsp.rs` 的 ticker 一致。界面渲染见 `crate::views::update`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::*;

use crate::core::prefs;
use crate::core::update::{self, ReleaseInfo, UpdateChannel, UpdateSource};

use super::state::App;

/// ticker 多久醒一次。
const UPDATE_TICK_MS: u64 = 200;
/// 自动检查的间隔：启动那次之后，每 6 小时再查一次。
const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// 更新流程停在哪一步。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdatePhase {
    /// 还没查过。
    Idle,
    /// 正在查最新版本。
    Checking,
    /// 已经是最新版本。
    UpToDate,
    /// 有新版本可下（`UpdateState::release` 里是它）。
    Available,
    /// 正在下载安装包。
    Downloading,
    /// 下载完成（`UpdateState::downloaded` 里是文件）。
    Downloaded,
    /// 查 / 下失败，原因在 `UpdateState::error`。
    Failed,
}

/// 版本与更新的运行时状态（界面按它渲染）。
pub(crate) struct UpdateState {
    pub phase: UpdatePhase,
    /// 最近一次查到的最新版本（`Available` / `Downloading` / `Downloaded` 时有值）。
    pub release: Option<ReleaseInfo>,
    /// 失败原因。
    pub error: Option<String>,
    /// 上次检查完成的时刻（界面上显示「N 分钟前检查」）。
    pub last_check: Option<Instant>,
    /// 下载进度：已下字节数 / 总字节数（`0` = 总量未知）。
    pub progress: Arc<AtomicU64>,
    pub total: u64,
    /// 下载取消标志。
    cancel: Arc<AtomicBool>,
    /// 这个源实际用上了哪个（自动解析完的结果，界面上显示「当前走 CNB」）。
    pub source_used: Option<UpdateSource>,
    /// 下好的安装包路径。
    pub downloaded: Option<PathBuf>,
    check_rx: Option<Receiver<Result<ReleaseInfo, String>>>,
    download_rx: Option<Receiver<Result<PathBuf, String>>>,
    tick_active: bool,
    /// 后台线程里正在查 / 正在下：不重复起第二个。
    busy: bool,
}

impl UpdateState {
    pub(crate) fn new() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            release: None,
            error: None,
            last_check: None,
            progress: Arc::new(AtomicU64::new(0)),
            total: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            source_used: None,
            downloaded: None,
            check_rx: None,
            download_rx: None,
            tick_active: false,
            busy: false,
        }
    }

    /// 还有活在跑（ticker 该继续醒着）。
    fn needs_tick(&self) -> bool {
        self.check_rx.is_some() || self.download_rx.is_some()
    }

    /// 已下载的字节数（界面进度条用）。
    pub(crate) fn downloaded_bytes(&self) -> u64 {
        self.progress.load(Ordering::Relaxed)
    }

    /// 进度百分比（0–100）；总量未知时返回 `None`（界面画不确定进度）。
    pub(crate) fn percent(&self) -> Option<u32> {
        if self.total == 0 {
            return None;
        }
        let done = self.downloaded_bytes().min(self.total);
        Some((done * 100 / self.total) as u32)
    }
}

impl App {
    /// 点「检查更新」/ 启动时自动检查：后台线程查最新版本。
    pub(crate) fn update_check(&mut self, cx: &mut Context<Self>) {
        if self.update.busy {
            return;
        }
        self.update.phase = UpdatePhase::Checking;
        self.update.error = None;
        let source = self.prefs.update_source;
        let channel = self.prefs.update_channel;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = update::latest(source, channel);
            let _ = tx.send(result);
        });
        self.update.check_rx = Some(rx);
        self.update.busy = true;
        self.ensure_update_ticker(cx);
        cx.notify();
    }

    /// 启动后的一次自动检查（开关在设置里）。
    pub(crate) fn update_auto_check_on_start(&mut self, cx: &mut Context<Self>) {
        if !self.prefs.update_auto_check {
            return;
        }
        self.update_check(cx);
    }

    /// 点「下载并安装」：把安装包下到 `<配置目录>/downloads`。
    pub(crate) fn update_start_download(&mut self, cx: &mut Context<Self>) {
        if self.update.busy {
            return;
        }
        let Some(release) = self.update.release.clone() else {
            return;
        };
        let dest = update::downloads_dir().join(&release.asset_name);
        self.update.cancel.store(false, Ordering::Relaxed);
        self.update.progress.store(0, Ordering::Relaxed);
        self.update.total = release.asset_size;
        self.update.error = None;
        self.update.phase = UpdatePhase::Downloading;
        let (tx, rx) = std::sync::mpsc::channel();
        let progress = self.update.progress.clone();
        let cancel = self.update.cancel.clone();
        let target = dest.clone();
        std::thread::spawn(move || {
            let result = update::download(&release, &target, progress, cancel).map(|()| target);
            let _ = tx.send(result);
        });
        self.update.download_rx = Some(rx);
        self.update.busy = true;
        self.ensure_update_ticker(cx);
        cx.notify();
    }

    /// 点「取消」：正在下的那个后台线程看到标志就杀掉 curl。
    pub(crate) fn update_cancel_download(&mut self, cx: &mut Context<Self>) {
        self.update.cancel.store(true, Ordering::Relaxed);
        cx.notify();
    }

    /// 打开下载目录。
    pub(crate) fn update_open_downloads_dir(&mut self, cx: &mut Context<Self>) {
        let dir = update::downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        super::shell::open_folder(&dir);
        cx.notify();
    }

    /// 打开下好的安装包所在的文件夹，并把它选中。
    pub(crate) fn update_reveal_downloaded(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.update.downloaded.clone() {
            super::shell::open_folder(path.parent().unwrap_or(path.as_path()));
        }
        cx.notify();
    }

    /// 打开下好的安装包本身（macOS 挂载 dmg / Windows 直接跑起来 / Linux 打开目录）。
    pub(crate) fn update_open_downloaded(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.update.downloaded.clone() else {
            return;
        };
        super::shell::open_folder(&path);
        cx.notify();
    }

    /// 换下载源：立刻落盘；已经查过的话按新源重新查一遍。
    pub(crate) fn set_update_source(&mut self, source: UpdateSource, cx: &mut Context<Self>) {
        if self.prefs.update_source == source {
            return;
        }
        self.prefs.update_source = source;
        let _ = prefs::save_prefs(&self.prefs);
        // 之前查到的结果属于旧的那个源，换源后重新查，免得「当前走 CNB」还写着 GitHub。
        if matches!(
            self.update.phase,
            UpdatePhase::Available | UpdatePhase::UpToDate | UpdatePhase::Failed
        ) {
            self.update.release = None;
            self.update_check(cx);
            return;
        }
        cx.notify();
    }

    /// 换更新通道（稳定版 / 预发布）。
    pub(crate) fn set_update_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        if self.prefs.update_channel == channel {
            return;
        }
        self.prefs.update_channel = channel;
        let _ = prefs::save_prefs(&self.prefs);
        if matches!(
            self.update.phase,
            UpdatePhase::Available | UpdatePhase::UpToDate | UpdatePhase::Failed
        ) {
            self.update.release = None;
            self.update_check(cx);
            return;
        }
        cx.notify();
    }

    /// 开关「启动后自动检查」。
    pub(crate) fn set_update_auto_check(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.prefs.update_auto_check == on {
            return;
        }
        self.prefs.update_auto_check = on;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    /// ticker：查 / 下在跑时才起，跑完自己停。
    pub(crate) fn ensure_update_ticker(&mut self, cx: &mut Context<Self>) {
        if self.update.tick_active || !self.update.needs_tick() {
            return;
        }
        self.update.tick_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(UPDATE_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        this.update_tick(cx);
                        if this.update.needs_tick() {
                            true
                        } else {
                            this.update.tick_active = false;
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

    fn update_tick(&mut self, cx: &mut Context<Self>) {
        if let Some(rx) = self.update.check_rx.take() {
            match rx.try_recv() {
                Ok(Ok(release)) => {
                    let current = update::current_version();
                    self.update.last_check = Some(Instant::now());
                    self.update.source_used = Some(release.source);
                    let newer = update::is_newer(&release.tag, &current);
                    self.update.release = Some(release);
                    self.update.phase = if newer {
                        UpdatePhase::Available
                    } else {
                        UpdatePhase::UpToDate
                    };
                }
                // 还没查完：把接收端放回去，下一轮再看。
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.update.check_rx = Some(rx);
                }
                Ok(Err(err)) => {
                    self.update.last_check = Some(Instant::now());
                    self.update.error = Some(err);
                    self.update.phase = UpdatePhase::Failed;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update.last_check = Some(Instant::now());
                    self.update.error = Some(
                        crate::ui::i18n::tr("检查更新失败", "Update check failed").to_string(),
                    );
                    self.update.phase = UpdatePhase::Failed;
                }
            }
        }
        if let Some(rx) = self.update.download_rx.take() {
            match rx.try_recv() {
                Ok(Ok(path)) => {
                    self.update.downloaded = Some(path);
                    self.update.phase = UpdatePhase::Downloaded;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.update.download_rx = Some(rx);
                }
                Ok(Err(err)) => {
                    self.update.error = Some(err);
                    self.update.phase = UpdatePhase::Failed;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update.error = Some(
                        crate::ui::i18n::tr("下载中断", "Download interrupted").to_string(),
                    );
                    self.update.phase = UpdatePhase::Failed;
                }
            }
        }
        if !self.update.needs_tick() {
            self.update.busy = false;
        }
        cx.notify();
    }

    /// 距离上次自动检查是不是已经过了间隔（给「每 6 小时一次」的定时用）。
    pub(crate) fn update_due(&self) -> bool {
        if !self.prefs.update_auto_check || self.update.busy {
            return false;
        }
        match self.update.last_check {
            None => true,
            Some(at) => at.elapsed() >= AUTO_CHECK_INTERVAL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_is_unknown_without_total() {
        let mut state = UpdateState::new();
        assert_eq!(state.percent(), None);
        state.total = 200;
        state.progress.store(50, Ordering::Relaxed);
        assert_eq!(state.percent(), Some(25));
        // 下超了也不超过 100%。
        state.progress.store(500, Ordering::Relaxed);
        assert_eq!(state.percent(), Some(100));
    }
}
