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

    pub(super) fn fit_to_view(&mut self) {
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
        self.pan = point(
            vw * 0.5 - cx_world * fit_zoom,
            vh * 0.5 - cy_world * fit_zoom,
        );
    }

    pub(super) fn zoom_by(
        &mut self,
        factor: f32,
        anchor_local: Option<Point<f32>>,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn hit_test_node(
        &self,
        world_x: f32,
        world_y: f32,
        visible: &HashSet<usize>,
    ) -> Option<usize> {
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

    pub(super) fn local_coords(&self, window_pos: Point<Pixels>) -> Point<f32> {
        let origin = self.canvas_bounds.get().origin;
        point(
            f32::from(window_pos.x - origin.x),
            f32::from(window_pos.y - origin.y),
        )
    }
}
