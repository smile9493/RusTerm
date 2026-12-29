//! 旧版 Electron 数据导入浮层：选目录 -> 预览 -> 导入报告（对旧目录只读）。

use std::path::PathBuf;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::{AppContext as _, IntoElement as _, ParentElement as _, Styled as _, div, px};
use rus_term_vault::{ImportReport, LegacyPreview, import_legacy_dir, preview_legacy_dir};

use super::ShellView;

#[derive(Default)]
pub struct ImportOverlayState {
    pub source_dir_text: String,
    pub preview: Option<LegacyPreview>,
    pub report: Option<ImportReport>,
    pub status: String,
}

fn default_legacy_dir_hint() -> String {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let candidate = PathBuf::from(appdata).join("RusTerm");
        if candidate.join("connections.json").exists() || candidate.join("Local State").exists() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    String::new()
}

impl ShellView {
    pub fn open_legacy_import_overlay(
        &mut self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        if self.vault_locked || self.lock_state.locked {
            self.status = "锁屏状态下禁止导入数据".into();
            cx.notify();
            return;
        }
        if self.import_overlay.is_some() {
            return;
        }
        let dir_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("选择旧 Electron userData 目录");
            let hint = default_legacy_dir_hint();
            if !hint.is_empty() {
                s.set_value(hint, window, cx);
            }
            s
        });
        let initial_text = dir_input.read(cx).value().to_string();
        let preview = if initial_text.is_empty() {
            None
        } else {
            preview_legacy_dir(&PathBuf::from(&initial_text)).ok()
        };
        self.import_overlay = Some(ImportOverlayState {
            source_dir_text: initial_text,
            preview,
            report: None,
            status: "请确认上方旧数据目录（绝不修改源目录）后点击「导入」".into(),
        });
        self.import_dir_input = Some(dir_input);
        cx.notify();
    }

    /// 首次启动检测到 `%APPDATA%\\RusTerm` 旧数据时提示导入（标记文件保证只询问一次）。
    pub fn check_first_start_legacy_prompt(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        let marker = self.paths.root.join(".legacy-import-checked");
        if marker.exists() || !self.stored_connections.is_empty() {
            return;
        }
        let _ = std::fs::write(&marker, b"1");
        let src = default_legacy_dir_hint();
        if src.is_empty() {
            return;
        }
        let Ok(preview) = preview_legacy_dir(&PathBuf::from(&src)) else {
            return;
        };
        if !preview.source_exists {
            return;
        }
        self.status = format!(
            "检测到旧版数据（{} 个连接），可从侧栏「导入旧版」预览导入",
            preview.profiles
        );
        // 延后到首个 Root 挂载完成后再打开弹窗，避免在 ShellView::new（Root 插件注册前）调用 open_dialog。
        let win = self.window_handle;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(win, move |_, window, cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |this, cx| {
                        this.present_first_start_legacy_dialog(src, preview, window, cx);
                    });
                }
            });
        });
    }

    fn present_first_start_legacy_dialog(
        &mut self,
        src: String,
        preview: LegacyPreview,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        if self.lock_state.locked || self.import_overlay.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        window.open_dialog(cx, move |d, _window, _cx| {
            let weak_yes = weak.clone();
            let dir_yes = src.clone();
            let msg = format!(
                "检测到旧版 Electron 数据目录：\n{src}\n\n\
                 其中约 {} 个连接、{} 条凭据。是否现在预览并导入？源目录始终只读。",
                preview.profiles, preview.credentials
            );
            d.title("检测到旧版 RusTerm 数据")
                .w(px(500.))
                .centered()
                .content(move |content, _window, _cx| {
                    content.child(div().text_sm().child(msg.clone()))
                })
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("first-start-skip-import")
                                .label("暂不导入")
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("first-start-run-import")
                                .label("预览并导入")
                                .primary()
                                .on_click(move |_, window, cx| {
                                    let _ = weak_yes.update(cx, |this, cx| {
                                        this.open_legacy_import_overlay(window, cx);
                                        if let Some(inp) = this.import_dir_input.clone() {
                                            inp.update(cx, |s, cx| {
                                                s.set_value(dir_yes.clone(), window, cx)
                                            });
                                        }
                                        this.refresh_legacy_preview(cx);
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    pub fn close_legacy_import_overlay(&mut self, cx: &mut gpui_kit::Context<Self>) {
        self.import_overlay = None;
        self.import_dir_input = None;
        cx.notify();
    }

    pub fn pick_legacy_import_dir(&mut self, cx: &mut gpui_kit::Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择旧数据目录".into()),
        });
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.first()
            {
                let dir_str = first.to_string_lossy().to_string();
                app.update(|cx| {
                    let weak = weak.clone();
                    let dir_str = dir_str.clone();
                    cx.defer(move |cx| {
                        let _ = cx.update_window(win, move |_, window, cx| {
                            if let Some(view) = weak.upgrade() {
                                view.update(cx, |this, cx| {
                                    if let Some(inp) = this.import_dir_input.clone() {
                                        inp.update(cx, |s, cx| {
                                            s.set_value(dir_str.clone(), window, cx);
                                        });
                                    }
                                    this.refresh_legacy_preview(cx);
                                });
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    pub fn refresh_legacy_preview(&mut self, cx: &mut gpui_kit::Context<Self>) {
        let text = self
            .import_dir_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if let Some(st) = self.import_overlay.as_mut() {
            st.source_dir_text = text.clone();
            match preview_legacy_dir(&PathBuf::from(&text)) {
                Ok(p) => {
                    st.status = if p.source_exists {
                        format!(
                            "预览：{} 个连接，{} 条凭据，{} 个私钥密文",
                            p.profiles, p.credentials, p.keys
                        )
                    } else {
                        "该目录下未发现旧版 connections.json 或 credentials.json".into()
                    };
                    st.preview = Some(p);
                }
                Err(err) => st.status = format!("预览失败：{err}"),
            }
        }
        cx.notify();
    }

    pub fn run_legacy_import(&mut self, cx: &mut gpui_kit::Context<Self>) {
        if self.vault_locked || self.lock_state.locked {
            self.status = "锁屏状态下禁止导入".into();
            cx.notify();
            return;
        }
        // 先冲刷本地防抖队列，避免旧内存快照覆盖导入后的 JSON。
        self.save_all_now();
        let src = self
            .import_dir_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        match import_legacy_dir(&PathBuf::from(&src), &self.paths.root) {
            Ok(report) => {
                let summary = format!(
                    "导入完成：新增 {} 个连接、{} 条凭据、{} 个密钥；设置同步={}。跳过/失败 {} 项",
                    report.profiles_added,
                    report.credentials_added,
                    report.keys_added,
                    report.settings_imported,
                    report.failed.len()
                );
                self.reload_connections_from_disk();
                self.settings = rus_term_view_logic::storage::load_settings(&self.paths)
                    .unwrap_or(self.settings.clone());
                self.apply_settings_to_terminals(cx);
                if let Some(st) = self.import_overlay.as_mut() {
                    st.status = summary;
                    st.report = Some(report);
                }
            }
            Err(err) => {
                if let Some(st) = self.import_overlay.as_mut() {
                    st.status = format!("导入失败（源目录未改动）：{err}");
                }
            }
        }
        cx.notify();
    }

    pub fn reload_connections_from_disk(&mut self) {
        if let Ok(list) = rus_term_view_logic::storage::load_connections(&self.paths) {
            self.stored_connections = list;
            self.connections_readonly = false;
            self.connections_dirty = false;
            self.sidebar.selected_profile_id = None;
        }
    }

    pub fn render_import_overlay(
        &self,
        cx: &mut gpui_kit::Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::input::Input;
        use gpui_kit::{InteractiveElement as _, ParentElement as _, Styled as _};
        use gpui_kit::{div, px};

        let st = self.import_overlay.as_ref()?;
        let input = self.import_dir_input.as_ref()?;
        let pal = self.theme.palette(self.dark).clone();
        let mut card = div()
            .w(px(640.))
            .max_h(px(680.))
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded_lg()
            .bg(crate::theme::color(&pal.dialog))
            .border_1()
            .border_color(crate::theme::color(&pal.stroke_strong))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("导入旧版 Electron 数据"),
                    )
                    .child(
                        Button::new("import-close")
                            .label("关闭")
                            .compact()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.close_legacy_import_overlay(cx))),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(crate::theme::color(&pal.ink2))
                    .child("旧目录只读：解出的密码/私钥用当前 Windows 用户 DPAPI（RT01）重新加密写入原生目录，已有同 ID 数据保留。"),
            )
            .child(Input::new(input).into_any_element())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("import-pick")
                            .label("浏览目录…")
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.pick_legacy_import_dir(cx))),
                    )
                    .child(
                        Button::new("import-preview")
                            .label("刷新预览")
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_legacy_preview(cx))),
                    )
                    .child(
                        Button::new("import-run")
                            .label("开始导入")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.run_legacy_import(cx))),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(crate::theme::color(&pal.accent))
                    .child(st.status.clone()),
            );
        if let Some(r) = &st.report {
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_md()
                .bg(crate::theme::color(&pal.layer))
                .text_xs()
                .child(format!(
                    "新增连接 {} / 凭据 {} / 密钥 {}",
                    r.profiles_added, r.credentials_added, r.keys_added
                ));
            for item in r.failed.iter().take(12) {
                box_el = box_el.child(
                    div()
                        .text_color(crate::theme::color(&pal.danger))
                        .child(format!("• {item}（可稍后手动输入密码重连）")),
                );
            }
            card = card.child(box_el);
        }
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
