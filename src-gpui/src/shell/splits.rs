//! 二叉树分屏动作与回调：新建分屏、共享连接开 PTY、分隔线比例更新、几何导航、最大化与尺寸同步。

use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, Context, IntoElement, ParentElement, Styled, Window, div, px,
};
use rus_term_view_logic::model::new_uuid_v4;
use rus_term_view_logic::split_layout::{NavDir, SplitDir, find_neighbor, layout_rects};

use super::ShellView;
use crate::session_controller::PanePhase;
use crate::split_view::{SplitCallbacks, SplitRenderContext};

#[derive(Clone)]
struct DeferredShellRunner {
    weak: gpui_kit::WeakEntity<ShellView>,
    win: gpui_kit::AnyWindowHandle,
}

impl DeferredShellRunner {
    fn run(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut ShellView, &mut Window, &mut Context<ShellView>) + 'static,
    ) {
        let weak = self.weak.clone();
        let win = self.win;
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                if let Some(v) = weak.upgrade() {
                    v.update(cx, |this, cx| f(this, window, cx));
                }
            });
        });
    }
}

impl ShellView {
    pub fn split_active_pane(
        &mut self,
        dir: SplitDir,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        let tab_id = tab.id.clone();
        let anchor = tab.active_pane_key.clone();
        let new_pane = new_uuid_v4();
        if !self.tabs.split_pane_in(&tab_id, &anchor, dir, &new_pane) {
            return;
        }
        if let Some(t) = self.tabs.tabs.iter_mut().find(|t| t.id == tab_id) {
            t.maximized_pane = None;
        }
        self.ensure_terminal(&new_pane, cx);
        self.focus_pane(&new_pane, window, cx);
        let (cols, rows) = self
            .terminals
            .get(&new_pane)
            .map(|t| {
                let g = t.read(cx).grid_size;
                (g.cols, g.rows)
            })
            .unwrap_or((120, 30));
        self.split_new_pane_in_tab(&tab_id, &new_pane, cols, rows, cx);
        self.schedule_persist_workspace();
        cx.notify();
    }

    pub(crate) fn split_new_pane_in_tab(
        &mut self,
        tab_id: &str,
        new_pane: &str,
        cols: u16,
        rows: u16,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.profile.clone())
        else {
            return;
        };
        let secret = self.controller.secret_for(&profile).map(str::to_string);
        let (cid, generation, need_connect) = self.controller.ensure_tab_connection(tab_id, None);
        self.controller.pending_close_panes.remove(new_pane);
        let pty_id = self
            .controller
            .prepare_pane_pty(new_pane, tab_id, generation);
        if let Some(term) = self.terminals.get(new_pane) {
            term.update(cx, |t, _| t.pending_session_id = Some(pty_id.clone()));
        }
        let core = self.controller.core.clone();
        let weak = cx.weak_entity();
        let tid = tab_id.to_string();
        let pid = new_pane.to_string();
        cx.spawn(async move |_this, app| {
            if need_connect {
                let params = crate::session_controller::build_conn_open_params(
                    &cid,
                    &profile,
                    secret.as_deref(),
                );
                if let Err(err) = core.connection_open(params).await {
                    let _ = weak.update(app, |this, cx| {
                        this.status = format!("分屏连接失败：{err}");
                        this.controller.handle_tab_connect_error(&tid, &err);
                        this.maybe_schedule_auto_reconnect(&tid, Some(&err), cx);
                        cx.notify();
                    });
                    return;
                }
            }
            let params = crate::session_controller::build_pane_pty_params(
                &cid,
                &profile,
                secret.as_deref(),
                cols,
                rows,
            );
            match core.pty_open(&pty_id, params).await {
                Ok(info) => {
                    let _ = weak.update(app, |this, cx| {
                        if this.controller.is_pane_pty_current(&pid, &pty_id) {
                            this.on_pane_pty_ready(&tid, &pid, &info.id, cx);
                        } else {
                            let _ = core.pty_close(&info.id);
                        }
                    });
                }
                Err(err) => {
                    let _ = weak.update(app, |this, cx| {
                        this.controller
                            .handle_pane_open_failed(&pid, generation, &err);
                        this.status = format!("分屏打开 PTY 失败：{err}");
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn split_callbacks(&self, cx: &Context<Self>) -> SplitCallbacks {
        let runner = DeferredShellRunner {
            weak: cx.weak_entity(),
            win: self.window_handle,
        };
        SplitCallbacks {
            on_divider_change: {
                let runner = runner.clone();
                Arc::new(move |path: Vec<usize>, ratio: f32, cx: &mut App| {
                    runner.run(cx, move |this, window, cx| {
                        if let Some(tab_id) = this.tabs.active_tab_id()
                            && this.tabs.set_ratio(&tab_id, &path, ratio)
                        {
                            this.schedule_persist_workspace();
                            cx.notify();
                        }
                        this.check_grid_resize(window, cx);
                    });
                })
            },
            on_pane_focus: {
                let runner = runner.clone();
                Arc::new(move |pane_id: String, _window: &mut Window, cx: &mut App| {
                    runner.run(cx, move |this, window, cx| {
                        this.focus_pane(&pane_id, window, cx)
                    });
                })
            },
            on_close_pane: {
                let runner = runner.clone();
                Arc::new(move |pane_id: String, _window: &mut Window, cx: &mut App| {
                    runner.run(cx, move |this, window, cx| {
                        this.close_pane_internal(&pane_id, cx);
                        this.focus_fallback(window, cx);
                    });
                })
            },
            on_toggle_maximize: {
                Arc::new(move |_window: &mut Window, cx: &mut App| {
                    runner.run(cx, |this, _window, cx| this.toggle_maximize_active(cx));
                })
            },
        }
    }

    pub fn focus_fallback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_tab() {
            let ap = tab.active_pane_key.clone();
            self.focus_pane(&ap, window, cx);
        }
    }

    pub(crate) fn check_grid_resize(&mut self, _window: &mut Window, cx: &mut App) {
        let mut ptys_to_resize = Vec::new();
        for (pid, term) in &self.terminals {
            let sz = term.read(cx).grid_size;
            let prev = self.last_grid.get(pid).copied();
            if prev != Some((sz.cols, sz.rows)) {
                self.last_grid.insert(pid.clone(), (sz.cols, sz.rows));
                if let Some(sid) = self
                    .controller
                    .panes
                    .get(pid)
                    .filter(|p| matches!(p.phase, PanePhase::Open))
                    .and_then(|p| p.session_id.clone())
                {
                    ptys_to_resize.push((sid, sz.cols, sz.rows));
                }
            }
        }
        for (sid, cols, rows) in ptys_to_resize {
            let _ = self
                .controller
                .core
                .pty_resize(&sid, u32::from(cols), u32::from(rows));
        }
    }

    pub fn navigate_active_pane(
        &mut self,
        dir: NavDir,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        if tab.maximized_pane.is_some() {
            return;
        }
        let rects = layout_rects(&tab.layout);
        if let Some(next) = find_neighbor(&rects, &tab.active_pane_key, dir) {
            self.focus_pane(&next, window, cx);
        }
    }

    pub fn toggle_maximize_active(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.maximized_pane = if tab.maximized_pane.is_some() {
                None
            } else {
                Some(tab.active_pane_key.clone())
            };
            cx.notify();
        }
    }

    pub(crate) fn render_workspace_body(
        &mut self,
        _pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        if self.tabs.tabs.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(px(24.))
                .text_sm()
                .child("暂无打开的标签 · 从左侧连接列表选择主机，或在上方快速连接栏新建标签")
                .into_any_element();
        }
        let Some(tab) = self.tabs.active_tab() else {
            return div().flex_1().into_any_element();
        };
        let active_pane = tab.active_pane_key.clone();
        let mut pane_labels = std::collections::HashMap::new();
        let mut pane_status = std::collections::HashMap::new();
        for pid in tab.leaves() {
            let label = self
                .controller
                .panes
                .get(&pid)
                .and_then(|p| p.tmux_session_name.clone())
                .map(|s| format!("{} [{s}]", tab.profile.name))
                .unwrap_or_else(|| tab.profile.name.clone());
            pane_labels.insert(pid.clone(), label);
            let st = self
                .controller
                .panes
                .get(&pid)
                .map(|p| match &p.phase {
                    PanePhase::Connecting => "连接中".to_string(),
                    PanePhase::Open => p
                        .rtt_ms
                        .map(|r| format!("{r}ms"))
                        .unwrap_or_else(|| "在线".into()),
                    PanePhase::Disconnected(_) => "断线".into(),
                    PanePhase::Exited => "已退出".into(),
                    PanePhase::Failed(_) => "失败".into(),
                })
                .unwrap_or_default();
            pane_status.insert(pid, st);
        }
        let callbacks = self.split_callbacks(cx);
        let ctx_render = SplitRenderContext {
            layout: &tab.layout,
            terminals: &self.terminals,
            pane_labels: &pane_labels,
            pane_status: &pane_status,
            active_pane_id: Some(&active_pane),
            maximized_pane: tab.maximized_pane.as_deref(),
            theme: &self.theme,
            dark: self.dark,
            bounds_cell: self.bounds_cell.clone(),
            drag_slot: self.drag_slot.clone(),
            callbacks: &callbacks,
        };
        crate::split_view::render_split_tree(&ctx_render)
    }
}
