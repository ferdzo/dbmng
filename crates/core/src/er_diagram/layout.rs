use std::collections::{BTreeMap, HashMap, VecDeque};

use super::{ER_NODE_WIDTH, ErEdge, ErTableNode};

const ER_H_GAP: f32 = 96.0;
const ER_V_GAP: f32 = 52.0;

/// Compute anchor points `(x1, y1, x2, y2)` on the left/right (or top/bottom)
/// sides of `from` and `to` table cards.
pub fn edge_anchor_points(from: &ErTableNode, to: &ErTableNode) -> (f32, f32, f32, f32) {
    let from_cx = from.x + from.width * 0.5;
    let from_cy = from.y + from.height * 0.5;
    let to_cx = to.x + to.width * 0.5;
    let to_cy = to.y + to.height * 0.5;

    if (to_cx - from_cx).abs() >= (to_cy - from_cy).abs() * 0.5 {
        if to_cx >= from_cx {
            (from.x + from.width, from_cy, to.x, to_cy)
        } else {
            (from.x, from_cy, to.x + to.width, to_cy)
        }
    } else if to_cy >= from_cy {
        (from_cx, from.y + from.height, to_cx, to.y)
    } else {
        (from_cx, from.y, to_cx, to.y + to.height)
    }
}

pub(super) fn layout_er_nodes(nodes: &mut [ErTableNode], edges: &[ErEdge]) {
    if nodes.is_empty() {
        return;
    }

    let n = nodes.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut out_refs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_refs: Vec<Vec<usize>> = vec![Vec::new(); n];

    for e in edges {
        if e.from_idx == e.to_idx {
            continue;
        }
        adj[e.from_idx].push(e.to_idx);
        adj[e.to_idx].push(e.from_idx);
        // `from_idx` has FK pointing to `to_idx` (parent/referenced table)
        out_refs[e.from_idx].push(e.to_idx);
        in_refs[e.to_idx].push(e.from_idx);
    }

    let mut visited = vec![false; n];
    let mut connected_comps: Vec<Vec<usize>> = Vec::new();
    let mut isolated: Vec<usize> = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        let mut queue = VecDeque::new();
        let mut comp = Vec::new();
        visited[start] = true;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            for &v in &adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    queue.push_back(v);
                }
            }
        }
        if comp.len() == 1 {
            isolated.push(comp[0]);
        } else {
            comp.sort_unstable();
            connected_comps.push(comp);
        }
    }

    connected_comps.sort_by_key(|a| std::cmp::Reverse(a.len()));

    let mut cursor_y: f32 = 40.0;
    let origin_x: f32 = 40.0;

    for comp in connected_comps {
        // Assign layer depth: referenced (parent) tables with 0 outgoing FKs start at layer 0.
        let mut layer_of: HashMap<usize, usize> = HashMap::new();
        let mut queue = VecDeque::new();
        for &u in &comp {
            if out_refs[u].is_empty() {
                layer_of.insert(u, 0);
                queue.push_back(u);
            }
        }
        // Break pure cycles by seeding the most-referenced node.
        if queue.is_empty()
            && let Some(&root) = comp.iter().max_by_key(|&&u| in_refs[u].len())
        {
            layer_of.insert(root, 0);
            queue.push_back(root);
        }

        let max_depth = comp.len();
        while let Some(u) = queue.pop_front() {
            let d = layer_of[&u];
            for &child in &in_refs[u] {
                let next_d = (d + 1).min(max_depth);
                let prev = layer_of.get(&child).copied();
                if prev.is_none_or(|p| next_d > p && next_d < max_depth) {
                    layer_of.insert(child, next_d);
                    queue.push_back(child);
                }
            }
            for &parent in &out_refs[u] {
                if let std::collections::hash_map::Entry::Vacant(e) = layer_of.entry(parent) {
                    e.insert(0);
                    queue.push_back(parent);
                }
            }
        }

        let mut layers: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &u in &comp {
            let l = layer_of.get(&u).copied().unwrap_or(0);
            layers.entry(l).or_default().push(u);
        }

        let mut comp_max_h: f32 = 0.0;
        for (layer_idx, group) in layers.values().enumerate() {
            let x = origin_x + layer_idx as f32 * (ER_NODE_WIDTH + ER_H_GAP);
            let mut y = cursor_y;
            for &u in group {
                nodes[u].x = x;
                nodes[u].y = y;
                y += nodes[u].height + ER_V_GAP;
            }
            comp_max_h = comp_max_h.max(y - cursor_y);
        }

        cursor_y += comp_max_h + ER_V_GAP * 0.5;
    }

    if !isolated.is_empty() {
        let cols = (isolated.len() as f32).sqrt().ceil().max(1.0) as usize;
        let cols = cols.clamp(1, 5);
        let mut row_y = cursor_y;
        for chunk in isolated.chunks(cols) {
            let mut row_h: f32 = 0.0;
            for (col_idx, &u) in chunk.iter().enumerate() {
                nodes[u].x = origin_x + col_idx as f32 * (ER_NODE_WIDTH + ER_H_GAP);
                nodes[u].y = row_y;
                row_h = row_h.max(nodes[u].height);
            }
            row_y += row_h + ER_V_GAP;
        }
    }
}
