//! 基础本地数据：偏好设置（`prefs.json`）与凭据存储（Keychain / 凭据文件）。
//!
//! 这里只放"每个模块都要用、但自身不依赖 UI"的本地配置层：两个模式（普通 /
//! 开发者）共用同一份配置，切换模式不会复制或重置任何数据。

pub mod credentials;
pub mod notify;
pub mod prefs;
