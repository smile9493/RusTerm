//! 纯 Rust 标签集合模型：标签新建/关闭/重开、顺序调整、循环切换、分屏增删合并与标题解析。

use std::collections::HashMap;

use crate::model::{
    ConnectionProfile, TabTitleMode, new_uuid_v4, resolve_tab_title_with_preference,
};
use crate::split_layout::{LayoutNode, SplitDir};
use crate::workspace::{
    ClosedTabSnapshot, ClosedTabStack, WorkspaceState, WorkspaceTab, build_restored_tabs,
    remap_layout,
};

#[derive(Clone, Debug)]
pub struct TabModel {
    pub id: String,
    pub profile: ConnectionProfile,
    pub layout: LayoutNode,
    pub active_pane_key: String,
    pub custom_title: Option<String>,
    pub group_tag: Option<String>,
    pub tmux_targets: HashMap<String, String>,
    pub osc_titles: HashMap<String, String>,
    pub maximized_pane: Option<String>,
}

impl TabModel {
    pub fn new(profile: ConnectionProfile, first_pane_id: impl Into<String>) -> Self {
        let pane_id = first_pane_id.into();
        Self {
            id: new_uuid_v4(),
            profile,
            layout: LayoutNode::leaf(&pane_id),
            active_pane_key: pane_id,
            custom_title: None,
            group_tag: None,
            tmux_targets: HashMap::new(),
            osc_titles: HashMap::new(),
            maximized_pane: None,
        }
    }

    pub fn leaves(&self) -> Vec<String> {
        self.layout.leaves()
    }

    pub fn title(&self, mode: TabTitleMode) -> String {
        let osc = self
            .osc_titles
            .get(&self.active_pane_key)
            .map(String::as_str);
        let prefer_profile = mode == TabTitleMode::Profile;
        resolve_tab_title_with_preference(
            self.custom_title.as_deref(),
            osc,
            &self.profile.name,
            prefer_profile,
        )
    }

    pub fn is_primary_pane(&self, pane_id: &str) -> bool {
        self.leaves().first().is_some_and(|first| first == pane_id)
    }

    pub fn to_workspace_tab(&self) -> WorkspaceTab {
        WorkspaceTab {
            profile: self.profile.clone(),
            layout: self.layout.clone(),
            active_pane_key: self.active_pane_key.clone(),
            custom_title: self.custom_title.clone(),
            group_tag: self.group_tag.clone(),
            tmux_targets: self.tmux_targets.clone(),
        }
    }

    pub fn to_closed_snapshot(&self) -> ClosedTabSnapshot {
        let w = self.to_workspace_tab();
        ClosedTabSnapshot {
            profile: w.profile,
            layout: w.layout,
            active_pane_key: w.active_pane_key,
            custom_title: w.custom_title,
            group_tag: w.group_tag,
            tmux_targets: w.tmux_targets,
        }
    }
}

#[derive(Default)]
pub struct TabsModel {
    pub tabs: Vec<TabModel>,
    pub active_index: usize,
    pub closed_stack: ClosedTabStack,
}

impl TabsModel {
    pub fn active_tab(&self) -> Option<&TabModel> {
        self.tabs.get(self.active_index)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut TabModel> {
        self.tabs.get_mut(self.active_index)
    }

    pub fn index_of(&self, tab_id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == tab_id)
    }

    pub fn active_tab_id(&self) -> Option<String> {
        self.active_tab().map(|t| t.id.clone())
    }

    pub fn push_tab(&mut self, tab: TabModel) -> usize {
        self.tabs.push(tab);
        self.active_index = self.tabs.len() - 1;
        self.active_index
    }

    /// 查找连接对应的已有标签（优先当前激活标签，其次按标签顺序）。
    pub fn find_by_profile_id(&self, profile_id: &str) -> Option<usize> {
        if let Some(cur) = self.active_tab()
            && cur.profile.id.as_deref() == Some(profile_id)
        {
            return Some(self.active_index);
        }
        self.tabs
            .iter()
            .position(|t| t.profile.id.as_deref() == Some(profile_id))
    }

    /// 关闭指定索引的标签；返回被关闭的标签（调用方负责释放 PTY/SSH 连接）。
    pub fn close_index(&mut self, index: usize) -> Option<TabModel> {
        if index >= self.tabs.len() {
            return None;
        }
        let removed = self.tabs.remove(index);
        self.closed_stack.push(removed.to_closed_snapshot());
        self.clamp_active_after_close(index);
        Some(removed)
    }

    fn clamp_active_after_close(&mut self, closed_index: usize) {
        if self.tabs.is_empty() {
            self.active_index = 0;
            return;
        }
        if self.active_index > closed_index {
            self.active_index -= 1;
        } else if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        }
    }

    /// `Ctrl+Shift+T`：重开最近关闭的标签，恢复布局与标题（映射为新窗格 ID）。
    pub fn reopen_last_closed(&mut self) -> Option<String> {
        let snap = self.closed_stack.pop()?;
        let ws = WorkspaceState {
            version: 1,
            active_tab_index: 0,
            tabs: vec![WorkspaceTab {
                profile: snap.profile,
                layout: snap.layout,
                active_pane_key: snap.active_pane_key,
                custom_title: snap.custom_title,
                group_tag: snap.group_tag,
                tmux_targets: snap.tmux_targets,
            }],
        };
        let rebuilt = build_restored_tabs(&ws).into_iter().next()?;
        let (tab_ws, _) = rebuilt;
        let tab = self.tab_from_workspace_tab(tab_ws);
        let id = tab.id.clone();
        self.tabs.push(tab);
        self.active_index = self.tabs.len() - 1;
        Some(id)
    }

    fn tab_from_workspace_tab(&self, w: WorkspaceTab) -> TabModel {
        let leaves = w.layout.leaves();
        TabModel {
            id: new_uuid_v4(),
            profile: w.profile,
            active_pane_key: if leaves.iter().any(|l| l == &w.active_pane_key) {
                w.active_pane_key
            } else {
                leaves.first().cloned().unwrap_or_default()
            },
            layout: w.layout,
            custom_title: w.custom_title,
            group_tag: w.group_tag,
            tmux_targets: w.tmux_targets,
            osc_titles: HashMap::new(),
            maximized_pane: None,
        }
    }

    pub fn reorder_before(&mut self, dragged_id: &str, target_id: &str) -> bool {
        if dragged_id == target_id {
            return false;
        }
        let Some(from) = self.index_of(dragged_id) else {
            return false;
        };
        let Some(to) = self.index_of(target_id) else {
            return false;
        };
        if from == to {
            return false;
        }
        let active_id = self.active_tab_id();
        let moved = self.tabs.remove(from);
        self.tabs.insert(to, moved);
        if let Some(aid) = active_id {
            self.active_index = self.index_of(&aid).unwrap_or(0);
        }
        true
    }

    /// `Ctrl+Tab` / `Ctrl+Shift+Tab`：循环切换标签。
    pub fn cycle_active(&mut self, delta: isize) -> Option<String> {
        let len = self.tabs.len();
        if len == 0 {
            return None;
        }
        let next = (self.active_index as isize + delta).rem_euclid(len as isize) as usize;
        self.active_index = next;
        self.active_tab_id()
    }

    pub fn set_active_by_id(&mut self, tab_id: &str) -> bool {
        if let Some(idx) = self.index_of(tab_id) {
            self.active_index = idx;
            true
        } else {
            false
        }
    }

    pub fn split_pane_in(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        dir: SplitDir,
        new_pane_id: &str,
    ) -> bool {
        let Some(idx) = self.index_of(tab_id) else {
            return false;
        };
        let tab = &mut self.tabs[idx];
        if !tab.layout.contains(pane_id) {
            return false;
        }
        tab.layout = tab.layout.split_leaf(pane_id, dir, new_pane_id);
        tab.active_pane_key = new_pane_id.to_string();
        true
    }

    /// 关闭单个窗格：合并父节点；若关闭的是最后一个窗格则关闭整个标签。
    /// 返回 `(所属 tab_id, 剩余窗格 ID 列表)`；标签被一并关闭时剩余列表为空。
    pub fn close_pane_in(&mut self, pane_id: &str) -> (String, Vec<String>) {
        let Some(idx) = self.tabs.iter().position(|t| t.layout.contains(pane_id)) else {
            return (String::new(), Vec::new());
        };
        let tab_id = self.tabs[idx].id.clone();
        if self.tabs[idx].layout.leaves().len() <= 1 {
            self.close_index(idx);
            return (tab_id, Vec::new());
        }
        let Some(remaining_layout) = self.tabs[idx].layout.remove_leaf(pane_id) else {
            self.close_index(idx);
            return (tab_id, Vec::new());
        };
        let remaining = remaining_layout.leaves();
        {
            let tab = &mut self.tabs[idx];
            tab.layout = remaining_layout;
            if tab.maximized_pane.as_deref() == Some(pane_id) {
                tab.maximized_pane = None;
            }
            if !remaining.iter().any(|id| id == &tab.active_pane_key) {
                tab.active_pane_key = remaining[0].clone();
            }
        }
        (tab_id, remaining)
    }

    pub fn set_ratio(&mut self, tab_id: &str, path: &[usize], ratio: f32) -> bool {
        let Some(idx) = self.index_of(tab_id) else {
            return false;
        };
        self.tabs[idx].layout.set_ratio_at_path(path, ratio)
    }

    pub fn to_workspace_state(&self) -> WorkspaceState {
        WorkspaceState {
            version: 1,
            active_tab_index: self.active_index.min(self.tabs.len().saturating_sub(1)),
            tabs: self.tabs.iter().map(TabModel::to_workspace_tab).collect(),
        }
    }

    pub fn restore_from_workspace(ws: &WorkspaceState) -> Self {
        let mut out = Self::default();
        for (wtab, _) in build_restored_tabs(ws) {
            let tab = out.tab_from_workspace_tab(wtab);
            out.tabs.push(tab);
        }
        out.active_index = if out.tabs.is_empty() {
            0
        } else {
            ws.active_tab_index.min(out.tabs.len() - 1)
        };
        out
    }

    /// 供外部把旧 `pane` 键布局重映射到新 UUID 时复用。
    pub fn remap_node(node: &LayoutNode, map: &HashMap<String, String>) -> LayoutNode {
        remap_layout(node, map)
    }
}
