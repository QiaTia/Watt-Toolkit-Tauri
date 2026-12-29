//! 事件总线：宿主无关的引擎状态 / 更新进度广播。
//!
//! 原实现由 Tauri `AppHandle::emit` 直接推给 WebView；下沉后改用 `tokio::sync::watch`，
//! 宿主侧订阅后各自转发（Tauri：`app.emit`；GPUI：`cx.spawn` 内 `cx.notify()`）。

use serde::Serialize;
use tokio::sync::watch;

/// 更新下载/安装进度（事件载荷，同时用于前端序列化）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    /// downloading | installing
    pub stage: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// 事件总线
#[derive(Debug)]
pub struct EventBus {
    /// 每次引擎状态变更 +1（订阅方按 `changed()` 感知，不关心具体值）
    engine_state: watch::Sender<u64>,
    /// 最近一次更新进度（None = 尚无进度）
    update_progress: watch::Sender<Option<UpdateProgress>>,
}

impl EventBus {
    pub fn new() -> Self {
        let (engine_state, _) = watch::channel(0u64);
        let (update_progress, _) = watch::channel(None);
        Self {
            engine_state,
            update_progress,
        }
    }

    /// 引擎状态变更：通知订阅方（托盘文案 / 面板状态刷新）
    pub fn notify_engine_state(&self) {
        self.engine_state
            .send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// 订阅引擎状态变更：初始值视为已读，首次 `changed().await` 等待下一次通知
    pub fn subscribe_engine_state(&self) -> watch::Receiver<u64> {
        self.engine_state.subscribe()
    }

    /// 发布更新进度（下载分片 / 进入安装阶段）
    pub fn notify_update_progress(&self, progress: UpdateProgress) {
        let _ = self.update_progress.send(Some(progress));
    }

    /// 订阅更新进度
    pub fn subscribe_update_progress(&self) -> watch::Receiver<Option<UpdateProgress>> {
        self.update_progress.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn engine_state_notifies_subscribers() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe_engine_state();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), rx.changed())
                .await
                .is_err(),
            "初始值应视为已读，不应立刻触发 changed()"
        );
        bus.notify_engine_state();
        tokio::time::timeout(std::time::Duration::from_millis(200), rx.changed())
            .await
            .expect("应收到引擎状态通知")
            .expect("channel 不应关闭");
    }

    #[tokio::test]
    async fn update_progress_is_broadcast() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe_update_progress();
        assert_eq!(*rx.borrow_and_update(), None);
        bus.notify_update_progress(UpdateProgress {
            stage: "downloading",
            downloaded: 10,
            total: Some(100),
        });
        rx.changed().await.expect("应收到进度通知");
        let p = rx.borrow_and_update().clone().expect("进度不应为空");
        assert_eq!(p.stage, "downloading");
        assert_eq!(p.downloaded, 10);
        assert_eq!(p.total, Some(100));
    }
}
