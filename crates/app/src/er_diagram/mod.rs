mod card;
mod render;
mod toolbar;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use dbmng_core::{ErDiagramData, SessionId};
use gpui_kit::component::input::{InputEvent, InputState};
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
pub(super) enum DragMode {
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
    pub(super) palette: GraphitePalette,

    pub(super) data: Option<ErDiagramData>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,

    pub(super) filter_input: Entity<InputState>,
    pub(super) filter_text: String,

    pub(super) pan: Point<f32>,
    pub(super) zoom: f32,
    pub(super) selected_node: Option<usize>,
    pub(super) hovered_node: Option<usize>,
    pub(super) drag_mode: Option<DragMode>,
    pub(super) canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ErDiagramEvent> for ErDiagramView {}

impl ErDiagramView {
    #[allow(clippy::too_many_arguments)]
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

    pub(super) fn visible_node_indices(&self) -> HashSet<usize> {
        let Some(data) = &self.data else {
            return HashSet::new();
        };
        compute_visible_nodes(data, &self.filter_text)
    }

    pub(super) fn fit_to_view(&mut self) {
        let Some(data) = &self.data else {
            return;
        };
        let bounds = self.canvas_bounds.get();
        let vw = f32::from(bounds.size.width).max(800.0);
        let vh = f32::from(bounds.size.height).max(520.0);
        let (pan, zoom) = compute_fit_transform(data, vw, vh);
        self.pan = pan;
        self.zoom = zoom;
    }

    pub(super) fn zoom_by(
        &mut self,
        factor: f32,
        anchor_local: Option<Point<f32>>,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.canvas_bounds.get();
        let anchor = anchor_local.unwrap_or_else(|| {
            point(
                f32::from(bounds.size.width).max(800.0) * 0.5,
                f32::from(bounds.size.height).max(500.0) * 0.5,
            )
        });
        let Some((pan, zoom)) = compute_zoom_transform(self.pan, self.zoom, factor, anchor) else {
            return;
        };
        self.zoom = zoom;
        self.pan = pan;
        cx.notify();
    }

    pub(super) fn hit_test_node(
        &self,
        world_x: f32,
        world_y: f32,
        visible: &HashSet<usize>,
    ) -> Option<usize> {
        let data = self.data.as_ref()?;
        hit_test_table_node(data, world_x, world_y, visible)
    }

    pub(super) fn local_coords(&self, window_pos: Point<Pixels>) -> Point<f32> {
        let origin = self.canvas_bounds.get().origin;
        point(
            f32::from(window_pos.x - origin.x),
            f32::from(window_pos.y - origin.y),
        )
    }
}

fn compute_visible_nodes(data: &ErDiagramData, filter_text: &str) -> HashSet<usize> {
    if filter_text.is_empty() {
        return (0..data.tables.len()).collect();
    }
    let mut matched: HashSet<usize> = data
        .tables
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.name.to_ascii_lowercase().contains(filter_text)
                || t.namespace.to_ascii_lowercase().contains(filter_text)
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

fn compute_fit_transform(
    data: &ErDiagramData,
    viewport_w: f32,
    viewport_h: f32,
) -> (Point<f32>, f32) {
    if data.tables.is_empty() {
        return (point(20.0, 20.0), 1.0);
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
    let content_w = (max_x - min_x + 80.0).max(200.0);
    let content_h = (max_y - min_y + 80.0).max(200.0);

    let fit_zoom = (viewport_w / content_w)
        .min(viewport_h / content_h)
        .clamp(0.35, 1.0);
    let cx_world = (min_x + max_x) * 0.5;
    let cy_world = (min_y + max_y) * 0.5;
    (
        point(
            viewport_w * 0.5 - cx_world * fit_zoom,
            viewport_h * 0.5 - cy_world * fit_zoom,
        ),
        fit_zoom,
    )
}

fn compute_zoom_transform(
    pan: Point<f32>,
    zoom: f32,
    factor: f32,
    anchor: Point<f32>,
) -> Option<(Point<f32>, f32)> {
    let new_zoom = (zoom * factor).clamp(0.35, 2.0);
    if (new_zoom - zoom).abs() < 0.001 {
        return None;
    }
    let world_x = (anchor.x - pan.x) / zoom;
    let world_y = (anchor.y - pan.y) / zoom;
    Some((
        point(anchor.x - world_x * new_zoom, anchor.y - world_y * new_zoom),
        new_zoom,
    ))
}

fn hit_test_table_node(
    data: &ErDiagramData,
    world_x: f32,
    world_y: f32,
    visible: &HashSet<usize>,
) -> Option<usize> {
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

#[cfg(test)]
mod tests {
    use super::{
        compute_fit_transform, compute_visible_nodes, compute_zoom_transform, hit_test_table_node,
    };
    use dbmng_core::{ErDiagramData, ErEdge, ErTableNode};
    use dbmng_database::TableKind;
    use gpui_kit::point;
    use std::collections::HashSet;

    fn node(ns: &str, name: &str, x: f32, y: f32, width: f32, height: f32) -> ErTableNode {
        ErTableNode {
            database: "app".into(),
            namespace: ns.into(),
            name: name.into(),
            kind: TableKind::Table,
            columns: vec![],
            x,
            y,
            width,
            height,
        }
    }

    fn sample_diagram() -> ErDiagramData {
        ErDiagramData {
            database: "app".into(),
            namespace: Some("public".into()),
            tables: vec![
                node("public", "users", 0.0, 0.0, 200.0, 120.0),
                node("public", "orders", 100.0, 40.0, 200.0, 120.0),
                node("billing", "invoices", 500.0, 0.0, 200.0, 120.0),
                node("audit", "events", 900.0, 0.0, 200.0, 120.0),
            ],
            edges: vec![
                ErEdge {
                    name: "fk_orders_users".into(),
                    from_idx: 1,
                    from_columns: vec!["user_id".into()],
                    to_idx: 0,
                    to_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: None,
                },
                ErEdge {
                    name: "fk_invoices_orders".into(),
                    from_idx: 2,
                    from_columns: vec!["order_id".into()],
                    to_idx: 1,
                    to_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: None,
                },
            ],
            total_tables_in_scope: 4,
            truncated: false,
        }
    }

    #[test]
    fn compute_visible_nodes_filters_and_includes_direct_fk_neighbors() {
        let data = sample_diagram();
        assert_eq!(
            compute_visible_nodes(&data, ""),
            HashSet::from([0, 1, 2, 3])
        );
        // Filtering "orders" pulls in both neighbor directions (users and invoices), not audit.events.
        assert_eq!(
            compute_visible_nodes(&data, "orders"),
            HashSet::from([0, 1, 2])
        );
        // Filtering by namespace matches billing.invoices and its direct FK neighbor orders.
        assert_eq!(
            compute_visible_nodes(&data, "billing"),
            HashSet::from([1, 2])
        );
        assert_eq!(compute_visible_nodes(&data, "audit"), HashSet::from([3]));
        assert!(compute_visible_nodes(&data, "missing").is_empty());
    }

    #[test]
    fn compute_fit_transform_centers_and_clamps_zoom() {
        let empty = ErDiagramData {
            database: "app".into(),
            namespace: None,
            tables: vec![],
            edges: vec![],
            total_tables_in_scope: 0,
            truncated: false,
        };
        assert_eq!(
            compute_fit_transform(&empty, 800.0, 520.0),
            (point(20.0, 20.0), 1.0)
        );

        let small = ErDiagramData {
            database: "app".into(),
            namespace: None,
            tables: vec![node("public", "only", 100.0, 100.0, 200.0, 100.0)],
            edges: vec![],
            total_tables_in_scope: 1,
            truncated: false,
        };
        let (pan, zoom) = compute_fit_transform(&small, 1000.0, 600.0);
        assert_eq!(zoom, 1.0);
        assert!((pan.x - 300.0).abs() < 0.01);
        assert!((pan.y - 150.0).abs() < 0.01);

        let huge = ErDiagramData {
            database: "app".into(),
            namespace: None,
            tables: vec![node("public", "wide", 0.0, 0.0, 10_000.0, 100.0)],
            edges: vec![],
            total_tables_in_scope: 1,
            truncated: false,
        };
        let (_, min_zoom) = compute_fit_transform(&huge, 800.0, 520.0);
        assert_eq!(min_zoom, 0.35);
    }

    #[test]
    fn compute_zoom_transform_anchors_world_point_and_clamps() {
        let pan = point(50.0, 40.0);
        let zoom = 1.0;
        let anchor = point(250.0, 140.0);
        let (new_pan, new_zoom) = compute_zoom_transform(pan, zoom, 1.5, anchor).unwrap();
        assert!((new_zoom - 1.5).abs() < 0.001);
        let before_world = ((anchor.x - pan.x) / zoom, (anchor.y - pan.y) / zoom);
        let after_world = (
            (anchor.x - new_pan.x) / new_zoom,
            (anchor.y - new_pan.y) / new_zoom,
        );
        assert!((before_world.0 - after_world.0).abs() < 0.01);
        assert!((before_world.1 - after_world.1).abs() < 0.01);

        // At clamp boundaries returns None.
        assert!(compute_zoom_transform(pan, 0.35, 0.5, anchor).is_none());
        assert!(compute_zoom_transform(pan, 2.0, 1.5, anchor).is_none());
    }

    #[test]
    fn hit_test_table_node_returns_topmost_visible_match() {
        let data = sample_diagram();
        let all = HashSet::from([0, 1, 2, 3]);
        // Overlap between users (0) and orders (1): orders is later in slice, so it wins.
        assert_eq!(hit_test_table_node(&data, 150.0, 60.0, &all), Some(1));
        // Hide orders: users should now match at the same coordinates.
        let only_users = HashSet::from([0]);
        assert_eq!(
            hit_test_table_node(&data, 150.0, 60.0, &only_users),
            Some(0)
        );
        // Outside all nodes.
        assert_eq!(hit_test_table_node(&data, 400.0, 400.0, &all), None);
    }
}
