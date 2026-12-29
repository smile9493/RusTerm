//! 设置「备份与恢复」分区：scrypt + AES-256-GCM 加密备份导出/恢复（后台 scrypt + 失败回滚）
//! 与旧版 Electron 数据导入入口。锁屏期间拒绝一切备份与恢复操作。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::{AppContext as _, Context, IntoElement as _, ParentElement as _, Styled as _, div};
use zeroize::Zeroize;

use super::{ShellView, hint_line, section_title};
use crate::theme::color;

impl ShellView {
    pub(crate) fn pick_backup_export_ui(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            self.settings_view.status = "锁屏状态下禁止备份凭据".into();
            cx.notify();
            return;
        }
        let mut p1 = self
            .settings_view
            .backup_pass_input
            .read(cx)
            .value()
            .to_string();
        let mut p2 = self
            .settings_view
            .backup_confirm_input
            .read(cx)
            .value()
            .to_string();
        if p1.chars().count() < 4 {
            p1.zeroize();
            p2.zeroize();
            self.settings_view.status = "备份口令至少需要 4 个字符".into();
            cx.notify();
            return;
        }
        if p1 != p2 {
            p1.zeroize();
            p2.zeroize();
            self.settings_view.status = "两次输入的备份口令不一致".into();
            cx.notify();
            return;
        }
        p2.zeroize();
        self.clear_secret_setting_inputs(cx);

        let receiver = cx.prompt_for_new_path(&self.paths.root, Some("rusterm-backup.rtbak.json"));
        let root = self.paths.root.clone();
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            if let Ok(Ok(Some(dest))) = receiver.await {
                app.update(|cx| {
                    cx.defer(move |cx| {
                        let _ = cx.update_window(win, move |_, _, app| {
                            if let Some(v) = weak.upgrade() {
                                v.update(app, |this, cx| {
                                    if this.lock_state.locked {
                                        p1.zeroize();
                                        return;
                                    }
                                    // 先冲刷本地防抖队列，再加密导出。
                                    this.save_all_now();
                                    this.settings_view.busy = true;
                                    this.settings_view.status =
                                        "正在后台执行 scrypt KDF 并加密备份包…".into();
                                    cx.notify();
                                    let target = crate::vault_actions::existing_file(dest.clone())
                                        .unwrap_or(dest);
                                    this.run_bg_vault_task(
                                        move || {
                                            let out = crate::vault_actions::export_backup_to_file(
                                                &root, &target, &p1,
                                            );
                                            p1.zeroize();
                                            out.map(|_| {
                                                format!("加密备份已导出到 {}", target.display())
                                            })
                                            .map_err(|e| format!("备份导出失败：{e}"))
                                        },
                                        cx,
                                    );
                                });
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    pub(crate) fn pick_backup_restore_ui(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            self.settings_view.status = "锁屏状态下禁止恢复备份".into();
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 RusTerm 加密备份文件".into()),
        });
        let weak = cx.weak_entity();
        let win = self.window_handle;
        cx.spawn(async move |_this, app| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.first().cloned()
            {
                app.update(|cx| {
                    cx.defer(move |cx| {
                        let _ = cx.update_window(win, move |_, _, app| {
                            if let Some(v) = weak.upgrade() {
                                v.update(app, |this, cx| {
                                    if this.lock_state.locked {
                                        return;
                                    }
                                    this.settings_view.pending_restore_path = Some(first);
                                    this.settings_view.confirm_restore_once = false;
                                    this.settings_view.status =
                                        "已选择备份文件，请输入备份包口令并点击「恢复备份」".into();
                                    cx.notify();
                                });
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    pub(crate) fn run_backup_restore_ui(&mut self, cx: &mut Context<Self>) {
        if self.lock_state.locked || self.vault_locked {
            return;
        }
        let Some(src) = self.settings_view.pending_restore_path.clone() else {
            self.settings_view.status = "请先选择要恢复的备份文件".into();
            cx.notify();
            return;
        };
        let mut pass = self
            .settings_view
            .restore_pass_input
            .read(cx)
            .value()
            .to_string();
        if pass.is_empty() {
            pass.zeroize();
            self.settings_view.status = "请输入备份包口令".into();
            cx.notify();
            return;
        }
        self.clear_secret_setting_inputs(cx);
        if !self.settings_view.confirm_restore_once {
            self.settings_view.confirm_restore_once = true;
            self.settings_view.status = format!(
                "确认恢复 {}？将按旧版规则合并并重映射引用（写入失败自动回滚）。再次点击确认。",
                src.display()
            );
            cx.notify();
            return;
        }
        self.settings_view.confirm_restore_once = false;
        // 先刷新本地防抖写入队列，避免旧内存快照覆盖恢复结果。
        self.save_all_now();
        let root = self.paths.root.clone();
        self.settings_view.busy = true;
        self.settings_view.status = "正在后台解密并校验备份包，随后合并恢复…".into();
        cx.notify();
        self.run_bg_vault_task(
            move || {
                let out = crate::vault_actions::restore_backup_from_file(&root, &src, &pass);
                pass.zeroize();
                out.map(|r| {
                    format!(
                        "备份恢复完成：新增 {} 连接、{} 凭据、{} 密钥",
                        r.profiles_added, r.creds_added, r.keys_added
                    )
                })
                .map_err(|e| format!("恢复失败（已回滚，未破坏现有数据）：{e}"))
            },
            cx,
        );
    }

    pub(crate) fn render_backup_tab(
        &self,
        pal: &rus_term_view_logic::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("加密备份（兼容旧版 vault-backup.ts 格式）", pal))
            .child(hint_line(
                "采用 scrypt + AES-256-GCM 信封加密，包含连接、共享凭据与私钥。scrypt KDF 在核心后台线程执行，不冻结 UI；恢复时先完整解密校验，再按旧版规则合并与引用重映射，写入失败自动回滚。KDF 参数范围受限以防恶意大内存攻击。".into(),
                pal,
            ))
            .child(section_title("导出备份", pal))
            .child(Input::new(&self.settings_view.backup_pass_input).mask_toggle())
            .child(Input::new(&self.settings_view.backup_confirm_input).mask_toggle())
            .child({
                let w = cx.weak_entity();
                Button::new("export-backup-btn")
                    .label("选择位置并导出加密备份…")
                    .compact()
                    .primary()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w.upgrade() {
                            v.update(cx, |this, cx| this.pick_backup_export_ui(cx));
                        }
                    })
            })
            .child(section_title("从备份恢复", pal))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child({
                        let w = cx.weak_entity();
                        Button::new("pick-backup-btn")
                            .label("选择备份文件…")
                            .compact()
                            .outline()
                            .on_click(move |_, _, cx| {
                                if let Some(v) = w.upgrade() {
                                    v.update(cx, |this, cx| this.pick_backup_restore_ui(cx));
                                }
                            })
                    })
                    .child(hint_line(
                        self.settings_view.pending_restore_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "未选择文件".into()),
                        pal,
                    )),
            )
            .child(Input::new(&self.settings_view.restore_pass_input).mask_toggle())
            .child({
                let w = cx.weak_entity();
                Button::new("restore-backup-btn")
                    .label(if self.settings_view.confirm_restore_once { "再次点击确认恢复" } else { "恢复备份" })
                    .compact()
                    .primary()
                    .on_click(move |_, _, cx| {
                        if let Some(v) = w.upgrade() {
                            v.update(cx, |this, cx| this.run_backup_restore_ui(cx));
                        }
                    })
            })
            .child(
                div()
                    .pt_3()
                    .mt_2()
                    .border_t_1()
                    .border_color(color(&pal.stroke))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(section_title("从旧版 Electron 数据迁移", pal))
                    .child(hint_line("源目录始终只读；同步导入连接、凭据、私钥、设置、片段与命令历史。导入前先刷新本地防抖写入队列。".into(), pal))
                    .child({
                        let w = cx.weak_entity();
                        Button::new("open-legacy-import-from-settings")
                            .label("打开旧版数据导入…")
                            .compact()
                            .outline()
                            .on_click(move |_, window, cx| {
                                if let Some(v) = w.upgrade() {
                                    v.update(cx, |this, cx| {
                                        this.settings_view.open = false;
                                        this.open_legacy_import_overlay(window, cx);
                                    });
                                }
                            })
                    }),
            )
            .into_any_element()
    }
}
