//! 左侧连接侧栏：可折叠分组、搜索过滤、国旗与 ISO 码、状态点、单击复用、Ctrl+点击新建标签与右键菜单。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::{
    App, AppContext as _, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};
use rus_term_view_logic::model::{ConnectionProfile, EnvLevel, flag_emoji, profile_matches_filter};

use crate::theme::{AppTheme, color};

pub const SIDEBAR_WIDTH: f32 = 268.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryConnState {
    None,
    Connected,
    Connecting,
    Disconnected,
}

pub struct SidebarState {
    pub search: Entity<InputState>,
    pub collapsed_groups: BTreeSet<String>,
    pub selected_profile_id: Option<String>,
}

impl SidebarState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            search: cx
                .new(|cx| InputState::new(window, cx).placeholder("搜索名称、主机、用户、标签…")),
            collapsed_groups: BTreeSet::new(),
            selected_profile_id: None,
        }
    }

    pub fn toggle_group(&mut self, group: &str) {
        if !self.collapsed_groups.remove(group) {
            self.collapsed_groups.insert(group.to_string());
        }
    }

    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }
}

type ConnectCallback = Arc<dyn Fn(String, bool, &mut Window, &mut App)>;
type ProfileCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;
pub type WindowCallback = Arc<dyn Fn(&mut Window, &mut App)>;
type GroupToggleCallback = Arc<dyn Fn(String, &mut App)>;

pub struct SidebarCallbacks {
    pub connect: ConnectCallback,
    pub edit: ProfileCallback,
    pub clone_profile: ProfileCallback,
    pub delete: ProfileCallback,
    pub new_profile: WindowCallback,
    pub toggle_group: GroupToggleCallback,
    pub import_hint: WindowCallback,
}

pub struct SidebarRenderInput {
    pub profiles: Vec<ConnectionProfile>,
    pub has_secret_ref: std::collections::HashMap<String, bool>,
    pub entry_states: std::collections::HashMap<String, EntryConnState>,
    pub theme: AppTheme,
    pub dark: bool,
    pub callbacks: SidebarCallbacks,
}

pub fn render_sidebar(
    state: &SidebarState,
    input: &SidebarRenderInput,
    cx: &App,
) -> gpui_kit::AnyElement {
    let pal = input.theme.palette(input.dark);
    let query = state.query(cx);
    let searching = !query.trim().is_empty();

    let mut groups: BTreeMap<String, Vec<&ConnectionProfile>> = BTreeMap::new();
    for p in &input.profiles {
        if !profile_matches_filter(p, &query) {
            continue;
        }
        let group = p.group.clone().unwrap_or_else(|| "默认分组".into());
        groups.entry(group).or_default().push(p);
    }

    let mut list = div()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .overflow_hidden();
    if groups.is_empty() {
        list = list.child(
            div()
                .p(px(16.))
                .text_xs()
                .text_color(color(&pal.ink3))
                .child(if input.profiles.is_empty() {
                    "暂无保存的连接，点击下方「+ 新建连接」开始。"
                } else {
                    "没有匹配搜索条件的连接。"
                }),
        );
    }
    for (group_name, items) in groups {
        let collapsed = !searching && state.collapsed_groups.contains(&group_name);
        list = list.child(render_group_header(
            &group_name,
            items.len(),
            collapsed,
            input,
        ));
        if !collapsed {
            for profile in items {
                let state_tag = input
                    .entry_states
                    .get(&profile.stable_id())
                    .copied()
                    .unwrap_or(EntryConnState::None);
                let selected =
                    state.selected_profile_id.as_deref() == Some(profile.stable_id().as_str());
                list = list.child(render_profile_row(profile, state_tag, selected, input));
            }
        }
    }

    let cb_new = input.callbacks.new_profile.clone();
    let cb_import = input.callbacks.import_hint.clone();
    div()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .bg(color(&pal.layer))
        .border_r_1()
        .border_color(color(&pal.stroke))
        .text_color(color(&pal.ink))
        .child(
            div()
                .p(px(10.))
                .flex()
                .flex_col()
                .gap_2()
                .border_b_1()
                .border_color(color(&pal.stroke))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_sm()
                                .child("连接"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(color(&pal.ink3))
                                .child(format!("{}", input.profiles.len())),
                        ),
                )
                .child(Input::new(&state.search).cleanable(true)),
        )
        .child(div().flex_1().min_h(px(0.)).flex().flex_col().child(list))
        .child(
            div()
                .p(px(8.))
                .flex()
                .gap_2()
                .border_t_1()
                .border_color(color(&pal.stroke))
                .child(
                    Button::new("sidebar-new-profile")
                        .label("+ 新建连接")
                        .primary()
                        .compact()
                        .on_click(move |_, window, cx| {
                            cb_new(window, cx);
                        }),
                )
                .child(
                    Button::new("sidebar-legacy-hint")
                        .label("导入旧版")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            cb_import(window, cx);
                        }),
                ),
        )
        .into_any_element()
}

fn render_group_header(
    group: &str,
    count: usize,
    collapsed: bool,
    input: &SidebarRenderInput,
) -> gpui_kit::AnyElement {
    let pal = input.theme.palette(input.dark);
    let group_for_click = group.to_string();
    let toggle_cb = input.callbacks.toggle_group.clone();
    div()
        .id(gpui_kit::SharedString::from(format!(
            "sidebar-group-{group}"
        )))
        .h(px(30.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .hover(|s| s.bg(color(&pal.hover)))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(&pal.ink2))
        .child(format!("{}  {}", if collapsed { "▶" } else { "▼" }, group))
        .child(div().text_color(color(&pal.ink3)).child(count.to_string()))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            toggle_cb(group_for_click.clone(), cx);
            cx.stop_propagation();
        })
        .into_any_element()
}

fn render_profile_row(
    profile: &ConnectionProfile,
    state: EntryConnState,
    selected: bool,
    input: &SidebarRenderInput,
) -> gpui_kit::AnyElement {
    let pal = input.theme.palette(input.dark);
    let pid = profile.stable_id();
    let pid_click = pid.clone();
    let pid_edit = pid.clone();
    let pid_connect_row = pid.clone();
    let pid_clone = pid.clone();
    let pid_del = pid.clone();
    let pid_menu_newtab = pid.clone();
    let cb_connect = input.callbacks.connect.clone();
    let cb_edit = input.callbacks.edit.clone();
    let cb_clone = input.callbacks.clone_profile.clone();
    let cb_del = input.callbacks.delete.clone();

    let flag = flag_emoji(profile.country_code.as_deref());
    let cc = profile.country_code.clone().unwrap_or_default();
    let country_badge = if flag.is_empty() {
        String::new()
    } else {
        format!("{flag} {cc}")
    };
    let dot_color = match state {
        EntryConnState::Connected => color(&pal.success),
        EntryConnState::Connecting => color(&pal.accent),
        EntryConnState::Disconnected => color(&pal.danger),
        EntryConnState::None => color(&pal.stroke_strong),
    };
    let has_secret = input.has_secret_ref.get(&pid).copied().unwrap_or(false);

    let mut info_col = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(profile.name.clone()),
        );
    let meta_line = div()
        .text_xs()
        .text_color(color(&pal.ink3))
        .overflow_hidden()
        .whitespace_nowrap()
        .child(format!(
            "{} · {}",
            profile.username.as_deref().unwrap_or("-"),
            profile.target_label()
        ));
    info_col = info_col.child(meta_line);

    let mut row = div()
        .id(gpui_kit::SharedString::from(format!(
            "sidebar-profile-{pid}"
        )))
        .relative()
        .px(px(10.))
        .py(px(7.))
        .mx(px(4.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .bg(if selected {
            color(&pal.control)
        } else {
            color(&pal.layer)
        })
        .hover(|s| s.bg(color(&pal.hover)))
        .child(
            div()
                .w(px(6.))
                .h(px(6.))
                .flex_shrink_0()
                .rounded(px(3.))
                .bg(dot_color),
        )
        .child(info_col);

    if !country_badge.is_empty() {
        row = row.child(
            div()
                .text_xs()
                .flex_shrink_0()
                .text_color(color(&pal.ink2))
                .child(country_badge),
        );
    }
    if profile.env_level == Some(EnvLevel::Prod) {
        row = row.child(
            div()
                .px(px(3.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(color(&pal.danger))
                .text_color(color(&pal.on_accent))
                .text_xs()
                .child("PRD"),
        );
    }
    if has_secret {
        row = row.child(
            div()
                .text_xs()
                .flex_shrink_0()
                .text_color(color(&pal.ink3))
                .child("•"),
        );
    }
    let cb_connect_row = cb_connect.clone();
    row.on_click(move |ev, window, cx| {
        let force_new = ev.modifiers().control;
        cb_connect_row(pid_connect_row.clone(), force_new, window, cx);
    })
    .child(env_and_tag_strip(profile, pal))
    .context_menu({
        let cb_connect = cb_connect.clone();
        move |menu: PopupMenu, _window, _cx| {
            let c1 = cb_connect.clone();
            let id1 = pid_click.clone();
            let c2 = cb_connect.clone();
            let id2 = pid_menu_newtab.clone();
            let c3 = cb_edit.clone();
            let id3 = pid_edit.clone();
            let c4 = cb_clone.clone();
            let id4 = pid_clone.clone();
            let c5 = cb_del.clone();
            let id5 = pid_del.clone();
            menu.item(
                PopupMenuItem::new("连接（复用标签）").on_click(move |_, window, cx| {
                    c1(id1.clone(), false, window, cx);
                }),
            )
            .item(
                PopupMenuItem::new("在新标签中连接").on_click(move |_, window, cx| {
                    c2(id2.clone(), true, window, cx);
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("编辑连接").on_click(move |_, window, cx| {
                    c3(id3.clone(), window, cx);
                }),
            )
            .item(
                PopupMenuItem::new("克隆（不复制凭据）").on_click(move |_, window, cx| {
                    c4(id4.clone(), window, cx);
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("删除连接").on_click(move |_, window, cx| {
                    c5(id5.clone(), window, cx);
                }),
            )
        }
    })
    .into_any_element()
}

fn env_and_tag_strip(
    profile: &ConnectionProfile,
    pal: &rus_term_view_logic::Palette,
) -> impl IntoElement + use<> {
    let tags: Vec<String> = profile.tags.iter().take(2).cloned().collect();
    div()
        .flex()
        .gap_1()
        .flex_shrink_0()
        .children(tags.into_iter().map(|t| {
            div()
                .text_xs()
                .text_color(color(&pal.ink3))
                .child(gpui_kit::SharedString::from(format!("#{t}")))
        }))
}
