//! Watt Toolkit GPUI 原生壳库入口。
//!
//! 二进制入口在 `main.rs`；这里把模块公开出来，供集成测试（`tests/`）在无头窗口里
//! 直接驱动 `Shell` 等视图。所有模块都是 binary crate 与测试共享的同一份实现。

// rust-i18n 需要把生成代码放在 crate 根（`t!` 宏展开为 `crate::_rust_i18n_t!`），
// 因此初始化宏必须在 lib.rs 根调用，语言包位于 `app/locales/*.json`。
rust_i18n::i18n!("locales", fallback = "zh-Hans");

pub mod assets;
pub mod i18n;
pub mod platform;
pub mod services;
pub mod shell;
pub mod single_instance;
pub mod theme;
pub mod tray;
pub mod ui_state;
pub mod update;
pub mod views;
pub mod widgets;
