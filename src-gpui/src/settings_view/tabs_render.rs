//! 设置浮层各分区（导航、外观、终端、安全护栏）的渲染。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::{Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div, px};

use super::*;

impl ShellView {
    pub(super) fn render_settings_nav(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut nav = div().w(px(176.)).flex().flex_col().gap_1().p_3();
        let active = self.settings_view.tab;
        for (tab, label) in SettingsTab::ALL {
            let selected = tab == active;
            let b = Button::new(SharedString::from(format!("settings-nav-{label}")))
                .label(label)
                .compact();
            let btn = if selected { b.primary() } else { b.ghost() };
            nav = nav.child(btn.on_click(cx.listener(move |this, _, _window, cx| {
                this.settings_view.tab = tab;
                if tab == SettingsTab::Keys {
                    this.refresh_ssh_config_aliases(cx);
                    this.probe_agent_status_ui(cx);
                }
                cx.notify();
            })));
        }
        nav
    }

    pub(super) fn render_appearance_tab(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let weak = cx.weak_entity();
        let mut col = div().flex().flex_col().gap_4();
        col = col.child(section_title("主题模式（即时应用到窗口与所有终端）", pal));
        col = col.child(theme_choice_row(
            "theme-mode",
            &[("system", "跟随系统"), ("dark", "深色"), ("light", "浅色")],
            self.settings.theme_mode.as_deref().unwrap_or("system"),
            &weak,
            |this, val, cx| this.set_theme_mode(val, cx),
        ));
        col = col.child(section_title(
            "终端配色方案（Argus / One Dark / Solarized）",
            pal,
        ));
        col = col.child(theme_choice_row(
            "term-theme",
            &[
                ("argus", "Argus"),
                ("onedark", "One Dark"),
                ("solarized", "Solarized"),
            ],
            &self.settings.theme_name,
            &weak,
            |this, val, cx| this.set_theme_name(val, cx),
        ));
        col = col.child(section_title(
            "等宽字体与字号（10–24 px，失焦或回车生效）",
            pal,
        ));
        col = col.child(self.render_font_controls(pal, cx));
        col = col.child(hint_line(
            format!(
                "当前字体：{}，字号：{}",
                self.settings.font_family, self.settings.font_size
            ),
            pal,
        ));
        col.into_any_element()
    }

    fn render_font_controls(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let weak = cx.weak_entity();
        let _ = pal;
        let font_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(110.))
                    .child(Input::new(&self.settings_view.font_size_input)),
            )
            .child(
                Button::new("apply-font-btn")
                    .label("应用字体与字号")
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = weak.upgrade() {
                            v.update(cx, |this, cx| this.apply_font_inputs_public(cx));
                        }
                    }),
            );
        let mut presets = div().flex().flex_wrap().gap_2();
        for (fam, label) in [
            ("Cascadia Mono", "Cascadia Mono"),
            ("Consolas", "Consolas"),
            ("JetBrains Mono", "JetBrains Mono"),
            ("Fira Code", "Fira Code"),
        ] {
            let w = cx.weak_entity();
            presets = presets.child(
                Button::new(SharedString::from(format!("font-preset-{fam}")))
                    .label(label)
                    .compact()
                    .ghost()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w.upgrade() {
                            v.update(cx, |this, cx| this.set_font_preset(fam, cx));
                        }
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.settings_view.font_input))
            .child(font_row)
            .child(presets)
    }

    pub(super) fn render_terminal_tab(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let weak = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("回滚缓冲（500–50000 行）", pal))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(160.)).child(Input::new(&self.settings_view.scrollback_input)))
                    .child({
                        Button::new("apply-scrollback-btn")
                            .label("应用回滚行数")
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = weak.upgrade() {
                                    v.update(cx, |this, cx| this.apply_scrollback_public(cx));
                                }
                            })
                    }),
            )
            .child(bool_row(
                "选中即复制",
                "在终端中用鼠标选中文本后立即写入剪贴板",
                self.settings.copy_on_select,
                "toggle-copy-select",
                "copy_on_select",
                pal,
                &cx.weak_entity(),
            ))
            .child(bool_row(
                "右键粘贴",
                "在终端网格上单击鼠标右键粘贴剪贴板内容",
                self.settings.right_click_paste,
                "toggle-right-paste",
                "right_click_paste",
                pal,
                &cx.weak_entity(),
            ))
            .child(bool_row(
                "会话日志",
                "按窗格把终端输出实时写入当前数据目录下的 session-logs/*.log",
                self.settings.session_log_enabled,
                "toggle-session-log",
                "session_log_enabled",
                pal,
                &cx.weak_entity(),
            ))
            .child(bool_row(
                "OSC 52 剪贴板写入",
                "允许远端应用通过 OSC 52 转义序列写入本地剪贴板",
                self.settings.osc52_enabled,
                "toggle-osc52",
                "osc52_enabled",
                pal,
                &cx.weak_entity(),
            ))
            .child(bool_row(
                "断线自动重连",
                "SSH 断开后按退避策略自动恢复标签页连接",
                self.settings.auto_reconnect,
                "toggle-auto-reconnect-in-settings",
                "auto_reconnect",
                pal,
                &cx.weak_entity(),
            ))
            .child(
                div()
                    .pt_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(section_title("监控、SFTP 跟随目录（OSC 7）与关键字高亮", pal))
                    .child(hint_line(
                        "M4/M5 专属能力的开关保留旧版原值（osc7_follow_enabled、stats_enabled），此处不提前开放。".into(),
                        pal,
                    )),
            )
            .into_any_element()
    }

    pub(super) fn render_guardrails_tab(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let weak = cx.weak_entity();
        let has_pin = self.settings.lock_pin_enabled && self.settings.lock_pin_hash.contains('$');
        let w_pin = weak.clone();
        let w_clr = weak.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("生产环境（envLevel = prod）命令护栏正则", pal))
            .child(hint_line(
                "每行一条正则表达式（不区分大小写）。保存前完整校验语法，非法表达式会直接报错且不会生效。Tab 补全或方向键调出的命令在回车时同样请求确认。".into(),
                pal,
            ))
            .child(Textarea::new(&self.settings_view.guard_input).h(px(200.)))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("save-guard-patterns")
                            .label("校验并保存护栏")
                            .compact()
                            .primary()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = weak.upgrade() {
                                    v.update(cx, |this, cx| this.save_guard_patterns(cx));
                                }
                            }),
                    )
                    .child(
                        Button::new("reset-guard-patterns")
                            .label("恢复默认正则")
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = w_pin.upgrade() {
                                    v.update(cx, |this, cx| {
                                        this.reset_default_guard_patterns(cx)
                                    });
                                }
                            }),
                    ),
            )
            .child(section_title(
                format!("锁屏 PIN（当前：{}）", if has_pin { "已设置" } else { "未设置" }),
                pal,
            ))
            .child(hint_line(
                "PIN 为 4–16 位字母、数字或常用符号，使用 scrypt 哈希存储（兼容旧版 salt$hash 格式）。Ctrl+Shift+L 立即锁屏。".into(),
                pal,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(260.)).child(Input::new(&self.settings_view.pin_input).mask_toggle()))
                    .child(
                        Button::new("set-pin-btn")
                            .label("设置 / 修改 PIN")
                            .compact()
                            .primary()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = w_clr.upgrade() {
                                    v.update(cx, |this, cx| this.apply_pin_setting(false, cx));
                                }
                            }),
                    )
                    .child({
                        let wc = cx.weak_entity();
                        Button::new("clear-pin-btn")
                            .label("清除 PIN")
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = wc.upgrade() {
                                    v.update(cx, |this, cx| this.apply_pin_setting(true, cx));
                                }
                            })
                    }),
            )
            .into_any_element()
    }
}
