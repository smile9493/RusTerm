//! 二叉树分屏：切分、合并、比例夹取、方向几何导航与拖拽命中路径。

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    Row,
    Col,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavDir {
    Left,
    Right,
    Up,
    Down,
}

pub const MIN_RATIO: f32 = 0.15;
pub const MAX_RATIO: f32 = 0.85;

pub fn clamp_ratio(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_RATIO, MAX_RATIO)
    } else {
        0.5
    }
}

fn deserialize_ratio<'de, D>(d: D) -> Result<f32, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<f32>::deserialize(d)?;
    Ok(clamp_ratio(opt.unwrap_or(0.5)))
}

/// JSON 结构对齐 `shared.ts` 的 `LayoutNode`：`{ type: "leaf", sessionId }` / `{ type: "split", dir, ratio, children }`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum LayoutNode {
    #[serde(rename = "leaf")]
    Leaf { session_id: String },
    #[serde(rename = "split")]
    Split {
        dir: SplitDir,
        #[serde(default = "half", deserialize_with = "deserialize_ratio")]
        ratio: f32,
        children: Box<(LayoutNode, LayoutNode)>,
    },
}

fn half() -> f32 {
    0.5
}

impl LayoutNode {
    pub fn leaf(session_id: impl Into<String>) -> Self {
        Self::Leaf {
            session_id: session_id.into(),
        }
    }

    pub fn contains(&self, session_id: &str) -> bool {
        match self {
            Self::Leaf { session_id: id } => id == session_id,
            Self::Split { children, .. } => {
                children.0.contains(session_id) || children.1.contains(session_id)
            }
        }
    }

    pub fn leaves(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf { session_id } => out.push(session_id.clone()),
            Self::Split { children, .. } => {
                children.0.collect_leaves(out);
                children.1.collect_leaves(out);
            }
        }
    }

    /// 目标叶子存在时替换为 `[原叶子, 新叶子]`；目标不存在返回原树克隆不变。
    pub fn split_leaf(&self, target_id: &str, dir: SplitDir, new_id: &str) -> Self {
        match self {
            Self::Leaf { session_id } if session_id == target_id => Self::Split {
                dir,
                ratio: 0.5,
                children: Box::new((
                    self.clone(),
                    Self::Leaf {
                        session_id: new_id.to_string(),
                    },
                )),
            },
            Self::Leaf { .. } => self.clone(),
            Self::Split {
                dir: cur_dir,
                ratio,
                children,
            } => Self::Split {
                dir: *cur_dir,
                ratio: *ratio,
                children: Box::new((
                    children.0.split_leaf(target_id, dir, new_id),
                    children.1.split_leaf(target_id, dir, new_id),
                )),
            },
        }
    }

    /// 移除目标叶子并折叠单子节点父分支；不存在时原样返回。
    pub fn remove_leaf(&self, session_id: &str) -> Option<Self> {
        match self {
            Self::Leaf { session_id: id } => {
                if id == session_id {
                    None
                } else {
                    Some(self.clone())
                }
            }
            Self::Split {
                dir,
                ratio,
                children,
            } => {
                let left = children.0.remove_leaf(session_id);
                let right = children.1.remove_leaf(session_id);
                match (left, right) {
                    (None, None) => None,
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (Some(l), Some(r)) => Some(Self::Split {
                        dir: *dir,
                        ratio: *ratio,
                        children: Box::new((l, r)),
                    }),
                }
            }
        }
    }

    pub fn set_ratio_at_path(&mut self, path: &[usize], ratio: f32) -> bool {
        if path.is_empty() {
            if let Self::Split { ratio: r, .. } = self {
                *r = clamp_ratio(ratio);
                return true;
            }
            return false;
        }
        match self {
            Self::Split { children, .. } => {
                let idx = path[0];
                let child = if idx == 0 {
                    &mut children.0
                } else if idx == 1 {
                    &mut children.1
                } else {
                    return false;
                };
                child.set_ratio_at_path(&path[1..], ratio)
            }
            Self::Leaf { .. } => false,
        }
    }
}

/// 归一化矩形 `[x, y, w, h]`（0..1 相对父工作区），由树与比例确定性计算。
pub type NormRect = [f32; 4];

pub fn layout_rects(node: &LayoutNode) -> Vec<(String, NormRect)> {
    let mut out = Vec::new();
    collect_rects(node, [0.0, 0.0, 1.0, 1.0], &mut out);
    out
}

fn collect_rects(node: &LayoutNode, rect: NormRect, out: &mut Vec<(String, NormRect)>) {
    match node {
        LayoutNode::Leaf { session_id } => out.push((session_id.clone(), rect)),
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => {
            let r = clamp_ratio(*ratio);
            let [x, y, w, h] = rect;
            match dir {
                SplitDir::Row => {
                    collect_rects(&children.0, [x, y, w * r, h], out);
                    collect_rects(&children.1, [x + w * r, y, w * (1.0 - r), h], out);
                }
                SplitDir::Col => {
                    collect_rects(&children.0, [x, y, w, h * r], out);
                    collect_rects(&children.1, [x, y + h * r, w, h * (1.0 - r)], out);
                }
            }
        }
    }
}

/// 与 TS `findNeighborPane` 一致：主投影必须重叠（或紧邻接缝），方向距离 ×10 + 中心偏差最小者胜出。
pub fn find_neighbor(
    rects: &[(String, NormRect)],
    current_id: &str,
    dir: NavDir,
) -> Option<String> {
    let cur = &rects.iter().find(|(id, _)| id == current_id)?.1;
    let [cx0, cy0, cw, ch] = *cur;
    let (cx, cy) = (cx0 + cw / 2.0, cy0 + ch / 2.0);
    let (cur_left, cur_right, cur_top, cur_bottom) = (cx0, cx0 + cw, cy0, cy0 + ch);
    let unit = cw.max(ch).max(0.0001);
    let mut best: Option<(f32, String)> = None;
    for (id, r) in rects {
        if id == current_id {
            continue;
        }
        let [x, y, w, h] = *r;
        let overlap_x = (cur_right.min(x + w) - cur_left.max(x)).max(0.0) / unit;
        let overlap_y = (cur_bottom.min(y + h) - cur_top.max(y)).max(0.0) / unit;
        let center_x = x + w / 2.0;
        let center_y = y + h / 2.0;
        let (primary, cross, overlap) = match dir {
            NavDir::Left => (cur_left - (x + w), (center_y - cy).abs(), overlap_y),
            NavDir::Right => (x - cur_right, (center_y - cy).abs(), overlap_y),
            NavDir::Up => (cur_top - (y + h), (center_x - cx).abs(), overlap_x),
            NavDir::Down => (y - cur_bottom, (center_x - cx).abs(), overlap_x),
        };
        let scale = unit;
        if primary < -0.004 * scale || overlap <= 0.004 * scale {
            continue;
        }
        let score = primary.max(0.0) * 10.0 / scale + cross / scale;
        if best.as_ref().is_none_or(|(b, _)| score < *b) {
            best = Some((score, id.clone()));
        }
    }
    best.map(|(_, id)| id)
}

/// 在 `path`（0/1 序列）末端更新子树；用于拖拽分隔线。
pub fn with_ratio_at_path(node: &LayoutNode, path: &[usize], ratio: f32) -> LayoutNode {
    let mut out = node.clone();
    out.set_ratio_at_path(path, ratio);
    out
}
