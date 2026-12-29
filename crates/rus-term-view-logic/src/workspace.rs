//! `workspace.json`（version 1）读写兼容、旧版布局兼容与标签/窗格状态辅助。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{ConnectionProfile, TmuxMode, new_uuid_v4};
use crate::split_layout::{LayoutNode, SplitDir, clamp_ratio};

pub const WORKSPACE_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTab {
    pub profile: ConnectionProfile,
    pub layout: LayoutNode,
    pub active_pane_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_tag: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tmux_targets: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub version: u32,
    pub active_tab_index: usize,
    pub tabs: Vec<WorkspaceTab>,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            version: WORKSPACE_VERSION,
            active_tab_index: 0,
            tabs: Vec::new(),
        }
    }
}

/// 兼容旧版 `pane` / `first`/`second`/`direction` 以及新 `leaf`/`split` 结构。
pub fn parse_legacy_layout(raw: &Value, fallback_key: &str) -> LayoutNode {
    let Some(obj) = raw.as_object() else {
        return LayoutNode::leaf(fallback_key);
    };
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("leaf");
    match kind {
        "leaf" => {
            let id = obj
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::trim)
                .unwrap_or(fallback_key);
            LayoutNode::leaf(id)
        }
        "pane" => {
            let key = obj
                .get("paneKey")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_key);
            LayoutNode::leaf(key)
        }
        "split" => {
            let ratio = obj
                .get("ratio")
                .and_then(Value::as_f64)
                .map(|v| clamp_ratio(v as f32))
                .unwrap_or(0.5);
            let dir = match obj.get("dir").and_then(Value::as_str) {
                Some("col") => SplitDir::Col,
                Some("row") => SplitDir::Row,
                _ => {
                    if obj.get("direction").and_then(Value::as_str) == Some("vertical") {
                        SplitDir::Col
                    } else {
                        SplitDir::Row
                    }
                }
            };
            if let Some(arr) = obj.get("children").and_then(Value::as_array)
                && arr.len() >= 2
            {
                return LayoutNode::Split {
                    dir,
                    ratio,
                    children: Box::new((
                        parse_legacy_layout(&arr[0], &format!("{fallback_key}.1")),
                        parse_legacy_layout(&arr[1], &format!("{fallback_key}.2")),
                    )),
                };
            }
            LayoutNode::Split {
                dir,
                ratio,
                children: Box::new((
                    parse_legacy_layout(
                        obj.get("first").unwrap_or(&Value::Null),
                        &format!("{fallback_key}.1"),
                    ),
                    parse_legacy_layout(
                        obj.get("second").unwrap_or(&Value::Null),
                        &format!("{fallback_key}.2"),
                    ),
                )),
            }
        }
        _ => LayoutNode::leaf(fallback_key),
    }
}

pub fn sanitize_workspace(raw: &Value) -> WorkspaceState {
    let Some(obj) = raw.as_object() else {
        return WorkspaceState::default();
    };
    let mut tabs = Vec::new();
    if let Some(arr) = obj.get("tabs").and_then(Value::as_array) {
        for (index, entry) in arr.iter().enumerate() {
            let Some(profile_raw) = entry.get("profile") else {
                continue;
            };
            let Ok(profile) = serde_json::from_value::<ConnectionProfile>(profile_raw.clone())
            else {
                continue;
            };
            let Some(profile) = profile.sanitized() else {
                continue;
            };
            let fallback_key = format!("pane-{index}");
            let layout = entry
                .get("layout")
                .map(|l| parse_legacy_layout(l, &fallback_key))
                .unwrap_or_else(|| LayoutNode::leaf(&fallback_key));
            let keys = layout.leaves();
            let active_pane_key = entry
                .get("activePaneKey")
                .and_then(Value::as_str)
                .filter(|k| keys.iter().any(|item| item == k))
                .map(str::to_string)
                .unwrap_or_else(|| keys.first().cloned().unwrap_or(fallback_key));
            let custom_title = entry
                .get("customTitle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let group_tag = entry
                .get("groupTag")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let tmux_targets = entry
                .get("tmuxTargets")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(k, v)| {
                            v.as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| (k.clone(), s.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            tabs.push(WorkspaceTab {
                profile,
                layout,
                active_pane_key,
                custom_title,
                group_tag,
                tmux_targets,
            });
        }
    }
    let requested = obj
        .get("activeTabIndex")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let active_tab_index = if tabs.is_empty() {
        0
    } else {
        requested.min(tabs.len() - 1)
    };
    WorkspaceState {
        version: WORKSPACE_VERSION,
        active_tab_index,
        tabs,
    }
}

pub fn remap_layout(node: &LayoutNode, id_map: &HashMap<String, String>) -> LayoutNode {
    match node {
        LayoutNode::Leaf { session_id } => {
            LayoutNode::leaf(id_map.get(session_id).cloned().unwrap_or_else(new_uuid_v4))
        }
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => LayoutNode::Split {
            dir: *dir,
            ratio: *ratio,
            children: Box::new((
                remap_layout(&children.0, id_map),
                remap_layout(&children.1, id_map),
            )),
        },
    }
}

pub fn build_restored_tabs(ws: &WorkspaceState) -> Vec<(WorkspaceTab, HashMap<String, String>)> {
    ws.tabs
        .iter()
        .map(|tab| {
            let keys = tab.layout.leaves();
            let mut id_map = HashMap::new();
            for key in keys {
                id_map.insert(key, new_uuid_v4());
            }
            let layout = remap_layout(&tab.layout, &id_map);
            let leaves = layout.leaves();
            let active_pane = id_map
                .get(&tab.active_pane_key)
                .cloned()
                .or_else(|| leaves.first().cloned())
                .unwrap_or_default();
            let mut tmux_targets = HashMap::new();
            if tab.profile.tmux_mode != TmuxMode::Off {
                for (old_key, new_id) in &id_map {
                    if let Some(name) = tab.tmux_targets.get(old_key) {
                        tmux_targets.insert(new_id.clone(), name.clone());
                    }
                }
            }
            let mut restored = tab.clone();
            restored.layout = layout;
            restored.active_pane_key = active_pane;
            restored.tmux_targets = tmux_targets;
            (restored, id_map)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedTabSnapshot {
    pub profile: ConnectionProfile,
    pub layout: LayoutNode,
    pub active_pane_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_tag: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tmux_targets: HashMap<String, String>,
}

#[derive(Default)]
pub struct ClosedTabStack {
    items: Vec<ClosedTabSnapshot>,
}

impl ClosedTabStack {
    pub fn push(&mut self, snap: ClosedTabSnapshot) {
        self.items.push(snap);
        while self.items.len() > 10 {
            self.items.remove(0);
        }
    }

    pub fn pop(&mut self) -> Option<ClosedTabSnapshot> {
        self.items.pop()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
