use std::collections::HashSet;
use std::rc::Rc;

use dbmng_core::edge_anchor_points;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{DragMode, ErDiagramView};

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
        type EdgeDrawSpec = (Point<Pixels>, Point<Pixels>, Point<Pixels>, Point<Pixels>, bool, bool);
        let edge_draw_specs: Vec<EdgeDrawSpec> =
            if let Some(data) = &self.data {
                let z = self.zoom;
                let pan = self.pan;
                data.edges
                    .iter()
                    .filter(|e| visible.contains(&e.from_idx) && visible.contains(&e.to_idx))
                    .filter_map(|e| {
                        let from = data.tables.get(e.from_idx)?;
                        let to = data.tables.get(e.to_idx)?;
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
                        Some((
                            point(px(sx1), px(sy1)),
                            point(px(cx1), px(sy1)),
                            point(px(cx2), px(sy2)),
                            point(px(sx2), px(sy2)),
                            is_highlighted,
                            is_dimmed,
                        ))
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
                                if let Some(data) = &this.data
                                    && let Some(n) = data.tables.get(idx)
                                {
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
                        if ev.pressed_button.is_none() {
                            this.drag_mode = None;
                            cx.notify();
                            return;
                        }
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
                                if let Some(data) = &mut this.data
                                    && let Some(node) = data.tables.get_mut(idx) {
                                        node.x = start_pos.0 + dx;
                                        node.y = start_pos.1 + dy;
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
                    .on_mouse_up_out(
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
