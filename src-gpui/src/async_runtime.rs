//! GPUI 前台与 rus-term-core 后台 Tokio 线程之间的事件桥接与 ≤16ms 合批刷新。

use std::time::Duration;

use gpui_kit::{App, AsyncApp};
use rus_term_core::CoreEvent;

/// 前台事件处理回调：每批按 ≤16ms 合并调用一次，避免逐字节刷新。
pub trait CoreEventSink: 'static {
    fn on_core_events(&mut self, events: Vec<CoreEvent>, cx: &mut App);
}

impl<T: Fn(Vec<CoreEvent>, &mut App) + 'static> CoreEventSink for T {
    fn on_core_events(&mut self, events: Vec<CoreEvent>, cx: &mut App) {
        self(events, cx);
    }
}

/// 启动 CoreHandle 的事件合批泵（Tokio 后台线程产生事件，GPUI 前台按帧消费）。
pub fn spawn_core_event_loop<F>(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    mut sink: F,
    cx: &mut App,
) where
    F: CoreEventSink,
{
    cx.spawn(async move |app: &mut AsyncApp| {
        loop {
            let Some(first) = rx.recv().await else {
                break;
            };
            let mut batch = vec![first];
            drain_batch(&mut rx, app, &mut batch).await;
            app.update(|cx| sink.on_core_events(std::mem::take(&mut batch), cx));
        }
    })
    .detach();
}

/// 在 16ms 窗口内持续排空事件（单批上限 512 条防止饥饿）。
async fn drain_batch(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    app: &AsyncApp,
    batch: &mut Vec<CoreEvent>,
) {
    let timer = app.background_executor().timer(Duration::from_millis(16));
    tokio::pin!(timer);
    loop {
        tokio::select! {
            biased;
            () = &mut timer => break,
            next = rx.recv() => match next {
                Some(ev) => batch.push(ev),
                None => break,
            },
        }
        if batch.len() >= 512 {
            break;
        }
    }
}
