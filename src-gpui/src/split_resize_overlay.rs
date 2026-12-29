//! 分屏拖拽比例计算与根容器尺寸探针：根据根工作区像素宽高沿路径推导父分支尺寸，
//! 拖动分隔线时按像素增量换算新比例（限制在 0.15–0.85）。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, Element, GlobalElementId, InspectorElementId, LayoutId, MouseButton, Pixels,
    Style, Window,
};
use rus_term_view_logic::split_layout::{LayoutNode, SplitDir, clamp_ratio};

pub type BoundsCell = Rc<RefCell<Bounds<Pixels>>>;

/// 将分隔线二叉路径编码为稳定整数 ID（0/1 位序列，空路径为 0）。
pub fn encode_path(path: &[usize]) -> u64 {
    let mut acc = 1_u64;
    for &step in path {
        acc = (acc << 1) | (step as u64 & 1);
    }
    acc
}

pub fn new_bounds_cell() -> BoundsCell {
    Rc::new(RefCell::new(Bounds::new(
        gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
        gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(700.)),
    )))
}

#[derive(Clone, Debug)]
pub struct DividerDragSession {
    pub path: Vec<usize>,
    pub dir: SplitDir,
    pub start_x: f32,
    pub start_y: f32,
    pub initial_ratio: f32,
    pub parent_w: f32,
    pub parent_h: f32,
}

pub type DragSlot = Rc<RefCell<Option<DividerDragSession>>>;

pub fn new_drag_slot() -> DragSlot {
    Rc::new(RefCell::new(None))
}

/// 从根容器宽度/高度沿 `path` 逐级乘上对应子分支占比，得到目标 Split 父分支的像素宽高。
pub fn branch_size_for_path(
    root: &LayoutNode,
    path: &[usize],
    root_w: f32,
    root_h: f32,
) -> Option<(f32, f32)> {
    let mut node = root;
    let (mut w, mut h) = (root_w, root_h);
    for &step in path {
        let LayoutNode::Split {
            dir,
            ratio,
            children,
        } = node
        else {
            return None;
        };
        let r = clamp_ratio(*ratio);
        let frac = if step == 0 { r } else { 1.0 - r };
        match dir {
            SplitDir::Row => w *= frac,
            SplitDir::Col => h *= frac,
        }
        node = if step == 0 { &children.0 } else { &children.1 };
    }
    Some((w, h))
}

pub fn ratio_from_drag(drag: &DividerDragSession, pos_x: f32, pos_y: f32) -> f32 {
    match drag.dir {
        SplitDir::Row => drag.initial_ratio + (pos_x - drag.start_x) / drag.parent_w.max(1.0),
        SplitDir::Col => drag.initial_ratio + (pos_y - drag.start_y) / drag.parent_h.max(1.0),
    }
}

pub type RatioChangeCallback = std::sync::Arc<dyn Fn(Vec<usize>, f32, &mut App)>;

/// 置于分屏根容器的不可见探针：实时记录工作区矩形，并接管全局鼠标移动/抬起完成分隔线拖拽。
pub struct SplitDragProbe {
    pub drag_slot: DragSlot,
    pub on_ratio_change: RatioChangeCallback,
}

impl Element for SplitDragProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::ElementId> {
        Some("split-drag-probe".into())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: gpui_kit::Position::Absolute,
            size: gpui_kit::Size {
                width: gpui_kit::px(0.).into(),
                height: gpui_kit::px(0.).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        use gpui_kit::DispatchPhase;
        let slot = self.drag_slot.clone();
        let on_ratio = self.on_ratio_change.clone();
        window.on_mouse_event(
            move |ev: &gpui_kit::MouseMoveEvent, phase: DispatchPhase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                if let Some(drag) = slot.borrow().clone() {
                    let ratio =
                        ratio_from_drag(&drag, ev.position.x.as_f32(), ev.position.y.as_f32());
                    on_ratio(drag.path.clone(), clamp_ratio(ratio), cx);
                    window.refresh();
                }
            },
        );
        let slot_up = self.drag_slot.clone();
        window.on_mouse_event(
            move |ev: &gpui_kit::MouseUpEvent, phase: DispatchPhase, window, _| {
                if phase == DispatchPhase::Bubble
                    && ev.button == MouseButton::Left
                    && slot_up.borrow().is_some()
                {
                    *slot_up.borrow_mut() = None;
                    window.refresh();
                }
            },
        );
    }
}

pub fn render_root_bounds_tracker(cell: BoundsCell) -> impl gpui_kit::IntoElement {
    RootBoundsTracker { cell }
}

struct RootBoundsTracker {
    cell: BoundsCell,
}

impl Element for RootBoundsTracker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: gpui_kit::Position::Absolute,
            size: gpui_kit::Size {
                width: gpui_kit::relative(1.).into(),
                height: gpui_kit::relative(1.).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
        if bounds.size.width.as_f32() > 10.0 && bounds.size.height.as_f32() > 10.0 {
            *self.cell.borrow_mut() = bounds;
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}
