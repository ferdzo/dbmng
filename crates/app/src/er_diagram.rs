use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use dbmng_core::{
    edge_anchor_points, ErDiagramData, ErTableNode, SessionId, ER_HEADER_HEIGHT,
    ER_MAX_VISIBLE_COLS, ER_ROW_HEIGHT,
};
use dbmng_database::TableKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::theme::GraphitePalette;

#[derive(Debug, Clone)]
pub enum ErDiagramEvent {
    BrowseTable {
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
    },
    InspectTable {
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
    },
    CopyExport {
        text: String,
        label: &'static str,
    },
    Refresh,
    Close,
}

#[derive(Debug, Clone, Copy)]
enum DragMode {
    Pan {
        start_mouse: Point<Pixels>,
        start_pan: Point<f32>,
    },
    Node {
        idx: usize,
        start_mouse: Point<Pixels>,
        start_pos: (f32, f32),
    },
}

pub struct ErDiagramView {
    pub conn_id: Uuid,
    pub conn_name: String,
    pub session_id: SessionId,
    pub database: String,
    pub namespace: Option<String>,
    palette: GraphitePalette,

    data: Option<ErDiagramData>,
    loading: bool,
    error: Option<String>,

    filter_input: Entity<InputState>,
    filter_text: String,

    pan: Point<f32>,
    zoom: f32,
    selected_node: Option<usize>,
    hovered_node: Option<usize>,
    drag_mode: Option<DragMode>,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ErDiagramEvent> for ErDiagramView {}

impl ErDiagramView {
    pub fn new(
        conn_id: Uuid,
        conn_name: String,
        session_id: SessionId,
        database: String,
        namespace: Option<String>,
        palette: GraphitePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter tables...")
                .clean_on_escape()
        });
        let sub = cx.subscribe_in(&filter_input, window, |this, state, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.filter_text = state.read(cx).value().trim().to_ascii_lowercase();
                cx.notify();
            }
        });

        Self {
            conn_id,
            conn_name,
            session_id,
            database,
            namespace,
            palette,
            data: None,
            loading: true,
            error: None,
            filter_input,
            filter_text: String::new(),
            pan: point(20.0, 20.0),
            zoom: 1.0,
            selected_node: None,
            hovered_node: None,
            drag_mode: None,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            _subscriptions: vec![sub],
        }
    }

    pub fn set_palette(&mut self, palette: GraphitePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        if loading {
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_data(&mut self, data: ErDiagramData, cx: &mut Context<Self>) {
        self.data = Some(data);
        self.loading = false;
        self.error = None;
        self.selected_node = None;
        self.hovered_node = None;
        self.fit_to_view();
        cx.notify();
    }

    pub fn set_error(&mut self, err: String, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = Some(err);
        cx.notify();
    }

    fn visible_node_indices(&self) -> HashSet<usize> {
        let Some(data) = &self.data else {
            return HashSet::new();
        };
        if self.filter_text.is_empty() {
            return (0..data.tables.len()).collect();
        }
        let mut matched: HashSet<usize> = data
            .tables
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.name.to_ascii_lowercase().contains(&self.filter_text)
                    || t.namespace.to_ascii_lowercase().contains(&self.filter_text)
            })
            .map(|(i, _)| i)
            .collect();
        // Include direct FK neighbors of matched tables so relationships remain visible.
        let direct = matched.clone();
        for edge in &data.edges {
            if direct.contains(&edge.from_idx) {
                matched.insert(edge.to_idx);
            }
            if direct.contains(&edge.to_idx) {
                matched.insert(edge.from_idx);
            }
        }
        matched
    }

    fn fit_to_view(&mut self) {
        let Some(data) = &self.data else {
            return;
        };
        if data.tables.is_empty() {
            self.pan = point(20.0, 20.0);
            self.zoom = 1.0;
            return;
        }
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for t in &data.tables {
            min_x = min_x.min(t.x);
            min_y = min_y.min(t.y);
            max_x = max_x.max(t.x + t.width);
            max_y = max_y.max(t.y + t.height);
        }
        let bounds = self.canvas_bounds.get();
        let vw = f32::from(bounds.size.width).max(800.0);
        let vh = f32::from(bounds.size.height).max(520.0);
        let content_w = (max_x - min_x + 80.0).max(200.0);
        let content_h = (max_y - min_y + 80.0).max(200.0);

        let fit_zoom = (vw / content_w).min(vh / content_h).clamp(0.35, 1.0);
        self.zoom = fit_zoom;
        let cx_world = (min_x + max_x) * 0.5;
        let cy_world = (min_y + max_y) * 0.5;
        self.pan = point(vw * 0.5 - cx_world * fit_zoom, vh * 0.5 - cy_world * fit_zoom);
    }

    fn zoom_by(&mut self, factor: f32, anchor_local: Option<Point<f32>>, cx: &mut Context<Self>) {
        let old_zoom = self.zoom;
        let new_zoom = (old_zoom * factor).clamp(0.35, 2.0);
        if (new_zoom - old_zoom).abs() < 0.001 {
            return;
        }
        let bounds = self.canvas_bounds.get();
        let anchor = anchor_local.unwrap_or_else(|| {
            point(
                f32::from(bounds.size.width).max(800.0) * 0.5,
                f32::from(bounds.size.height).max(500.0) * 0.5,
            )
        });
        let world_x = (anchor.x - self.pan.x) / old_zoom;
        let world_y = (anchor.y - self.pan.y) / old_zoom;
        self.zoom = new_zoom;
        self.pan = point(anchor.x - world_x * new_zoom, anchor.y - world_y * new_zoom);
        cx.notify();
    }

    fn hit_test_node(&self, world_x: f32, world_y: f32, visible: &HashSet<usize>) -> Option<usize> {
        let data = self.data.as_ref()?;
        data.tables
            .iter()
            .enumerate()
            .rev()
            .find(|(idx, t)| {
                visible.contains(idx)
                    && world_x >= t.x
                    && world_x <= t.x + t.width
                    && world_y >= t.y
                    && world_y <= t.y + t.height
            })
            .map(|(idx, _)| idx)
    }

    fn local_coords(&self, window_pos: Point<Pixels>) -> Point<f32> {
        let origin = self.canvas_bounds.get().origin;
        point(
            f32::from(window_pos.x - origin.x),
            f32::from(window_pos.y - origin.y),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let scope_label = match &self.namespace {
            Some(ns) if ns != &self.database => format!("{} / {}.{}", self.conn_name, self.database, ns),
            _ => format!("{} / {}", self.conn_name, self.database),
        };
        let stats_label = if let Some(data) = &self.data {
            if data.truncated {
                format!(
                    "{}/{} tables · {} relations (capped)",
                    data.tables.len(),
                    data.total_tables_in_scope,
                    data.edges.len()
                )
            } else {
                format!("{} tables · {} relations", data.tables.len(), data.edges.len())
            }
        } else if self.loading {
            "Loading schema...".to_string()
        } else {
            String::new()
        };
        let zoom_pct = format!("{}%", (self.zoom * 100.0).round() as i32);

        div()
            .h(px(36.0))
            .px_3()
            .bg(p.toolbar)
            .border_b_1()
            .border_color(p.border_default)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(Icon::new(IconName::Network).size(px(14.0)).text_color(p.accent))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(format!("ER Diagram · {scope_label}")),
                    )
                    .when(!stats_label.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .flex_shrink_0()
                                .child(stats_label),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .w(px(160.0))
                            .child(Input::new(&self.filter_input).xsmall()),
                    )
                    .child(
                        Button::new("er-zoom-out")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Zoom Out")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.0 / 1.15, None, cx))),
                    )
                    .child(
                        div()
                            .w(px(42.0))
                            .text_center()
                            .text_size(px(11.5))
                            .text_color(p.fg_secondary)
                            .child(zoom_pct),
                    )
                    .child(
                        Button::new("er-zoom-in")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("Zoom In")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.15, None, cx))),
                    )
                    .child(
                        Button::new("er-fit")
                            .ghost()
                            .xsmall()
                            .label("Fit")
                            .tooltip("Fit diagram to view")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.fit_to_view();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("er-relayout")
                            .ghost()
                            .xsmall()
                            .label("Auto Layout")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &mut this.data {
                                    data.relayout();
                                    this.fit_to_view();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("er-mermaid")
                            .ghost()
                            .xsmall()
                            .label("Mermaid")
                            .tooltip("Copy Mermaid erDiagram to clipboard")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.data {
                                    cx.emit(ErDiagramEvent::CopyExport {
                                        text: data.to_mermaid(),
                                        label: "Mermaid ER diagram",
                                    });
                                }
                            })),
                    )
                    .child(
                        Button::new("er-svg")
                            .ghost()
                            .xsmall()
                            .label("SVG")
                            .tooltip("Copy SVG to clipboard")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.data {
                                    cx.emit(ErDiagramEvent::CopyExport {
                                        text: data.to_svg(),
                                        label: "ER diagram SVG",
                                    });
                                }
                            })),
                    )
                    .child(
                        Button::new("er-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh Schema")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ErDiagramEvent::Refresh);
                            })),
                    )
                    .child(
                        Button::new("er-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("Close ER Diagram")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ErDiagramEvent::Close);
                            })),
                    ),
            )
    }

    fn render_table_card(
        &self,
        idx: usize,
        node: &ErTableNode,
        highlighted: bool,
        selected: bool,
        dimmed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let z = self.zoom;
        let screen_x = node.x * z + self.pan.x;
        let screen_y = node.y * z + self.pan.y;
        let card_w = node.width * z;
        let card_h = node.height * z;
        let header_h = ER_HEADER_HEIGHT * z;
        let row_h = ER_ROW_HEIGHT * z;
        let compact = z < 0.52;

        let border_col = if selected {
            p.accent
        } else if highlighted {
            p.border_focus
        } else {
            p.border_strong
        };
        let header_bg = if selected || highlighted {
            p.elevated
        } else {
            p.panel
        };

        let table_title = node.qualified_name();
        let conn_id = self.conn_id;
        let db = node.database.clone();
        let ns = node.namespace.clone();
        let tbl = node.name.clone();
        let icon = match node.kind {
            TableKind::View | TableKind::MaterializedView => IconName::Eye,
            _ => IconName::Table2,
        };

        div()
            .id(ElementId::Name(format!("er-card-{idx}").into()))
            .absolute()
            .left(px(screen_x))
            .top(px(screen_y))
            .w(px(card_w))
            .h(px(card_h))
            .bg(p.editor)
            .border_1()
            .border_color(border_col)
            .when(dimmed, |el| el.opacity(0.35))
            .overflow_hidden()
            .cursor_grab()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.hovered_node = Some(idx);
                } else if this.hovered_node == Some(idx) {
                    this.hovered_node = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |_, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    cx.emit(ErDiagramEvent::BrowseTable {
                        conn_id,
                        database: db.clone(),
                        namespace: ns.clone(),
                        table: tbl.clone(),
                    });
                }
            }))
            .child(
                div()
                    .h(px(header_h))
                    .px(px((8.0 * z).max(4.0)))
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .gap(px((6.0 * z).max(3.0)))
                    .child(
                        Icon::new(icon)
                            .size(px((13.0 * z).max(9.0)))
                            .text_color(if selected { p.accent } else { p.fg_secondary }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px((12.0 * z).max(9.0)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(table_title),
                    ),
            )
            .when(!compact, |el| {
                let shown = node.columns.len().min(ER_MAX_VISIBLE_COLS);
                let extra = node.columns.len().saturating_sub(ER_MAX_VISIBLE_COLS);
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .py(px((3.0 * z).max(1.0)))
                        .children(node.columns.iter().take(shown).map(|col| {
                            let badge = if col.is_primary_key && col.is_foreign_key {
                                Some(("PK,FK", p.warning))
                            } else if col.is_primary_key {
                                Some(("PK", p.accent))
                            } else if col.is_foreign_key {
                                Some(("FK", p.info))
                            } else {
                                None
                            };
                            div()
                                .h(px(row_h))
                                .px(px((8.0 * z).max(4.0)))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px((6.0 * z).max(2.0)))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px((4.0 * z).max(2.0)))
                                        .min_w_0()
                                        .flex_1()
                                        .when_some(badge, |el, (label, color)| {
                                            el.child(
                                                div()
                                                    .text_size(px((9.5 * z).max(7.0)))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(color)
                                                    .flex_shrink_0()
                                                    .child(label),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_size(px((11.0 * z).max(8.0)))
                                                .text_color(if col.is_primary_key {
                                                    p.fg_primary
                                                } else {
                                                    p.fg_secondary
                                                })
                                                .truncate()
                                                .child(col.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px((10.0 * z).max(7.5)))
                                        .text_color(p.fg_muted)
                                        .flex_shrink_0()
                                        .child(col.data_type.clone()),
                                )
                        }))
                        .when(extra > 0, |el| {
                            el.child(
                                div()
                                    .h(px(row_h))
                                    .px(px((8.0 * z).max(4.0)))
                                    .flex()
                                    .items_center()
                                    .text_size(px((10.5 * z).max(7.5)))
                                    .text_color(p.fg_muted)
                                    .child(format!("+{extra} more columns")),
                            )
                        }),
                )
            })
    }

    fn render_selection_footer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let data = self.data.as_ref()?;
        let idx = self.selected_node?;
        let node = data.tables.get(idx)?;
        let p = self.palette;

        let fk_count = data
            .edges
            .iter()
            .filter(|e| e.from_idx == idx || e.to_idx == idx)
            .count();

        let conn_id = self.conn_id;
        let db1 = node.database.clone();
        let ns1 = node.namespace.clone();
        let t1 = node.name.clone();
        let db2 = node.database.clone();
        let ns2 = node.namespace.clone();
        let t2 = node.name.clone();

        Some(
            div()
                .h(px(30.0))
                .px_3()
                .bg(p.panel)
                .border_t_1()
                .border_color(p.border_default)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_size(px(12.0))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_primary)
                                .child(node.qualified_name()),
                        )
                        .child(
                            div()
                                .text_color(p.fg_muted)
                                .child(format!("{} columns · {} relations", node.columns.len(), fk_count)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new("er-sel-browse")
                                .ghost()
                                .xsmall()
                                .label("Browse Data")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ErDiagramEvent::BrowseTable {
                                        conn_id,
                                        database: db1.clone(),
                                        namespace: ns1.clone(),
                                        table: t1.clone(),
                                    });
                                })),
                        )
                        .child(
                            Button::new("er-sel-inspect")
                                .ghost()
                                .xsmall()
                                .label("Inspect Structure")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ErDiagramEvent::InspectTable {
                                        conn_id,
                                        database: db2.clone(),
                                        namespace: ns2.clone(),
                                        table: t2.clone(),
                                    });
                                })),
                        ),
                ),
        )
    }
}

impl Render for ErDiagramView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let visible = self.visible_node_indices();
        let focus_idx = self.hovered_node.or(self.selected_node);

        let mut connected_nodes: HashSet<usize> = HashSet::new();
        if let (Some(fidx), Some(data)) = (focus_idx, &self.data) {
            connected_nodes.insert(fidx);
            for e in &data.edges {
                if e.from_idx == fidx {
                    connected_nodes.insert(e.to_idx);
                } else if e.to_idx == fidx {
                    connected_nodes.insert(e.from_idx);
                }
            }
        }

        // Precompute screen-space edge paths for the canvas paint closure.
        let edge_draw_specs: Vec<(Point<Pixels>, Point<Pixels>, Point<Pixels>, Point<Pixels>, bool, bool)> =
            if let Some(data) = &self.data {
                let z = self.zoom;
                let pan = self.pan;
                data.edges
                    .iter()
                    .filter(|e| visible.contains(&e.from_idx) && visible.contains(&e.to_idx))
                    .map(|e| {
                        let from = &data.tables[e.from_idx];
                        let to = &data.tables[e.to_idx];
                        let (x1, y1, x2, y2) = edge_anchor_points(from, to);
                        let sx1 = x1 * z + pan.x;
                        let sy1 = y1 * z + pan.y;
                        let sx2 = x2 * z + pan.x;
                        let sy2 = y2 * z + pan.y;
                        let dx = ((sx2 - sx1).abs() * 0.45).max(32.0 * z);
                        let cx1 = if sx2 >= sx1 { sx1 + dx } else { sx1 - dx };
                        let cx2 = if sx2 >= sx1 { sx2 - dx } else { sx2 + dx };
                        let is_highlighted =
                            focus_idx.is_some_and(|fi| e.from_idx == fi || e.to_idx == fi);
                        let is_dimmed = focus_idx.is_some() && !is_highlighted;
                        (
                            point(px(sx1), px(sy1)),
                            point(px(cx1), px(sy1)),
                            point(px(cx2), px(sy2)),
                            point(px(sx2), px(sy2)),
                            is_highlighted,
                            is_dimmed,
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let bounds_cell = Rc::clone(&self.canvas_bounds);
        let edge_base_color = p.border_strong;
        let edge_hi_color = p.accent;
        let edge_dim_color = hsla(
            p.border_default.h,
            p.border_default.s,
            p.border_default.l,
            0.3,
        );
        let zoom_for_stroke = self.zoom;
        let cards: Vec<AnyElement> = if let Some(data) = &self.data {
            data.tables
                .iter()
                .enumerate()
                .filter_map(|(idx, node)| {
                    if !visible.contains(&idx) {
                        return None;
                    }
                    let selected = self.selected_node == Some(idx);
                    let highlighted = focus_idx.is_some() && connected_nodes.contains(&idx);
                    let dimmed = focus_idx.is_some() && !connected_nodes.contains(&idx);
                    Some(
                        self.render_table_card(idx, node, highlighted, selected, dimmed, cx)
                            .into_any_element(),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .id("er-canvas-viewport")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(p.editor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            let local = this.local_coords(ev.position);
                            let world_x = (local.x - this.pan.x) / this.zoom;
                            let world_y = (local.y - this.pan.y) / this.zoom;
                            let visible = this.visible_node_indices();
                            if let Some(idx) = this.hit_test_node(world_x, world_y, &visible) {
                                this.selected_node = Some(idx);
                                if let Some(data) = &this.data {
                                    let n = &data.tables[idx];
                                    this.drag_mode = Some(DragMode::Node {
                                        idx,
                                        start_mouse: ev.position,
                                        start_pos: (n.x, n.y),
                                    });
                                }
                            } else {
                                this.selected_node = None;
                                this.drag_mode = Some(DragMode::Pan {
                                    start_mouse: ev.position,
                                    start_pan: this.pan,
                                });
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        let Some(mode) = this.drag_mode else {
                            return;
                        };
                        match mode {
                            DragMode::Pan {
                                start_mouse,
                                start_pan,
                            } => {
                                let dx = f32::from(ev.position.x - start_mouse.x);
                                let dy = f32::from(ev.position.y - start_mouse.y);
                                this.pan = point(start_pan.x + dx, start_pan.y + dy);
                                cx.notify();
                            }
                            DragMode::Node {
                                idx,
                                start_mouse,
                                start_pos,
                            } => {
                                let dx = f32::from(ev.position.x - start_mouse.x) / this.zoom;
                                let dy = f32::from(ev.position.y - start_mouse.y) / this.zoom;
                                if let Some(data) = &mut this.data {
                                    if let Some(node) = data.tables.get_mut(idx) {
                                        node.x = start_pos.0 + dx;
                                        node.y = start_pos.1 + dy;
                                    }
                                }
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.drag_mode.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        let delta = ev.delta.pixel_delta(px(20.0));
                        let dy = f32::from(delta.y);
                        if dy.abs() < 0.01 {
                            return;
                        }
                        let factor = if dy > 0.0 { 1.08 } else { 1.0 / 1.08 };
                        let local = this.local_coords(ev.position);
                        this.zoom_by(factor, Some(local), cx);
                    }))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_cell.set(bounds);
                            },
                            move |bounds, _, window, _| {
                                let origin = bounds.origin;
                                let z = zoom_for_stroke;
                                for (p1, c1, c2, p2, hi, dim) in &edge_draw_specs {
                                    let a = point(origin.x + p1.x, origin.y + p1.y);
                                    let ca = point(origin.x + c1.x, origin.y + c1.y);
                                    let cb = point(origin.x + c2.x, origin.y + c2.y);
                                    let b = point(origin.x + p2.x, origin.y + p2.y);

                                    let color = if *hi {
                                        edge_hi_color
                                    } else if *dim {
                                        edge_dim_color
                                    } else {
                                        edge_base_color
                                    };
                                    let width = if *hi { px(2.0) } else { px(1.4) };

                                    let mut pb = PathBuilder::stroke(width);
                                    pb.move_to(a);
                                    pb.cubic_bezier_to(b, ca, cb);

                                    // Crow's-foot marker on the "many" (FK) side `a`
                                    let dir_x = if b.x >= a.x { 1.0 } else { -1.0 };
                                    let foot = 7.0 * z;
                                    let spread = 4.5 * z;
                                    pb.move_to(a);
                                    pb.line_to(point(a.x + px(dir_x * foot), a.y - px(spread)));
                                    pb.move_to(a);
                                    pb.line_to(point(a.x + px(dir_x * foot), a.y + px(spread)));

                                    // "One" perpendicular tick on the PK side `b`
                                    let tick_x = b.x - px(dir_x * 6.0 * z);
                                    pb.move_to(point(tick_x, b.y - px(5.0 * z)));
                                    pb.line_to(point(tick_x, b.y + px(5.0 * z)));

                                    if let Ok(path) = pb.build() {
                                        window.paint_path(path, color);
                                    }
                                }
                            },
                        )
                        .size_full(),
                    )
                    .children(cards)
                    .when(self.loading, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .text_color(p.fg_muted)
                                .child("Loading schema metadata..."),
                        )
                    })
                    .when_some(self.error.clone(), |el, err| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_6()
                                .child(
                                    div()
                                        .p_4()
                                        .bg(p.panel)
                                        .border_1()
                                        .border_color(p.error)
                                        .text_size(px(12.5))
                                        .text_color(p.error)
                                        .child(err),
                                ),
                        )
                    })
                    .when(
                        !self.loading
                            && self.error.is_none()
                            && self.data.as_ref().is_some_and(|d| d.tables.is_empty()),
                        |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.0))
                                    .text_color(p.fg_muted)
                                    .child("No tables found in this database or schema."),
                            )
                        },
                    ),
            )
            .when_some(self.render_selection_footer(cx), |el, footer| el.child(footer))
    }
}
