//! 基础本地数据：偏好设置（`prefs.json`）与凭据存储（Keychain / 凭据文件）。
//!
//! 这里只放"每个模块都要用、但自身不依赖 UI"的本地配置层：两个模式（普通 /
//! 开发者）共用同一份配置，切换模式不会复制或重置任何数据。
//!
//! [`team`] 是团队登录模式的组织服务客户端：只管调接口与解析响应，界面状态在
//! `crate::app::team_login`。

pub mod credentials;
pub mod crash;
pub mod market;
pub mod notify;
pub mod onboarding;
pub mod prefs;
pub mod process;
pub mod team;
pub mod update;
