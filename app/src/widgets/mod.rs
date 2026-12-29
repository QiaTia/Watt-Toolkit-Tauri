//! M3 通用组件薄封装。
//!
//! M3 先落地二次确认（`confirm`）与轻提示（`toast`，对齐 antd `message.*`）；
//! `table.rs` / `form.rs` 等更强业务耦合的封装在 M4 首个真实页面（IpPool / Settings）
//! 落地时按其实际需要沉淀，避免此处凭空设计 API。

pub mod confirm;
pub mod toast;
