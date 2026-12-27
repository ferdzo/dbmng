use std::collections::HashSet;
use std::fmt::Write as _;

use super::layout::edge_anchor_points;
use super::{ER_HEADER_HEIGHT, ER_MAX_VISIBLE_COLS, ER_ROW_HEIGHT, ErDiagramData, ErTableNode};

impl ErDiagramData {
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
