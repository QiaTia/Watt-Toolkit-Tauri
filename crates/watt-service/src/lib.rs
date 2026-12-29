//! watt-service：host-independent 应用服务层。
//!
//! 原 `src-tauri/src/commands/*` 的命令体全部下沉到这里：只依赖 8 个业务 crate，
//! **不依赖 `tauri` 与 `gpui`**，可独立 `cargo test`，也供 GPUI 原生壳（M2 起）直接调用。
//!
//! 约定：
//! - 每个命令对应 `AppServices` 上的一个 `async fn`（无状态的纯函数直接放在模块内导出），
//!   参数 / 返回值 DTO 与原命令完全一致（serde 字段名不变）。
//! - 事件（引擎状态、更新进度）由 [`events::EventBus`] 通过 `tokio::sync::watch` 广播，
//!   宿主（Tauri 过渡壳 / GPUI）各自订阅并转发到自己的事件循环。

pub mod accelerate;
pub mod app_info;
pub mod cert;
pub mod community_hosts;
pub mod engine;
pub mod events;
pub mod ip_pool;
pub mod logs;
pub mod migrate;
pub mod runtime_log;
pub mod settings;
pub mod state;
pub mod update;

pub use events::{EventBus, UpdateProgress};
pub use migrate::MigrationReport;
pub use state::AppServices;
