# Graphite — dbmng design system

Version 0.1.0 · Proposed design baseline

Graphite is a quiet, compact visual language for dbmng, a native Rust/GPUI database IDE. Precision over decoration. The SQL and data are the primary content, not the interface. Take inspiration from Zed and DataGrip without copying them. This specification, the token files and `reference.html` are the source of truth for design work. The HTML is a static browser reference, not an application implementation.

## Principles

- Native desktop feel; dense, legible, keyboard-first and responsive.
- Muted neutral surfaces, subtle separators, restrained functional color.
- Contextual actions; progressive disclosure; consistent hover, focus and selection.
- No dashboard cards, gradients, decorative shadows, oversized headings or pill-shaped controls.
- Preserve existing database and SQL functionality; avoid speculative controls.

## Tokens

Use `tokens/graphite-dark.json` and `tokens/graphite-light.json`. Both have the same semantic keys. Integrate with the existing GPUI theme and component library rather than inventing a parallel framework. Use logical pixels and respect OS scaling. UI font Inter (system sans fallback); editor and grid JetBrains Mono (monospace fallback). Use tabular numerals. Default UI size 13, editor 14, grid 12; regular 400, medium 500, semibold 600. Keep primary labels legible; validate contrast in native renders, especially muted text and focus states. Do not use color alone to express errors, connection state or selection.

## Workspace anatomy

- Title bar: app name, command palette access, native window controls as appropriate.
- Activity bar: explorer, saved queries, history, settings. Activities replace sidebar content, not workspace tabs. Only expose implemented functionality.
- Sidebar: unified connection/object tree. Filter field and add connection action in header; expand connections into database/schema/table hierarchy. Lazy loading, refresh, contextual menus. No always-visible edit/delete actions per row. Use indentation, chevrons, icons, and status indicators.
- Workspace: generic document tabs for SQL editors and table inspectors where supported. Active tab has subtle accent line, matching content surface. Dirty indicator and close action. Resizable sidebar and editor/results split.
- Editor toolbar: Run, Stop, and supported actions; explicit connection and namespace per tab. No global run action detached from editor context. Unimplemented actions are omitted. SQL diagnostics inline or in Messages, not a permanent full-width banner.
- Results: result/message tabs, compact filter/export toolbar, typed column headers, virtualization, query statistics. No extra card wrapping. Status bar: connection, transaction state and editor position as supported.
- Disconnected state: same shell, meaningful empty prompts; do not populate fake results. Loading/error states must preserve layout and allow recovery.

## Component anatomy and states

| Component | Rules |
|---|---|
| Button | 28px high, 4px radius; primary accent only for main action; secondary subtle fill; ghost for toolbar; danger reserved for destructive action. |
| Icon button | 28px hit area, 16px outline icon; tooltip and accessible name; consistent disabled state. |
| Input/select | 30px high, 4px radius, canvas fill, subtle border; visible focus and inline validation. |
| Tab | 34px high; icon, label, optional dirty marker, close; selected state matches editor surface. |
| Tree row | 26px, 16px indentation step, chevron/icon/label/status; hover reveals actions without shifting layout; keyboard selection. |
| Toolbar | 36px high; related actions grouped with separators; no oversized text buttons. |
| Menu/popover | 6px radius, overlay surface, clear keyboard focus, escape dismisses, shortcut labels aligned right. |
| Dialog | compact form layout, meaningful title, primary and cancel actions; restore focus on close. |
| Splitter | 1px visual divider with wider invisible hit target; draggable; persist panel dimensions. |
| Status | icon or text alongside semantic color; connecting/loading distinct from failure. |

All applicable controls support default, hover, pressed, focused, selected, disabled, loading and invalid states. Keyboard navigation and visible focus must work. Use one consistent outline icon family (e.g. Lucide); database/vendor marks only where appropriate. Object colors: table/database blue, schema/key amber, view/FK cyan, function/index purple, column neutral. Avoid color-only distinctions.

## SQL editor and grid

Syntax palette: keyword purple, string green, numeric/constant amber, function cyan, type blue, identifier primary, operator secondary, comment muted. Keep syntax highlighting independent of database connectivity. No parser error may prevent sending SQL to the database.

Grid: 26px rows, 36px typed headers, subtle alternating surfaces and dividers; row number gutter; right-align numeric cells. NULL is muted italic text distinct from empty string. Selection fill and focused-cell border are separate. Truncate visually, preserve full values for copy/inspection. Use virtualization and bounded buffers; never load all data simply to render or filter it. Be explicit whether filtering acts on fetched results or the server. Editing must be visually distinct from selection, if supported.

## Implementation and validation

1. Inspect existing GPUI components and theme integration; reuse existing primitives.
2. Map semantic tokens to theme; build only necessary wrappers and a development component gallery.
3. Migrate shell and existing views incrementally. Preserve the database/SQL/result engine contracts and performance.
4. Verify dark and light themes, focus/hover/disabled states, multiple window sizes, connected/disconnected/error/loading states, large grids, keyboard navigation and high-DPI rendering. Capture real native screenshots. The supplied reference is illustrative, not evidence of implemented capabilities.

The proposed palette and dimensions are starting points, not verified native rendering measurements. Changes should be intentional and reflected in the token files and this specification.
