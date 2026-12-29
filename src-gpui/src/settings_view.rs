//! 主窗口内五分区设置浮层：外观、终端、安全护栏、密钥与凭据、备份与恢复。
//! 修改即时持久化到当前原生数据目录 `settings.json` 并应用到所有活动终端窗格。

mod backup_tab;
mod keys_tab;
mod keys_tab_render;
mod tabs_render;

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, px,
};
use rus_term_core::auth::AgentStatus;
use rus_term_vault::SshConfigAlias;
use rus_term_view_logic::input_tracker::validate_guard_patterns;
use rus_term_view_logic::model::AppSettings;

use crate::ShellView;
use crate::theme::color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Terminal,
    Guardrails,
    Keys,
    Backup,
}

impl SettingsTab {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::Appearance, "外观"),
        (Self::Terminal, "终端"),
        (Self::Guardrails, "安全护栏"),
        (Self::Keys, "密钥与凭据"),
        (Self::Backup, "备份与恢复"),
    ];
}

pub struct SettingsState {
    pub open: bool,
    pub tab: SettingsTab,
    pub status: String,
    pub busy: bool,
    pub font_input: Entity<InputState>,
    pub font_size_input: Entity<InputState>,
    pub scrollback_input: Entity<InputState>,
    pub guard_input: Entity<TextareaState>,
    pub pin_input: Entity<InputState>,
    pub key_name_input: Entity<InputState>,
    pub key_pass_input: Entity<InputState>,
    pub deploy_host_input: Entity<InputState>,
    pub deploy_user_input: Entity<InputState>,
    pub deploy_port_input: Entity<InputState>,
    pub backup_pass_input: Entity<InputState>,
    pub backup_confirm_input: Entity<InputState>,
    pub restore_pass_input: Entity<InputState>,
    pub ssh_aliases: Vec<SshConfigAlias>,
    pub agent_status: Option<AgentStatus>,
    pub selected_deploy_key: Option<String>,
    pub selected_deploy_profile: Option<String>,
    pub confirm_deploy_once: bool,
    pub pending_restore_path: Option<PathBuf>,
    pub confirm_restore_once: bool,
    pub subs: Vec<Subscription>,
}

impl SettingsState {
    pub fn new(window: &mut Window, cx: &mut Context<ShellView>) -> Self {
        Self {
            open: false,
            tab: SettingsTab::Appearance,
            status: "所有设置即时保存并应用到所有终端窗格".into(),
            busy: false,
            font_input: cx
                .new(|cx| InputState::new(window, cx).placeholder("等宽字体，如 Cascadia Mono")),
            font_size_input: cx.new(|cx| InputState::new(window, cx).placeholder("13")),
            scrollback_input: cx.new(|cx| InputState::new(window, cx).placeholder("5000")),
            guard_input: cx.new(|cx| {
                let mut s = TextareaState::new(window, cx);
                s.set_auto_grow(4, 10, cx);
                s
            }),
            pin_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("4–16 位 PIN")
                    .masked(true)
            }),
            key_name_input: cx.new(|cx| InputState::new(window, cx).placeholder("密钥名称")),
            key_pass_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("私钥口令（可选）")
                    .masked(true)
            }),
            deploy_host_input: cx
                .new(|cx| InputState::new(window, cx).placeholder("目标主机 IP 或域名")),
            deploy_user_input: cx.new(|cx| InputState::new(window, cx).placeholder("用户名")),
            deploy_port_input: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
            backup_pass_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("备份口令（至少 4 位）")
                    .masked(true)
            }),
            backup_confirm_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("再次输入备份口令")
                    .masked(true)
            }),
            restore_pass_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("备份包口令")
                    .masked(true)
            }),
            ssh_aliases: Vec::new(),
            agent_status: None,
            selected_deploy_key: None,
            selected_deploy_profile: None,
            confirm_deploy_once: false,
            pending_restore_path: None,
            confirm_restore_once: false,
            subs: Vec::new(),
        }
    }
}

impl ShellView {
    pub fn toggle_settings_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock_state.locked {
            return;
        }
        if self.settings_view.open {
            self.close_settings_overlay(cx);
        } else {
            self.open_settings_overlay(SettingsTab::Appearance, window, cx);
        }
    }

    pub fn open_settings_overlay(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock_state.locked {
            return;
        }
        self.import_overlay = None;
        self.right_panels.cross_history = None;
        self.settings_view.open = true;
        self.settings_view.tab = tab;
        let settings = self.settings.clone();
        self.settings_view.font_input.update(cx, |st, cx| {
            st.set_value(settings.font_family.clone(), window, cx);
        });
        self.settings_view.font_size_input.update(cx, |st, cx| {
            st.set_value(format!("{}", settings.font_size), window, cx);
        });
        self.settings_view.scrollback_input.update(cx, |st, cx| {
            st.set_value(format!("{}", settings.scrollback), window, cx);
        });
        self.settings_view.guard_input.update(cx, |st, cx| {
            st.set_value(settings.command_guard_patterns.join("\n"), window, cx);
        });
        self.ensure_settings_subscriptions(cx);
        if tab == SettingsTab::Keys {
            self.refresh_ssh_config_aliases(cx);
            self.probe_agent_status_ui(cx);
        }
        cx.notify();
    }

    pub fn close_settings_overlay(&mut self, cx: &mut Context<Self>) {
        self.settings_view.open = false;
        self.settings_view.pending_restore_path = None;
        self.settings_view.confirm_restore_once = false;
        self.settings_view.confirm_deploy_once = false;
        self.clear_secret_setting_inputs(cx);
        cx.notify();
    }

    fn ensure_settings_subscriptions(&mut self, cx: &mut Context<Self>) {
        if !self.settings_view.subs.is_empty() {
            return;
        }
        let font_sub = cx.subscribe(
            &self.settings_view.font_input.clone(),
            |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_font_inputs(cx);
                }
            },
        );
        let size_sub = cx.subscribe(
            &self.settings_view.font_size_input.clone(),
            |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_font_inputs(cx);
                }
            },
        );
        let scroll_sub = cx.subscribe(
            &self.settings_view.scrollback_input.clone(),
            |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_scrollback_input(cx);
                }
            },
        );
        self.settings_view.subs = vec![font_sub, size_sub, scroll_sub];
    }

    fn commit_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = self.settings.sanitized();
        self.persist_settings_now();
        self.apply_settings_to_terminals(cx);
        cx.notify();
    }

    pub(crate) fn set_theme_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.settings.theme_mode = Some(mode.to_string());
        self.commit_settings(cx);
    }

    pub(crate) fn set_theme_name(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settings.theme_name = name.to_string();
        self.commit_settings(cx);
    }

    pub(crate) fn set_font_preset(&mut self, family: &str, cx: &mut Context<Self>) {
        self.settings.font_family = family.to_string();
        self.commit_settings(cx);
    }

    pub(crate) fn toggle_setting_bool(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "copy_on_select" => self.settings.copy_on_select = !self.settings.copy_on_select,
            "right_click_paste" => {
                self.settings.right_click_paste = !self.settings.right_click_paste;
            }
            "session_log_enabled" => {
                self.settings.session_log_enabled = !self.settings.session_log_enabled;
            }
            "osc52_enabled" => self.settings.osc52_enabled = !self.settings.osc52_enabled,
            "auto_reconnect" => self.settings.auto_reconnect = !self.settings.auto_reconnect,
            "highlight_enabled" => {
                self.settings.highlight_enabled = !self.settings.highlight_enabled;
            }
            _ => return,
        }
        self.commit_settings(cx);
    }

    pub(crate) fn apply_font_inputs_public(&mut self, cx: &mut Context<Self>) {
        self.apply_font_inputs(cx);
    }

    pub(crate) fn apply_scrollback_public(&mut self, cx: &mut Context<Self>) {
        self.apply_scrollback_input(cx);
    }

    fn apply_font_inputs(&mut self, cx: &mut Context<Self>) {
        let font = self
            .settings_view
            .font_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let size_raw = self
            .settings_view
            .font_size_input
            .read(cx)
            .value()
            .to_string();
        if let Ok(size) = size_raw.trim().parse::<f32>() {
            self.settings.font_size = size;
        }
        if !font.is_empty() {
            self.settings.font_family = font;
        }
        self.commit_settings(cx);
        self.settings_view.status = format!(
            "已应用字体 {} / {} px",
            self.settings.font_family, self.settings.font_size
        );
        cx.notify();
    }

    fn apply_scrollback_input(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_view
            .scrollback_input
            .read(cx)
            .value()
            .to_string();
        if let Ok(n) = raw.trim().parse::<usize>() {
            self.settings.scrollback = n;
            self.commit_settings(cx);
            self.settings_view.status = format!("回滚行数已设为 {}", self.settings.scrollback);
        } else {
            self.settings_view.status = "回滚行数请输入 500–50000 的整数".into();
        }
        cx.notify();
    }

    pub(crate) fn save_guard_patterns(&mut self, cx: &mut Context<Self>) {
        let text = self.settings_view.guard_input.read(cx).value().to_string();
        let patterns: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        if patterns.is_empty() {
            self.settings_view.status = "护栏规则至少保留一条正则表达式".into();
            cx.notify();
            return;
        }
        match validate_guard_patterns(&patterns) {
            Ok(()) => {
                self.settings.command_guard_patterns = patterns;
                self.commit_settings(cx);
                self.settings_view.status = "护栏正则校验通过，已即时生效".into();
            }
            Err(err) => self.settings_view.status = err,
        }
        cx.notify();
    }

    pub(crate) fn reset_default_guard_patterns(&mut self, cx: &mut Context<Self>) {
        self.settings.command_guard_patterns = AppSettings::default().command_guard_patterns;
        self.set_guard_input_deferred(self.settings.command_guard_patterns.join("\n"), cx);
        self.commit_settings(cx);
        self.settings_view.status = "已恢复默认护栏正则".into();
    }

    pub(crate) fn apply_pin_setting(&mut self, clear: bool, cx: &mut Context<Self>) {
        let pin = self.settings_view.pin_input.read(cx).value().to_string();
        let res = if clear {
            self.set_lock_pin(None, cx)
        } else {
            self.set_lock_pin(Some(pin.as_str()), cx)
        };
        match res {
            Ok(()) => {
                self.clear_pin_input_deferred(cx);
                self.settings_view.status = if clear {
                    "已清除锁屏 PIN（锁屏后可直接解锁）".into()
                } else {
                    "锁屏 PIN 已更新（与旧版 scrypt 格式兼容）".into()
                };
            }
            Err(e) => self.settings_view.status = e,
        }
        cx.notify();
    }

    pub fn render_settings_overlay(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.settings_view.open || self.lock_state.locked {
            return None;
        }
        let pal = self.theme.palette(self.dark).clone();
        let active = self.settings_view.tab;
        let nav = self.render_settings_nav(cx);

        let body = match active {
            SettingsTab::Appearance => self.render_appearance_tab(&pal, cx),
            SettingsTab::Terminal => self.render_terminal_tab(&pal, cx),
            SettingsTab::Guardrails => self.render_guardrails_tab(&pal, cx),
            SettingsTab::Keys => self.render_keys_tab(&pal, cx),
            SettingsTab::Backup => self.render_backup_tab(&pal, cx),
        };

        let card = div()
            .w(px(920.))
            .max_w(px(1080.))
            .h(px(680.))
            .max_h_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(color(&pal.dialog))
            .border_1()
            .border_color(color(&pal.stroke_strong))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_5()
                    .py_3()
                    .border_b_1()
                    .border_color(color(&pal.stroke))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("设置"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(color(&pal.ink2))
                                    .child(self.settings_view.status.clone()),
                            )
                            .child(
                                Button::new("settings-close-btn")
                                    .label("关闭 (Esc)")
                                    .compact()
                                    .outline()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_settings_overlay(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div().flex_1().min_h(px(0.)).flex().child(nav).child(
                    div()
                        .id("settings-content-scroll")
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .overflow_y_scroll()
                        .p_5()
                        .child(body),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui_kit::rgba(0x000000aa))
                .occlude()
                .child(card)
                .into_any_element(),
        )
    }
}

pub(super) fn section_title(
    text: impl gpui_kit::IntoElement,
    pal: &rus_term_view_logic::Palette,
) -> gpui_kit::Div {
    div()
        .text_sm()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color(&pal.ink))
        .child(text)
}

pub(super) fn hint_line(text: String, pal: &rus_term_view_logic::Palette) -> gpui_kit::Div {
    div().text_xs().text_color(color(&pal.ink2)).child(text)
}

fn theme_choice_row(
    id_prefix: &'static str,
    options: &[(&'static str, &'static str)],
    current: &str,
    weak: &gpui_kit::WeakEntity<ShellView>,
    apply: fn(&mut ShellView, &'static str, &mut Context<ShellView>),
) -> gpui_kit::Div {
    let mut row = div().flex().gap_2();
    for &(val, label) in options {
        let b = Button::new(SharedString::from(format!("{id_prefix}-{val}")))
            .label(label)
            .compact();
        let btn = if current == val {
            b.primary()
        } else {
            b.outline()
        };
        let w = weak.clone();
        row = row.child(btn.on_click(move |_, _, cx| {
            if let Some(v) = w.upgrade() {
                v.update(cx, |this, cx| apply(this, val, cx));
            }
        }));
    }
    row
}

pub(super) fn bool_row(
    label: &str,
    desc: &str,
    on: bool,
    button_id: &'static str,
    key: &'static str,
    pal: &rus_term_view_logic::Palette,
    weak: &gpui_kit::WeakEntity<ShellView>,
) -> gpui_kit::AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .p_3()
        .rounded_md()
        .bg(color(&pal.layer))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().child(label.to_string()))
                .child(hint_line(desc.to_string(), pal)),
        )
        .child({
            let w = weak.clone();
            let b = Button::new(button_id)
                .label(if on { "已开启" } else { "已关闭" })
                .compact();
            let btn = if on { b.primary() } else { b.outline() };
            btn.on_click(move |_, _, cx| {
                if let Some(v) = w.upgrade() {
                    v.update(cx, |this, cx| this.toggle_setting_bool(key, cx));
                }
            })
        })
        .into_any_element()
}

impl ShellView {
    pub(crate) fn clear_pin_input_deferred(&self, cx: &mut Context<Self>) {
        let input = self.settings_view.pin_input.clone();
        let win = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                input.update(cx, |st, cx| st.set_value("", window, cx));
            });
        });
    }

    pub(crate) fn clear_secret_setting_inputs(&self, cx: &mut Context<Self>) {
        let fields = [
            self.settings_view.pin_input.clone(),
            self.settings_view.backup_pass_input.clone(),
            self.settings_view.backup_confirm_input.clone(),
            self.settings_view.restore_pass_input.clone(),
            self.settings_view.key_pass_input.clone(),
        ];
        let win = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                for f in fields {
                    f.update(cx, |st, cx| st.set_value("", window, cx));
                }
            });
        });
    }

    fn set_guard_input_deferred(&self, val: String, cx: &mut Context<Self>) {
        let input = self.settings_view.guard_input.clone();
        let win = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                input.update(cx, |st, cx| st.set_value(val, window, cx));
            });
        });
    }
}
