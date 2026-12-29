//! 右侧「片段」面板：分组筛选、增删改、快捷键、仅插入、片段包启停/导入/卸载/复制为我的片段。

use gpui_kit::InteractiveElement as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, Entity, FontWeight, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};
use rus_term_view_logic::snippet_packs::SnippetPackInfo;
use rus_term_view_logic::snippets::{Snippet, SnippetRisk};

use crate::shell::ShellView;
use crate::theme::{AppTheme, color};

pub struct SnippetEditor {
    pub id: String,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub group: Entity<InputState>,
    pub shortcut: Entity<InputState>,
    pub risk: SnippetRisk,
    pub no_enter: bool,
    pub confirm: bool,
}

pub struct SnippetsPanelState {
    pub filter: Entity<InputState>,
    pub group_filter: Option<String>,
    pub show_packs: bool,
    pub editor: Option<SnippetEditor>,
    pub hint: Option<String>,
}

impl SnippetsPanelState {
    pub fn new(window: &mut Window, app: &mut App) -> Self {
        let cx = app;
        let _ = window;
        Self {
            filter: cx.new(|cx| InputState::new(window, cx).placeholder("筛选片段名称或命令…")),
            group_filter: None,
            show_packs: false,
            editor: None,
            hint: None,
        }
    }

    pub fn open_editor(&mut self, s: &Snippet, window: &mut Window, app: &mut App) {
        let cx: &mut App = app;
        self.editor = Some(SnippetEditor {
            id: s.id.clone(),
            name: cx.new(|cx| InputState::new(window, cx).default_value(s.name.clone())),
            command: cx.new(|cx| InputState::new(window, cx).default_value(s.command.clone())),
            group: cx.new(|cx| {
                InputState::new(window, cx).default_value(s.group.clone().unwrap_or_default())
            }),
            shortcut: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(s.shortcut.clone().unwrap_or_default())
                    .placeholder("如 Ctrl+Alt+1")
            }),
            risk: s.risk,
            no_enter: s.no_enter,
            confirm: s.confirm,
        });
        self.hint = None;
    }

    pub fn empty_editor(&mut self, window: &mut Window, cx: &mut App) {
        self.open_editor(
            &Snippet {
                id: String::new(),
                name: String::new(),
                command: String::new(),
                group: None,
                no_enter: false,
                shortcut: None,
                pack_id: None,
                risk: SnippetRisk::Read,
                confirm: false,
            },
            window,
            cx,
        );
    }
}

pub fn render_snippets_panel(
    state: &SnippetsPanelState,
    items: &[Snippet],
    packs: &[SnippetPackInfo],
    theme: &AppTheme,
    dark: bool,
    weak: &WeakEntity<ShellView>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let pal = theme.palette(dark);
    let query = state.filter.read(cx).value().to_lowercase();
    let mut groups: Vec<String> = Vec::new();
    for s in items {
        let g = s.group.clone().unwrap_or_else(|| "未分组".into());
        if !groups.contains(&g) {
            groups.push(g);
        }
    }
    groups.sort();

    let mut root = div()
        .w(px(360.))
        .h_full()
        .flex()
        .flex_col()
        .bg(color(&pal.layer))
        .border_l_1()
        .border_color(color(&pal.stroke))
        .p(px(10.))
        .gap_2();

    let weak_close = weak.clone();
    root = root.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child("命令片段"),
            )
            .child(
                Button::new("snippets-close")
                    .label("×")
                    .compact()
                    .ghost()
                    .on_click(move |_, _, cx| {
                        let _ = weak_close.update(cx, |this, cx| this.close_right_panel(cx));
                    }),
            ),
    );

    let weak_new = weak.clone();
    let weak_packs = weak.clone();
    root = root.child(
        div()
            .flex()
            .gap_1()
            .child(
                Button::new("snippet-new")
                    .label("+ 新建片段")
                    .compact()
                    .outline()
                    .on_click(move |_, window, cx| {
                        let _ = weak_new.update(cx, |this, cx| {
                            this.open_snippet_editor(None, window, cx);
                        });
                    }),
            )
            .child(
                Button::new("snippet-packs-toggle")
                    .label(if state.show_packs {
                        "返回列表"
                    } else {
                        "指令包"
                    })
                    .compact()
                    .outline()
                    .on_click(move |_, _, cx| {
                        let _ = weak_packs.update(cx, |this, cx| {
                            this.toggle_snippet_packs_view(cx);
                        });
                    }),
            ),
    );

    if let Some(hint) = &state.hint {
        root = root.child(
            div()
                .text_xs()
                .text_color(color(&pal.accent))
                .child(hint.clone()),
        );
    }

    if state.show_packs {
        return root
            .child(render_packs_list(packs, pal, weak))
            .into_any_element();
    }

    if let Some(editor) = &state.editor {
        return root
            .child(render_editor(editor, pal, weak))
            .into_any_element();
    }

    let weak_all = weak.clone();
    let mut chips = div().flex().flex_wrap().gap_1().child({
        let b = Button::new("chip-all").label("全部").compact();
        if state.group_filter.is_none() {
            b.primary()
        } else {
            b.outline()
        }
        .on_click(move |_, _, cx| {
            let _ = weak_all.update(cx, |this, cx| this.set_snippet_group(None, cx));
        })
    });
    for g in &groups {
        let gid = g.clone();
        let w = weak.clone();
        let active = state.group_filter.as_deref() == Some(g.as_str());
        let b = Button::new(SharedString::from(format!("chip-{g}")))
            .label(g.clone())
            .compact();
        let b = if active { b.primary() } else { b.outline() };
        chips = chips.child(b.on_click(move |_, _, cx| {
            let _ = w.update(cx, |this, cx| {
                this.set_snippet_group(Some(gid.clone()), cx);
            });
        }));
    }

    root = root.child(Input::new(&state.filter)).child(chips);

    let mut list = div()
        .id("snippets-scroll-list")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll();
    let mut shown = 0;
    for s in items {
        let group_label = s.group.as_deref().unwrap_or("未分组");
        if let Some(gf) = &state.group_filter
            && group_label != gf.as_str()
        {
            continue;
        }
        if !query.trim().is_empty()
            && !s.name.to_lowercase().contains(&query)
            && !s.command.to_lowercase().contains(&query)
        {
            continue;
        }
        shown += 1;
        list = list.child(render_snippet_card(
            s,
            group_label,
            theme.palette(dark).clone(),
            weak,
        ));
    }
    if shown == 0 {
        list = list.child(
            div()
                .text_xs()
                .text_color(color(&pal.ink3))
                .child("没有匹配的片段"),
        );
    }
    root.child(list).into_any_element()
}

fn render_packs_list(
    packs: &[SnippetPackInfo],
    pal: &rus_term_view_logic::Palette,
    weak: &WeakEntity<ShellView>,
) -> gpui_kit::AnyElement {
    let weak_imp = weak.clone();
    let mut list = div()
        .id("packs-scroll-list")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap_2()
        .overflow_y_scroll()
        .child(
            Button::new("import-snippet-pack")
                .label("导入 JSON 指令包（≤512KB）")
                .compact()
                .outline()
                .on_click(move |_, _, cx| {
                    let _ = weak_imp.update(cx, |this, cx| this.import_snippet_pack(cx));
                }),
        );
    for p in packs {
        let pid_toggle = p.id.clone();
        let pid_remove = p.id.clone();
        let enabled = p.enabled;
        let w1 = weak.clone();
        let w2 = weak.clone();
        let mut card = div()
            .p(px(8.))
            .rounded(px(6.))
            .bg(color(&pal.layer_strong))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{} ({} 条)", p.name, p.count)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("pack-toggle-{}", p.id)))
                            .label(if enabled { "已启用" } else { "已禁用" })
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                let _ = w1.update(cx, |this, cx| {
                                    this.set_pack_enabled_ui(&pid_toggle, !enabled, cx);
                                });
                            }),
                    ),
            );
        if !p.builtin {
            card = card.child(
                div().flex().justify_end().child(
                    Button::new(SharedString::from(format!("pack-remove-{}", p.id)))
                        .label("卸载")
                        .compact()
                        .danger()
                        .on_click(move |_, _, cx| {
                            let _ = w2.update(cx, |this, cx| {
                                this.remove_imported_pack_ui(&pid_remove, cx);
                            });
                        }),
                ),
            );
        }
        list = list.child(card);
    }
    list.into_any_element()
}

fn render_editor(
    editor: &SnippetEditor,
    pal: &rus_term_view_logic::Palette,
    weak: &WeakEntity<ShellView>,
) -> gpui_kit::AnyElement {
    let risk_text = match editor.risk {
        SnippetRisk::Read => "风险：只读 (read)",
        SnippetRisk::Mutate => "风险：变更 (mutate)",
        SnippetRisk::Deploy => "风险：部署 (deploy)",
    };
    let w_risk = weak.clone();
    let w_ne = weak.clone();
    let w_cf = weak.clone();
    let w_save = weak.clone();
    let w_cancel = weak.clone();
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_xs().child("名称"))
        .child(Input::new(&editor.name))
        .child(div().text_xs().child("命令"))
        .child(Input::new(&editor.command))
        .child(div().text_xs().child("分组"))
        .child(Input::new(&editor.group))
        .child(div().text_xs().child("快捷键"))
        .child(Input::new(&editor.shortcut))
        .child(
            Button::new("editor-risk")
                .label(risk_text)
                .compact()
                .outline()
                .on_click(move |_, _, cx| {
                    let _ = w_risk.update(cx, |this, cx| this.cycle_editor_risk(cx));
                }),
        )
        .child(
            div()
                .flex()
                .gap_1()
                .flex_wrap()
                .child(
                    Button::new("editor-no-enter")
                        .label(if editor.no_enter {
                            "仅插入：是"
                        } else {
                            "仅插入：否"
                        })
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let _ = w_ne.update(cx, |this, cx| this.toggle_editor_no_enter(cx));
                        }),
                )
                .child(
                    Button::new("editor-confirm")
                        .label(if editor.confirm {
                            "执行前确认：是"
                        } else {
                            "执行前确认：否"
                        })
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let _ = w_cf.update(cx, |this, cx| this.toggle_editor_confirm(cx));
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("editor-save")
                        .label("保存")
                        .compact()
                        .primary()
                        .on_click(move |_, _, cx| {
                            let _ = w_save.update(cx, |this, cx| this.save_snippet_editor(cx));
                        }),
                )
                .child(
                    Button::new("editor-cancel")
                        .label("取消")
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let _ = w_cancel.update(cx, |this, cx| {
                                this.close_snippet_editor(cx);
                            });
                        }),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(color(&pal.ink3))
                .child("支持 {{host}} {{user}} {{port}} {{name}}；curl|bash 强制只插入"),
        )
        .into_any_element()
}

fn render_snippet_card(
    s: &Snippet,
    group_label: &str,
    pal: rus_term_view_logic::Palette,
    weak: &WeakEntity<ShellView>,
) -> gpui_kit::AnyElement {
    let id_run = s.id.clone();
    let id_run_click = s.id.clone();
    let weak_run = weak.clone();
    let weak_ins = weak.clone();
    let weak_edit = weak.clone();
    let weak_del = weak.clone();
    let id_insert = s.id.clone();
    let id_copy = s.command.clone();
    let s_edit = s.clone();
    let id_del = s.id.clone();
    let is_pack = s.is_pack_item();
    let meta = format!(
        "{} · {}{}",
        s.risk.label_zh(),
        if s.effective_no_enter(false) {
            "仅插入"
        } else {
            "回车执行"
        },
        s.shortcut
            .as_deref()
            .map(|k| format!(" · {k}"))
            .unwrap_or_default()
    );
    div()
        .p(px(8.))
        .rounded(px(6.))
        .bg(color(&pal.layer_strong))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(s.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(color(&pal.ink3))
                        .child(group_label.to_string()),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(color(&pal.ink2))
                .child(s.command.chars().take(90).collect::<String>()),
        )
        .child(div().text_xs().text_color(color(&pal.ink3)).child(meta))
        .child(
            div()
                .flex()
                .gap_1()
                .flex_wrap()
                .child(
                    Button::new(SharedString::from(format!("run-{id_run}")))
                        .label("运行")
                        .compact()
                        .primary()
                        .on_click(move |_, _window, cx| {
                            let w_run = weak_run.clone();
                            let _ = w_run.update(cx, |this, cx| {
                                this.run_snippet(&id_run_click, false, cx);
                            });
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("ins-{id_insert}")))
                        .label("仅插入")
                        .compact()
                        .outline()
                        .on_click(move |_, _, cx| {
                            let w_ins = weak_ins.clone();
                            let _ = w_ins.update(cx, |this, cx| {
                                this.run_snippet(&id_insert, true, cx);
                            });
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("cp-{id_run}")))
                        .label("复制")
                        .compact()
                        .ghost()
                        .on_click(move |_, _, cx| {
                            let c = id_copy.clone();
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(c));
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("ed-{}", s.id)))
                        .label(if is_pack { "复制改" } else { "编辑" })
                        .compact()
                        .outline()
                        .on_click(move |_, window, cx| {
                            let sn = if is_pack {
                                s_edit.copy_as_user()
                            } else {
                                s_edit.clone()
                            };
                            let w_ed = weak_edit.clone();
                            let _ = w_ed.update(cx, |this, cx| {
                                this.open_snippet_editor(Some(sn), window, cx);
                            });
                        }),
                )
                .children(if !is_pack {
                    Some(
                        Button::new(SharedString::from(format!("del-{id_del}")))
                            .label("删")
                            .compact()
                            .ghost()
                            .on_click(move |_, _, cx| {
                                let w_del = weak_del.clone();
                                let _ = w_del.update(cx, |this, cx| {
                                    this.delete_snippet_ui(&id_del, cx);
                                });
                            }),
                    )
                } else {
                    None
                }),
        )
        .into_any_element()
}
