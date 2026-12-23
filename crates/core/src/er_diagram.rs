use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;

use dbmng_database::{RwLockExt, TableDetails, TableInfo, TableKind};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::{CoreResult, DbmngCore, SessionId};

pub const ER_NODE_WIDTH: f32 = 240.0;
pub const ER_HEADER_HEIGHT: f32 = 34.0;
pub const ER_ROW_HEIGHT: f32 = 20.0;
pub const ER_MAX_VISIBLE_COLS: usize = 16;
const ER_FOOTER_PAD: f32 = 8.0;
const ER_H_GAP: f32 = 96.0;
const ER_V_GAP: f32 = 52.0;
const DEFAULT_MAX_TABLES: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub is_foreign_key: bool,
}

#[derive(Debug, Clone)]
pub struct ErTableNode {
    pub database: String,
    pub namespace: String,
    pub name: String,
    pub kind: TableKind,
    pub columns: Vec<ErColumn>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl ErTableNode {
    pub fn qualified_name(&self) -> String {
        if self.namespace.is_empty() || self.namespace == self.database {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }

    pub fn visible_column_count(&self) -> usize {
        if self.columns.len() > ER_MAX_VISIBLE_COLS {
            ER_MAX_VISIBLE_COLS + 1
        } else {
            self.columns.len()
        }
    }

    pub fn compute_height(&self) -> f32 {
        let rows = self.visible_column_count().max(1);
        ER_HEADER_HEIGHT + (rows as f32 * ER_ROW_HEIGHT) + ER_FOOTER_PAD
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErEdge {
    pub name: String,
    pub from_idx: usize,
    pub from_columns: Vec<String>,
    pub to_idx: usize,
    pub to_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ErDiagramData {
    pub database: String,
    pub namespace: Option<String>,
    pub tables: Vec<ErTableNode>,
    pub edges: Vec<ErEdge>,
    pub total_tables_in_scope: usize,
    pub truncated: bool,
}

impl ErDiagramData {
    /// Re-run the automatic layered/component layout on all nodes.
    pub fn relayout(&mut self) {
        layout_er_nodes(&mut self.tables, &self.edges);
    }

    /// Export the diagram as a Mermaid `erDiagram` string.
    pub fn to_mermaid(&self) -> String {
        let multi_ns = self
            .tables
            .iter()
            .map(|t| t.namespace.as_str())
            .collect::<HashSet<_>>()
            .len()
            > 1;

        let id_for = |t: &ErTableNode| -> String {
            let raw = if multi_ns && !t.namespace.is_empty() {
                format!("{}_{}", t.namespace, t.name)
            } else {
                t.name.clone()
            };
            sanitize_mermaid_id(&raw)
        };

        let mut out = String::from("erDiagram\n");
        for node in &self.tables {
            let id = id_for(node);
            let _ = writeln!(out, "    {id} {{");
            for col in &node.columns {
                let dtype = sanitize_mermaid_type(&col.data_type);
                let cname = sanitize_mermaid_id(&col.name);
                let mut flags = Vec::new();
                if col.is_primary_key {
                    flags.push("PK");
                }
                if col.is_foreign_key {
                    flags.push("FK");
                }
                if flags.is_empty() {
                    let _ = writeln!(out, "        {dtype} {cname}");
                } else {
                    let _ = writeln!(out, "        {dtype} {cname} {}", flags.join(","));
                }
            }
            let _ = writeln!(out, "    }}");
        }

        for edge in &self.edges {
            let from_id = id_for(&self.tables[edge.from_idx]);
            let to_id = id_for(&self.tables[edge.to_idx]);
            let label = if !edge.name.is_empty() {
                edge.name.replace('"', "'")
            } else {
                edge.from_columns.join(", ")
            };
            let _ = writeln!(out, "    {from_id} }}o--|| {to_id} : \"{label}\"");
        }
        out
    }

    /// Export the diagram as a standalone SVG document using the current node positions.
    pub fn to_svg(&self) -> String {
        if self.tables.is_empty() {
            return String::from(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"400\" height=\"120\"><rect width=\"100%\" height=\"100%\" fill=\"#181818\"/><text x=\"20\" y=\"64\" fill=\"#999\" font-family=\"monospace\" font-size=\"13\">No tables in scope</text></svg>",
            );
        }

        let pad = 40.0_f32;
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for t in &self.tables {
            min_x = min_x.min(t.x);
            min_y = min_y.min(t.y);
            max_x = max_x.max(t.x + t.width);
            max_y = max_y.max(t.y + t.height);
        }
        let vb_x = min_x - pad;
        let vb_y = min_y - pad;
        let vb_w = (max_x - min_x + pad * 2.0).max(200.0);
        let vb_h = (max_y - min_y + pad * 2.0).max(200.0);

        let mut svg = String::new();
        let _ = writeln!(
            svg,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb_x:.1} {vb_y:.1} {vb_w:.1} {vb_h:.1}\" width=\"{vb_w:.0}\" height=\"{vb_h:.0}\">"
        );
        let _ = writeln!(
            svg,
            "  <rect x=\"{vb_x:.1}\" y=\"{vb_y:.1}\" width=\"{vb_w:.1}\" height=\"{vb_h:.1}\" fill=\"#161616\"/>"
        );

        // Edges first so cards sit cleanly on top
        for edge in &self.edges {
            let from = &self.tables[edge.from_idx];
            let to = &self.tables[edge.to_idx];
            let (x1, y1, x2, y2) = edge_anchor_points(from, to);
            let dx = ((x2 - x1).abs() * 0.45).max(36.0);
            let cx1 = if x2 >= x1 { x1 + dx } else { x1 - dx };
            let cx2 = if x2 >= x1 { x2 - dx } else { x2 + dx };
            let _ = writeln!(
                svg,
                "  <path d=\"M {x1:.1} {y1:.1} C {cx1:.1} {y1:.1}, {cx2:.1} {y2:.1}, {x2:.1} {y2:.1}\" fill=\"none\" stroke=\"#6b7280\" stroke-width=\"1.5\"/>"
            );
            let _ = writeln!(
                svg,
                "  <circle cx=\"{x2:.1}\" cy=\"{y2:.1}\" r=\"3.5\" fill=\"#e5e5e5\"/>"
            );
        }

        for t in &self.tables {
            let x = t.x;
            let y = t.y;
            let w = t.width;
            let h = t.height;
            let title = xml_escape(&t.qualified_name());
            let _ = writeln!(
                svg,
                "  <rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" fill=\"#1f1f1f\" stroke=\"#383838\" stroke-width=\"1\"/>"
            );
            let _ = writeln!(
                svg,
                "  <rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{ER_HEADER_HEIGHT:.1}\" fill=\"#262626\"/>"
            );
            let _ = writeln!(
                svg,
                "  <line x1=\"{x:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#383838\" stroke-width=\"1\"/>",
                y + ER_HEADER_HEIGHT,
                x + w,
                y + ER_HEADER_HEIGHT
            );
            let _ = writeln!(
                svg,
                "  <text x=\"{:.1}\" y=\"{:.1}\" fill=\"#f0f0f0\" font-family=\"monospace\" font-size=\"12\" font-weight=\"bold\">{title}</text>",
                x + 10.0,
                y + 21.0
            );

            let shown = t.columns.len().min(ER_MAX_VISIBLE_COLS);
            for (i, col) in t.columns.iter().take(shown).enumerate() {
                let ry = y + ER_HEADER_HEIGHT + (i as f32 * ER_ROW_HEIGHT) + 14.0;
                let badge = if col.is_primary_key {
                    "PK "
                } else if col.is_foreign_key {
                    "FK "
                } else {
                    ""
                };
                let cname = xml_escape(&col.name);
                let dtype = xml_escape(&col.data_type);
                let _ = writeln!(
                    svg,
                    "  <text x=\"{:.1}\" y=\"{ry:.1}\" fill=\"#d4d4d4\" font-family=\"monospace\" font-size=\"11\">{badge}{cname}</text>",
                    x + 10.0
                );
                let _ = writeln!(
                    svg,
                    "  <text x=\"{:.1}\" y=\"{ry:.1}\" text-anchor=\"end\" fill=\"#808080\" font-family=\"monospace\" font-size=\"10\">{dtype}</text>",
                    x + w - 10.0
                );
            }
            if t.columns.len() > ER_MAX_VISIBLE_COLS {
                let ry = y + ER_HEADER_HEIGHT + (shown as f32 * ER_ROW_HEIGHT) + 14.0;
                let extra = t.columns.len() - ER_MAX_VISIBLE_COLS;
                let _ = writeln!(
                    svg,
                    "  <text x=\"{:.1}\" y=\"{ry:.1}\" fill=\"#808080\" font-family=\"monospace\" font-size=\"10\">+{extra} more columns</text>",
                    x + 10.0
                );
            }
        }

        let _ = writeln!(svg, "</svg>");
        svg
    }
}

impl DbmngCore {
    /// Collect table columns and foreign-key edges for a database or schema,
    /// using `CatalogCache` and fetching missing `TableDetails` in parallel.
    pub async fn build_er_diagram(
        &self,
        session_id: SessionId,
        database: &str,
        namespace: Option<&str>,
        max_tables: Option<usize>,
    ) -> CoreResult<ErDiagramData> {
        let managed = self.managed_session(session_id)?;
        let cap = max_tables.unwrap_or(DEFAULT_MAX_TABLES).max(1);

        let namespaces: Vec<String> = if let Some(ns) = namespace {
            vec![ns.to_string()]
        } else {
            let all_ns = self.list_namespaces(session_id, database, false).await?;
            let user_ns: Vec<String> = all_ns
                .into_iter()
                .filter(|n| !n.is_system)
                .map(|n| n.name)
                .collect();
            if user_ns.is_empty() {
                vec![database.to_string()]
            } else {
                user_ns
            }
        };

        let mut all_tables: Vec<TableInfo> = Vec::new();
        for ns in &namespaces {
            let tbls = self.list_tables(session_id, database, ns, false).await?;
            for t in tbls {
                if matches!(
                    t.kind,
                    TableKind::Table | TableKind::View | TableKind::MaterializedView
                ) {
                    all_tables.push(t);
                }
            }
        }

        // Prefer physical tables first, then views, sorted deterministically.
        all_tables.sort_by(|a, b| {
            let rank = |k: TableKind| match k {
                TableKind::Table => 0,
                TableKind::View => 1,
                TableKind::MaterializedView => 2,
                _ => 3,
            };
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| a.namespace.cmp(&b.namespace))
                .then_with(|| a.name.cmp(&b.name))
        });

        let total_tables_in_scope = all_tables.len();
        let truncated = total_tables_in_scope > cap;
        if truncated {
            all_tables.truncate(cap);
        }

        // Fetch missing TableDetails concurrently (bounded to 8 in-flight calls).
        let sem = Arc::new(Semaphore::new(8));
        let mut join_set: JoinSet<CoreResult<(usize, TableDetails)>> = JoinSet::new();

        for (idx, tbl) in all_tables.iter().enumerate() {
            let cached = {
                let cache = managed.catalog.read_ignore_poison();
                cache
                    .get_table_details(database, &tbl.namespace, &tbl.name)
                    .cloned()
            };
            if let Some(details) = cached {
                join_set.spawn(async move { Ok((idx, details)) });
                continue;
            }

            let sem = Arc::clone(&sem);
            let managed = Arc::clone(&managed);
            let db = database.to_string();
            let ns = tbl.namespace.clone();
            let name = tbl.name.clone();
            join_set.spawn(async move {
                let _permit = sem.acquire_owned().await.map_err(|e| {
                    crate::CoreError::InvalidInput(format!("ER diagram semaphore closed: {e}"))
                })?;
                let details = managed.session.get_table_details(&db, &ns, &name).await?;
                {
                    let mut cache = managed.catalog.write_ignore_poison();
                    cache.set_table_details(&db, &ns, &name, details.clone());
                }
                Ok((idx, details))
            });
        }

        let mut details_by_idx: Vec<Option<TableDetails>> = vec![None; all_tables.len()];
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok((idx, details))) => {
                    details_by_idx[idx] = Some(details);
                }
                Ok(Err(e)) => return Err(e),
                Err(e) => {
                    return Err(crate::CoreError::InvalidInput(format!(
                        "ER diagram task failed: {e}"
                    )));
                }
            }
        }

        let mut key_to_idx: HashMap<(String, String), usize> = HashMap::new();
        let mut name_only_to_idx: HashMap<String, usize> = HashMap::new();
        for (idx, tbl) in all_tables.iter().enumerate() {
            key_to_idx.insert(
                (
                    tbl.namespace.to_ascii_lowercase(),
                    tbl.name.to_ascii_lowercase(),
                ),
                idx,
            );
            name_only_to_idx
                .entry(tbl.name.to_ascii_lowercase())
                .or_insert(idx);
        }

        let mut nodes: Vec<ErTableNode> = Vec::with_capacity(all_tables.len());
        let mut edges: Vec<ErEdge> = Vec::new();

        for (idx, tbl) in all_tables.iter().enumerate() {
            let details = details_by_idx[idx].take().unwrap_or_default();
            let fk_cols: HashSet<String> = details
                .foreign_keys
                .iter()
                .flat_map(|fk| fk.columns.iter().map(|c| c.to_ascii_lowercase()))
                .collect();

            let columns: Vec<ErColumn> = details
                .columns
                .into_iter()
                .map(|c| {
                    let is_fk = fk_cols.contains(&c.name.to_ascii_lowercase());
                    ErColumn {
                        name: c.name,
                        data_type: c.data_type,
                        nullable: c.nullable,
                        is_primary_key: c.is_primary_key,
                        is_foreign_key: is_fk,
                    }
                })
                .collect();

            let mut node = ErTableNode {
                database: tbl.database.clone(),
                namespace: tbl.namespace.clone(),
                name: tbl.name.clone(),
                kind: tbl.kind,
                columns,
                x: 0.0,
                y: 0.0,
                width: ER_NODE_WIDTH,
                height: 0.0,
            };
            node.height = node.compute_height();
            nodes.push(node);

            for fk in details.foreign_keys {
                let target_ns = if fk.referenced_namespace.is_empty() {
                    tbl.namespace.to_ascii_lowercase()
                } else {
                    fk.referenced_namespace.to_ascii_lowercase()
                };
                let target_tbl = fk.referenced_table.to_ascii_lowercase();
                let to_idx = key_to_idx
                    .get(&(target_ns, target_tbl.clone()))
                    .or_else(|| name_only_to_idx.get(&target_tbl))
                    .copied();

                if let Some(to_idx) = to_idx {
                    edges.push(ErEdge {
                        name: fk.name,
                        from_idx: idx,
                        from_columns: fk.columns,
                        to_idx,
                        to_columns: fk.referenced_columns,
                        on_update: fk.on_update,
                        on_delete: fk.on_delete,
                    });
                }
            }
        }

        layout_er_nodes(&mut nodes, &edges);

        Ok(ErDiagramData {
            database: database.to_string(),
            namespace: namespace.map(str::to_string),
            tables: nodes,
            edges,
            total_tables_in_scope,
            truncated,
        })
    }
}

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

fn layout_er_nodes(nodes: &mut [ErTableNode], edges: &[ErEdge]) {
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

fn sanitize_mermaid_id(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "table".to_string()
    } else {
        out
    }
}

fn sanitize_mermaid_type(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "unknown".to_string()
    } else {
        out
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConnectionRef;

    #[test]
    fn er_diagram_layout_separates_connected_components_without_overlap() {
        let mut nodes = vec![
            ErTableNode {
                database: "db".into(),
                namespace: "public".into(),
                name: "users".into(),
                kind: TableKind::Table,
                columns: vec![ErColumn {
                    name: "id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    is_primary_key: true,
                    is_foreign_key: false,
                }],
                x: 0.0,
                y: 0.0,
                width: ER_NODE_WIDTH,
                height: 62.0,
            },
            ErTableNode {
                database: "db".into(),
                namespace: "public".into(),
                name: "orders".into(),
                kind: TableKind::Table,
                columns: vec![
                    ErColumn {
                        name: "id".into(),
                        data_type: "integer".into(),
                        nullable: false,
                        is_primary_key: true,
                        is_foreign_key: false,
                    },
                    ErColumn {
                        name: "user_id".into(),
                        data_type: "integer".into(),
                        nullable: false,
                        is_primary_key: false,
                        is_foreign_key: true,
                    },
                ],
                x: 0.0,
                y: 0.0,
                width: ER_NODE_WIDTH,
                height: 82.0,
            },
            ErTableNode {
                database: "db".into(),
                namespace: "public".into(),
                name: "audit_log".into(),
                kind: TableKind::Table,
                columns: vec![],
                x: 0.0,
                y: 0.0,
                width: ER_NODE_WIDTH,
                height: 62.0,
            },
        ];
        let edges = vec![ErEdge {
            name: "orders_user_id_fkey".into(),
            from_idx: 1,
            from_columns: vec!["user_id".into()],
            to_idx: 0,
            to_columns: vec!["id".into()],
            on_update: None,
            on_delete: None,
        }];

        layout_er_nodes(&mut nodes, &edges);
        assert!(
            nodes[1].x > nodes[0].x,
            "child table should sit to the right of parent"
        );
        assert!(
            nodes[2].y > nodes[0].y + nodes[0].height,
            "isolated table sits below component"
        );
    }

    #[test]
    fn er_diagram_mermaid_and_svg_export_include_tables_and_edges() {
        let mut data = ErDiagramData {
            database: "app".into(),
            namespace: Some("public".into()),
            tables: vec![
                ErTableNode {
                    database: "app".into(),
                    namespace: "public".into(),
                    name: "users".into(),
                    kind: TableKind::Table,
                    columns: vec![ErColumn {
                        name: "id".into(),
                        data_type: "int".into(),
                        nullable: false,
                        is_primary_key: true,
                        is_foreign_key: false,
                    }],
                    x: 40.0,
                    y: 40.0,
                    width: ER_NODE_WIDTH,
                    height: 62.0,
                },
                ErTableNode {
                    database: "app".into(),
                    namespace: "public".into(),
                    name: "orders".into(),
                    kind: TableKind::Table,
                    columns: vec![ErColumn {
                        name: "user_id".into(),
                        data_type: "int".into(),
                        nullable: false,
                        is_primary_key: false,
                        is_foreign_key: true,
                    }],
                    x: 376.0,
                    y: 40.0,
                    width: ER_NODE_WIDTH,
                    height: 62.0,
                },
            ],
            edges: vec![ErEdge {
                name: "orders_user_id_fkey".into(),
                from_idx: 1,
                from_columns: vec!["user_id".into()],
                to_idx: 0,
                to_columns: vec!["id".into()],
                on_update: None,
                on_delete: None,
            }],
            total_tables_in_scope: 2,
            truncated: false,
        };
        data.relayout();
        let mermaid = data.to_mermaid();
        assert!(mermaid.starts_with("erDiagram\n"));
        assert!(mermaid.contains("orders }o--|| users : \"orders_user_id_fkey\""));
        assert!(mermaid.contains("int id PK"));

        let svg = data.to_svg();
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("<path "));
        assert!(svg.contains("public.users"));
    }

    #[tokio::test]
    async fn build_er_diagram_works_on_sqlite_foreign_keys() {
        let core = DbmngCore::open_in_memory().unwrap();
        let sid = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .unwrap();

        let mut s1 = core
            .execute_sql(
                sid,
                "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL)",
                Default::default(),
            )
            .await
            .unwrap();
        while s1.events.recv().await.is_some() {}

        let mut s2 = core
            .execute_sql(
                sid,
                "CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id))",
                Default::default(),
            )
            .await
            .unwrap();
        while s2.events.recv().await.is_some() {}

        let er = core
            .build_er_diagram(sid, "main", Some("main"), None)
            .await
            .unwrap();
        assert_eq!(er.tables.len(), 2);
        assert_eq!(er.edges.len(), 1);
        assert_eq!(er.tables[er.edges[0].from_idx].name, "orders");
        assert_eq!(er.tables[er.edges[0].to_idx].name, "users");
        let _ = core.close_session(sid).await;
    }
}
