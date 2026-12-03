//! License lifecycle email notifications (SMTP).
//!
//! Configured entirely through environment variables so the standalone/team
//! server does not need a settings UI:
//! - `SMTP_HOST`, `SMTP_PORT` (default 465), `SMTP_USER`, `SMTP_PASS`
//! - `SMTP_FROM` (default: SMTP_USER)
//! - `LICENSE_NOTIFY_EMAIL` (comma-separated recipients)
//!
//! Notifications are de-duplicated through the `license_notifications` table.

use std::sync::Arc;
use std::time::Duration;

use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::license;
use crate::AppState;

pub struct MailConfig {
    host: String,
    port: u16,
    user: String,
    pass: String,
    from: Mailbox,
    to: Vec<Mailbox>,
}

impl MailConfig {
    pub fn from_env() -> Option<Self> {
        let host = std::env::var("SMTP_HOST").ok()?.trim().to_string();
        if host.is_empty() {
            return None;
        }
        let port = std::env::var("SMTP_PORT")
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
            .unwrap_or(465);
        let user = std::env::var("SMTP_USER").unwrap_or_default();
        let pass = std::env::var("SMTP_PASS").unwrap_or_default();
        let from_raw = std::env::var("SMTP_FROM")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| user.clone());
        let from: Mailbox = from_raw.parse().ok()?;
        let to: Vec<Mailbox> = std::env::var("LICENSE_NOTIFY_EMAIL")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .filter_map(|v| v.parse::<Mailbox>().ok())
            .collect();
        if to.is_empty() {
            return None;
        }
        Some(Self { host, port, user, pass, from, to })
    }

    async fn send(&self, subject: &str, body: &str) -> Result<(), String> {
        let mut builder = Message::builder().from(self.from.clone()).subject(subject);
        for recipient in &self.to {
            builder = builder.to(recipient.clone());
        }
        let email = builder
            .body(body.to_string())
            .map_err(|e| format!("build mail: {e}"))?;

        let mut transport = AsyncSmtpTransport::<Tokio1Executor>::relay(&self.host)
            .map_err(|e| format!("smtp relay: {e}"))?
            .port(self.port);
        if !self.user.is_empty() {
            transport = transport.credentials(Credentials::new(
                self.user.clone(),
                self.pass.clone(),
            ));
        }
        transport
            .build()
            .send(email)
            .await
            .map_err(|e| format!("send mail: {e}"))?;
        Ok(())
    }
}

/// Spawn the hourly license reminder loop.
pub fn spawn_license_notifier(state: Arc<AppState>) {
    if MailConfig::from_env().is_none() {
        eprintln!("[mail] SMTP not configured; license reminders disabled");
        return;
    }
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3600));
        loop {
            ticker.tick().await;
            notify_once(&state).await;
        }
    });
}

fn format_date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "-".to_string())
}

async fn notify_once(state: &AppState) {
    let status = license::status(&state.data_dir);
    if status.expire_at <= 0 {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let days = (status.expire_at - now).div_euclid(86400);
    let event = match days {
        7 => "expiring_7d",
        1 => "expiring_1d",
        0 => "expired",
        -7 => "expired_7d",
        -23 => "retention_7d",
        _ => return,
    };
    let key = format!("{}:{}:{}", status.company, status.expire_at, event);
    if state.db.has_notification(&key).await {
        return;
    }
    let Some(mailer) = MailConfig::from_env() else {
        return;
    };
    let expiry = format_date(status.expire_at);
    let (subject, body) = match event {
        "expiring_7d" => (
            "aiapp 团队版将在 7 天后到期 / Team edition expires in 7 days",
            format!(
                "{} 的 aiapp 团队版将于 {} 到期。\n\n请在到期前完成续费或导出数据：\n1. 管理员可在「设置 → 数据迁移」导出迁移包；\n2. 到期后系统转为只读，导出仍然可用；\n3. 续费后写入立即恢复。\n\nTeam edition for {} expires on {}. Renew or export before then.\n",
                status.company, expiry, status.company, expiry
            ),
        ),
        "expiring_1d" => (
            "aiapp 团队版将在明天到期 / Team edition expires tomorrow",
            format!(
                "{} 的 aiapp 团队版将于 {} 到期。请今天完成续费或导出数据。\n\nTeam edition for {} expires on {}. Renew or export today.\n",
                status.company, expiry, status.company, expiry
            ),
        ),
        "expired" => (
            "aiapp 团队版已到期 / Team edition expired",
            format!(
                "{} 的 aiapp 团队版已于 {} 到期，系统已转为只读。\n\n导出和登录仍然可用；续费后立即恢复写入。\n\nTeam edition for {} expired on {} and is now read-only. Export and login remain available.\n",
                status.company, expiry, status.company, expiry
            ),
        ),
        "expired_7d" => (
            "aiapp 团队版到期已 7 天 / 7 days since expiry",
            format!(
                "{} 的 aiapp 团队版已到期 7 天。请尽快导出数据或续费，保留期结束后数据将进入归档。\n\n7 days have passed since {} expired. Export or renew before retention ends.\n",
                status.company, status.company
            ),
        ),
        _ => (
            "aiapp 数据保留期即将结束 / Retention ends soon",
            format!(
                "{} 的 aiapp 团队版数据保留期将在 7 天后结束。请立即导出数据或续费。\n\nData retention for {} ends in 7 days. Export or renew now.\n",
                status.company, status.company
            ),
        ),
    };
    match mailer.send(subject, &body).await {
        Ok(()) => {
            state.db.mark_notification(&key).await;
            eprintln!("[mail] sent {event} to {} recipient(s)", mailer.to.len());
        }
        Err(e) => eprintln!("[mail] {event} failed: {e}"),
    }
}
