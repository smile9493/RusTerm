//! ShellView 顶部标题栏、标签条、底部状态栏与全局快捷键分发。

use gpui_kit::component::TitleBar;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    App, Context, FontWeight, IntoElement, KeyDownEvent, ParentElement, SharedString, Styled,
    Window, div, px,
};
use rus_term_view_logic::model::TabTitleMode;
use rus_term_view_logic::split_layout::{NavDir, SplitDir};

use crate::session_controller::PanePhase;
use crate::tabs::{TabEntry, render_tab_bar};
use crate::theme::color;

use super::ShellView;

impl ShellView {
    pub fn title_bar(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        TitleBar::new()
            .h(px(44.))
            .bg(color(&pal.layer_strong))
            .border_b_1()
            .border_color(color(&pal.stroke_strong))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("toggle-sidebar")
                            .label(if self.sidebar_visible {
                                "侧栏 ◀"
                            } else {
                                "侧栏 ▶"
                            })
                            .compact()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_visible = !this.sidebar_visible;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_sm()
                            .text_color(color(&pal.ink))
                            .child("RusTerm"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(&pal.ink3))
                            .child("原生多会话工作区"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("toggle-quick-bar")
                            .label("快速连接")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.connect_bar_visible = !this.connect_bar_visible;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("toggle-auto-reconnect")
                            .label(if self.settings.auto_reconnect {
                                "自动重连：开"
                            } else {
                                "自动重连：关"
                            })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.auto_reconnect = !this.settings.auto_reconnect;
                                this.persist_settings_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("toggle-title-mode")
                            .label(match self.settings.tab_title_mode {
                                TabTitleMode::Osc => "标题：OSC",
                                TabTitleMode::Profile => "标题：连接名",
                            })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.tab_title_mode = match this.settings.tab_title_mode {
                                    TabTitleMode::Osc => TabTitleMode::Profile,
                                    TabTitleMode::Profile => TabTitleMode::Osc,
                                };
                                this.persist_settings_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("split-row-btn")
                            .label("左右分屏")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.split_active_pane(SplitDir::Row, window, cx);
                            })),
                    )
                    .child(
                        Button::new("split-col-btn")
                            .label("上下分屏")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.split_active_pane(SplitDir::Col, window, cx);
                            })),
                    )
                    .child(
                        Button::new("toggle-theme")
                            .label(if self.dark { "浅色" } else { "深色" })
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dark = !this.dark;
                                this.settings.theme_mode =
                                    Some(if this.dark { "dark" } else { "light" }.into());
                                this.persist_settings_now();
                                this.apply_settings_to_terminals(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("toggle-snippets-panel")
                            .label("片段")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_right_panel(super::RightPanelKind::Snippets, cx);
                            })),
                    )
                    .child(
                        Button::new("toggle-history-panel")
                            .label("历史")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_right_panel(super::RightPanelKind::History, cx);
                            })),
                    )
                    .child(
                        Button::new("open-settings-btn")
                            .label("设置")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_settings_overlay(window, cx);
                            })),
                    )
                    .child(
                        Button::new("lock-workspace-btn")
                            .label("锁屏")
                            .compact()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lock_workspace(window, cx);
                            })),
                    ),
            )
    }

    pub fn tab_strip_bar(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let entries: Vec<TabEntry> = self
            .tabs
            .tabs
            .iter()
            .map(|t| {
                let connected = self.controller.is_tab_connected(&t.id);
                let connecting = self
                    .controller
                    .tabs
                    .get(&t.id)
                    .is_some_and(|tc| tc.connecting);
                let osc = t.osc_titles.get(&t.active_pane_key).cloned().or_else(|| {
                    self.terminals
                        .get(&t.active_pane_key)
                        .map(|term| term.read(cx).title().to_string())
                });
                TabEntry {
                    id: t.id.clone(),
                    profile_name: t.profile.name.clone(),
                    custom_title: t.custom_title.clone(),
                    group_tag: t.group_tag.clone(),
                    osc_title: osc,
                    connected,
                    connecting,
                }
            })
            .collect();
        let actions = self.tab_actions(cx);
        div()
            .h(px(36.))
            .w_full()
            .flex()
            .items_center()
            .bg(color(&pal.layer_strong))
            .border_b_1()
            .border_color(color(&pal.stroke))
            .child(div().flex_1().min_w(px(0.)).h_full().child(render_tab_bar(
                &entries,
                self.tabs.active_tab_id().as_deref(),
                self.settings.tab_title_mode,
                self.settings.tab_group_tags,
                pal,
                actions,
            )))
            .into_any_element()
    }

    pub fn status_bar(&self, pal: &rus_term_view_logic::Palette, cx: &App) -> impl IntoElement {
        let active = self.tabs.active_tab();
        let mut size_text = String::from("80×24");
        let mut rtt_text = String::from("RTT -");
        let mut state_text = String::from("未连接");
        if let Some(tab) = active {
            if let Some(term) = self.terminals.get(&tab.active_pane_key) {
                let g = term.read(cx).grid_size;
                size_text = format!("{}×{}", g.cols, g.rows);
            }
            if let Some(p) = self.controller.panes.get(&tab.active_pane_key) {
                state_text = match &p.phase {
                    PanePhase::Open => "已连接".into(),
                    PanePhase::Connecting => "连接中…".into(),
                    PanePhase::Disconnected(_) => "已断线".into(),
                    PanePhase::Exited => "Shell 已退出".into(),
                    PanePhase::Failed(_) => "连接失败".into(),
                };
            }
            let rtt = self
                .controller
                .panes
                .get(&tab.active_pane_key)
                .and_then(|p| p.rtt_ms)
                .or_else(|| self.controller.tabs.get(&tab.id).and_then(|t| t.rtt_ms));
            if let Some(r) = rtt {
                rtt_text = format!("RTT {r} ms");
            }
        }
        let left = self.error.clone().unwrap_or_else(|| self.status.clone());
        div()
            .h(px(28.))
            .px(px(14.))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(color(&pal.stroke))
            .bg(color(&pal.layer))
            .text_xs()
            .text_color(color(&pal.ink3))
            .child(div().child(SharedString::from(left)))
            .child(div().child(format!(
                "{state_text} · {size_text} · {rtt_text} · {} 标签",
                self.tabs.tabs.len()
            )))
    }

    pub fn handle_workspace_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        if self.lock_state.locked {
            let m = ev.keystroke.modifiers;
            if ev.keystroke.key.as_str() == "l" && m.control && m.shift && !m.alt {
                cx.stop_propagation();
                self.unlock_workspace(window, cx);
            }
            return;
        }
        let k = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if m.control && m.shift && k == "l" && !m.alt {
            cx.stop_propagation();
            self.lock_workspace(window, cx);
            return;
        }
        if self.settings_view.open {
            if k == "escape" {
                cx.stop_propagation();
                self.close_settings_overlay(cx);
                return;
            }
            if !(m.control && !m.alt && !m.shift && k == ",") {
                return;
            }
        }
        if self.right_panels.cross_history.is_some() && k == "escape" {
            cx.stop_propagation();
            self.close_cross_history_search(cx);
            return;
        }
        if m.control && m.alt {
            if k == "h" {
                cx.stop_propagation();
                self.open_cross_history_search(window, cx);
                return;
            }
            if self.dispatch_snippet_shortcut(ev, cx) {
                cx.stop_propagation();
                return;
            }
        }
        if m.control && m.shift {
            match k {
                "d" => {
                    cx.stop_propagation();
                    self.split_active_pane(SplitDir::Row, window, cx);
                    return;
                }
                "e" => {
                    cx.stop_propagation();
                    self.split_active_pane(SplitDir::Col, window, cx);
                    return;
                }
                "t" => {
                    cx.stop_propagation();
                    self.reopen_closed_tab(window, cx);
                    return;
                }
                "b" => {
                    cx.stop_propagation();
                    self.sidebar_visible = !self.sidebar_visible;
                    cx.notify();
                    return;
                }
                "l" => {
                    cx.stop_propagation();
                    self.lock_workspace(window, cx);
                    return;
                }
                _ => {}
            }
        }
        if self.settings_view.open && k == "escape" {
            cx.stop_propagation();
            self.close_settings_overlay(cx);
            return;
        }
        if m.control && !m.alt && !m.shift && k == "," {
            cx.stop_propagation();
            self.toggle_settings_overlay(window, cx);
            return;
        }
        if m.control && !m.alt && k == "tab" {
            cx.stop_propagation();
            self.cycle_tab(if m.shift { -1 } else { 1 }, window, cx);
            return;
        }
        if m.alt && !m.control {
            let nav = match k {
                "left" => Some(NavDir::Left),
                "right" => Some(NavDir::Right),
                "up" => Some(NavDir::Up),
                "down" => Some(NavDir::Down),
                _ => None,
            };
            if let Some(dir) = nav {
                cx.stop_propagation();
                self.navigate_active_pane(dir, window, cx);
                return;
            }
            if k == "enter" {
                cx.stop_propagation();
                self.toggle_maximize_active(cx);
            }
        }
    }
}
