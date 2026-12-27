//! 终端网格 GPUI 自绘 Element：显式 `col * cell_w` 定位（跳过宽字符 spacer），背景同行同色合并 quad。

use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, Element, ElementId, ElementInputHandler,
    EntityInputHandler, Font, FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, Pixels, Refineable, SharedString, Style, StyleRefinement, Styled, TextAlign, TextRun,
    Window, WindowTextSystem, fill, outline, point, px, rgb, size,
};
use rus_term_terminal::snapshot::{CellSnapshot, TermSnapshot};

pub const GRID_PADDING_X: f32 = 10.0;
pub const GRID_PADDING_Y: f32 = 8.0;
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_MARGIN: f32 = 4.0;

/// 终端绘制样式配置（字体与 token 颜色由外层注入）。
#[derive(Clone)]
pub struct TerminalStyle {
    pub mono_font: String,
    pub font_size: Pixels,
    pub line_height_ratio: f32,
    pub cursor: Hsla,
    pub scrollbar_thumb: Hsla,
    pub preedit_bg: Hsla,
    pub preedit_fg: Hsla,
    pub stroke: Hsla,
}

/// 轻量度量句柄，封装等宽字符步进与行高计算。
pub struct WindowTextSystemHandle<'a> {
    text_system: &'a WindowTextSystem,
    mono_font: String,
    font_size: Pixels,
    line_height_ratio: f32,
}

impl<'a> WindowTextSystemHandle<'a> {
    pub fn new(
        text_system: &'a WindowTextSystem,
        mono: &str,
        font_size: Pixels,
        ratio: f32,
    ) -> Self {
        Self {
            text_system,
            mono_font: mono.to_string(),
            font_size,
            line_height_ratio: ratio,
        }
    }

    pub fn metrics(&self) -> (Pixels, Pixels) {
        let font = base_font(&self.mono_font, false, false);
        let font_id = self.text_system.resolve_font(&font);
        let cell_w = self
            .text_system
            .ch_advance(font_id, self.font_size)
            .unwrap_or(px(8.0));
        let cell_h = (self.font_size * self.line_height_ratio).round();
        (cell_w, cell_h)
    }
}

/// 网格预计算度量结果，供 paint 阶段使用。
pub struct GridGeometry {
    pub cell_w: Pixels,
    pub cell_h: Pixels,
    pub origin_x: Pixels,
    pub origin_y: Pixels,
}

/// 自绘终端网格 Element。
type BoundsCallback = Box<dyn for<'a> Fn(Bounds<Pixels>, &WindowTextSystemHandle<'a>, &mut App)>;

pub struct TerminalElement<V: EntityInputHandler + 'static> {
    snapshot: TermSnapshot,
    marked_text: Option<String>,
    style: TerminalStyle,
    view: gpui_kit::Entity<V>,
    focus_handle: gpui_kit::FocusHandle,
    on_bounds: BoundsCallback,
    style_refinement: StyleRefinement,
}

impl<V: EntityInputHandler + 'static> TerminalElement<V> {
    pub fn new(
        snapshot: TermSnapshot,
        marked_text: Option<String>,
        style: TerminalStyle,
        view: gpui_kit::Entity<V>,
        focus_handle: gpui_kit::FocusHandle,
        on_bounds: impl Fn(Bounds<Pixels>, &WindowTextSystemHandle<'_>, &mut App) + 'static,
    ) -> Self {
        Self {
            snapshot,
            marked_text,
            style,
            view,
            focus_handle,
            on_bounds: Box::new(on_bounds),
            style_refinement: StyleRefinement::default(),
        }
    }
}

impl<V: EntityInputHandler + 'static> Styled for TerminalElement<V> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style_refinement
    }
}

impl<V: EntityInputHandler + 'static> Element for TerminalElement<V> {
    type RequestLayoutState = Style;
    type PrepaintState = GridGeometry;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style_refinement);
        let layout_id = window.request_layout(style.clone(), [], cx);
        (layout_id, style)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let ts = WindowTextSystemHandle::new(
            window.text_system(),
            &self.style.mono_font,
            self.style.font_size,
            self.style.line_height_ratio,
        );
        (self.on_bounds)(bounds, &ts, cx);
        let (cell_w, cell_h) = ts.metrics();
        GridGeometry {
            cell_w,
            cell_h,
            origin_x: bounds.origin.x + px(GRID_PADDING_X),
            origin_y: bounds.origin.y + px(GRID_PADDING_Y),
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input_handler = ElementInputHandler::new(bounds, self.view.clone());
        window.handle_input(&self.focus_handle, input_handler, cx);
        style.paint(bounds, window, cx, |window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint_terminal(
                    bounds,
                    prepaint,
                    &self.snapshot,
                    self.marked_text.as_deref(),
                    &self.style,
                    window,
                    cx,
                );
            });
        });
    }
}

fn base_font(mono: &str, bold: bool, italic: bool) -> Font {
    Font {
        family: SharedString::from(mono.to_string()),
        features: Default::default(),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

fn pack_hsla(rgb_u32: u32) -> Hsla {
    rgb(rgb_u32).into()
}

struct CellTextPaint<'a> {
    cell: &'a CellSnapshot,
    origin: gpui_kit::Point<Pixels>,
    line_h: Pixels,
    font_size: Pixels,
    mono_font: &'a str,
    text_system: &'a WindowTextSystem,
}

fn paint_terminal(
    bounds: Bounds<Pixels>,
    geo: &GridGeometry,
    snap: &TermSnapshot,
    marked_text: Option<&str>,
    style: &TerminalStyle,
    window: &mut Window,
    cx: &mut App,
) {
    window.paint_quad(fill(bounds, pack_hsla(snap.default_bg)));
    let cols = usize::from(snap.size.cols);
    let rows = usize::from(snap.size.rows);
    let font_size = style.font_size;
    let text_system = window.text_system().clone();
    let line_h = geo.cell_h;

    // 1. 背景与选区：同行相同颜色合并为单个 quad。
    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            let cell = &snap.cells[row * cols + col];
            let bg = cell.bg;
            let mut end = col + 1;
            while end < cols && snap.cells[row * cols + end].bg == bg {
                end += 1;
            }
            let w = geo.cell_w * (end - col) as f32;
            let origin = point(
                geo.origin_x + geo.cell_w * col as f32,
                geo.origin_y + geo.cell_h * row as f32,
            );
            window.paint_quad(fill(
                Bounds::new(origin, size(w, geo.cell_h)),
                pack_hsla(bg),
            ));
            col = end;
        }
    }

    // 2. 字符：按 col_start * cell_w 显式定位，跳过宽字符 spacer。
    for row in 0..rows {
        let y = geo.origin_y + geo.cell_h * row as f32;
        for col in 0..cols {
            let cell = &snap.cells[row * cols + col];
            if cell.wide_spacer || cell.ch == ' ' || cell.ch == '\0' {
                continue;
            }
            let x = geo.origin_x + geo.cell_w * col as f32;
            paint_cell_text(
                CellTextPaint {
                    cell,
                    origin: point(x, y),
                    line_h,
                    font_size,
                    mono_font: &style.mono_font,
                    text_system: &text_system,
                },
                window,
                cx,
            );
        }
    }

    paint_cursor_and_preedit(snap, geo, marked_text, style, &text_system, window, cx);
    paint_scrollbar(bounds, geo, snap, style, window);
}

fn paint_cell_text(p: CellTextPaint<'_>, window: &mut Window, cx: &mut App) {
    let cell = p.cell;
    let text: SharedString = SharedString::from(cell.ch.to_string());
    let run = TextRun {
        len: text.len(),
        font: base_font(p.mono_font, cell.bold, cell.italic),
        color: pack_hsla(cell.fg),
        background_color: None,
        underline: if cell.underline {
            Some(gpui_kit::UnderlineStyle {
                thickness: px(1.0),
                color: Some(pack_hsla(cell.fg)),
                wavy: false,
            })
        } else {
            None
        },
        strikethrough: if cell.strikeout {
            Some(gpui_kit::StrikethroughStyle {
                thickness: px(1.0),
                color: Some(pack_hsla(cell.fg)),
            })
        } else {
            None
        },
    };
    let shaped = p.text_system.shape_line(text, p.font_size, &[run], None);
    let _ = shaped.paint(p.origin, p.line_h, TextAlign::Left, None, window, cx);
}

fn paint_cursor_and_preedit(
    snap: &TermSnapshot,
    geo: &GridGeometry,
    marked_text: Option<&str>,
    style: &TerminalStyle,
    text_system: &WindowTextSystem,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((row, col)) = snap.cursor else {
        return;
    };
    let x = geo.origin_x + geo.cell_w * col as f32;
    let y = geo.origin_y + geo.cell_h * row as f32;
    window.paint_quad(fill(
        Bounds::new(point(x, y), size(px(1.6), geo.cell_h)),
        style.cursor,
    ));

    let Some(preedit) = marked_text.filter(|t| !t.is_empty()) else {
        return;
    };
    let overlay_x = x + geo.cell_w;
    let font = base_font(&style.mono_font, false, false);
    let font_id = text_system.resolve_font(&font);
    let advance = text_system
        .ch_advance(font_id, style.font_size)
        .unwrap_or(geo.cell_w);
    let preedit_len = preedit.chars().count() as f32;
    let box_w = (advance * preedit_len + px(12.0)).max(px(36.0));
    let mut box_y = y - geo.cell_h - px(4.0);
    if box_y < geo.origin_y {
        box_y = y + geo.cell_h + px(4.0);
    }
    let box_bounds = Bounds::new(point(overlay_x, box_y), size(box_w, geo.cell_h));
    let mut quad = fill(box_bounds, style.preedit_bg);
    quad.corner_radii = (px(4.0)).into();
    quad.border_widths = (px(1.0)).into();
    quad.border_color = style.stroke;
    quad.border_style = BorderStyle::Solid;
    window.paint_quad(quad);
    let mut outline_quad = outline(box_bounds, style.stroke, BorderStyle::Solid);
    outline_quad.corner_radii = (px(4.0)).into();
    window.paint_quad(outline_quad);
    let run = TextRun {
        len: preedit.len(),
        font,
        color: style.preedit_fg,
        background_color: None,
        underline: Some(gpui_kit::UnderlineStyle {
            thickness: px(1.0),
            color: Some(style.preedit_fg),
            wavy: false,
        }),
        strikethrough: None,
    };
    let shaped = text_system.shape_line(preedit.to_string().into(), style.font_size, &[run], None);
    let _ = shaped.paint(
        point(overlay_x + px(6.0), box_y),
        geo.cell_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint_scrollbar(
    bounds: Bounds<Pixels>,
    _geo: &GridGeometry,
    snap: &TermSnapshot,
    style: &TerminalStyle,
    window: &mut Window,
) {
    if snap.alt_screen {
        return;
    }
    let total_rows = rows_total_estimate(snap);
    let rows = usize::from(snap.size.rows);
    if total_rows <= rows {
        return;
    }
    let track_h = bounds.size.height - px(GRID_PADDING_Y * 2.0);
    let thumb_h = (track_h * (rows as f32 / total_rows as f32)).max(px(24.0));
    let max_offset = total_rows - rows;
    let offset = snap.display_offset.min(max_offset);
    let ratio = 1.0 - (offset as f32 / max_offset.max(1) as f32);
    let y = bounds.origin.y + px(GRID_PADDING_Y) + (track_h - thumb_h) * ratio;
    let x = bounds.right() - px(SCROLLBAR_WIDTH + SCROLLBAR_MARGIN);
    let mut quad = fill(
        Bounds::new(point(x, y), size(px(SCROLLBAR_WIDTH), thumb_h)),
        style.scrollbar_thumb,
    );
    quad.corner_radii = (px(3.0)).into();
    window.paint_quad(quad);
}

fn rows_total_estimate(snap: &TermSnapshot) -> usize {
    usize::from(snap.size.rows) + snap.history_size
}
