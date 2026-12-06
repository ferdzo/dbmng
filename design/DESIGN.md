# Graphite — dbmng design system

Version 0.4.0 · Graphite Flat

Graphite is a quiet, compact visual language for dbmng, a native Rust/GPUI database IDE. Precision over decoration. The SQL and data are the primary content, not the interface. Take inspiration from Zed and DataGrip without copying them. This specification, the token files and `reference.html` are the source of truth for design work. The HTML is an illustrative interactive browser reference, not an application implementation.

## Principles

- Native desktop feel; dense, legible, keyboard-first and responsive.
- Muted neutral surfaces, subtle separators, restrained functional color.
- Contextual actions; progressive disclosure; consistent hover, focus and selection.
- No dashboard cards, gradients, decorative shadows, oversized headings or pill-shaped controls.
- Preserve existing database and SQL functionality; avoid speculative controls.

## Tokens

Use `tokens/graphite-dark.json` and `tokens/graphite-light.json`. Both have the same semantic keys. Integrate with the existing GPUI theme and component library rather than inventing a parallel framework. Use logical pixels and respect OS scaling. UI font Inter (system sans fallback); editor and grid JetBrains Mono (monospace fallback). Use tabular numerals. Default UI size 13, editor 14, grid 12; regular 400, medium 500, semibold 600. Keep primary labels legible; validate contrast in native renders, especially muted text and focus states. Do not use color alone to express errors, connection state or selection.

## Workspace anatomy

- Title bar: app name, File / Edit / View / Database / Query / Help menus, command palette access and native window controls as appropriate. On platforms with native menus, avoid duplicating them.
- Activity bar: explorer, saved queries, history, settings. Activities replace sidebar content, not workspace tabs. Only expose implemented functionality.
- Sidebar: unified connection/object tree. Filter field and add connection action in header; expand connections into database/schema/table hierarchy. Lazy loading, refresh, contextual menus. No always-visible edit/delete actions per row. Use indentation, chevrons, icons, and status indicators.
- Workspace: generic document tabs for SQL editors and table inspectors where supported. Active tab has a 2px bottom accent line on the editor surface. Dirty indicator and close action. Resizable sidebar and editor/results split with square panels, continuous surfaces, and single-pixel separators (no panel gaps or rounded panel cards). Panels can collapse without discarding data.
- Editor toolbar: Run, Stop, and supported actions; explicit connection and namespace per tab. No global run action detached from editor context. Unimplemented actions are omitted. SQL diagnostics inline or in Messages, not a permanent full-width banner.
- Results: result/message tabs, compact filter/export toolbar, typed column headers, virtualization, query statistics. No extra card wrapping. Status bar: connection, transaction state and editor position as supported.
- Disconnected state: same shell, meaningful empty prompts; do not populate fake results. Loading/error states must preserve layout and allow recovery.

## Component anatomy and states

| Component | Rules |
|---|---|
| Button | 28px high, 4px radius; primary accent only for main action; secondary subtle fill; ghost for toolbar; danger reserved for destructive action. |
| Icon button | 28px hit area, 16px outline icon; tooltip and accessible name; consistent disabled state. |
| Input/select | 30px high, 4px radius, canvas fill, subtle border; visible focus and inline validation. |
| Tab | 32px high; icon, label, optional dirty marker, close; selected state matches editor surface. |
| Tree row | 22px, 16px indentation step, chevron/icon/label/status; hover reveals actions without shifting layout; keyboard selection. |
| Toolbar | 32px high; related actions grouped with separators; no oversized text buttons. |
| Menu/popover | 6px radius, overlay surface, clear keyboard focus, escape dismisses, shortcut labels aligned right. |
| Dialog | compact form layout, meaningful title, primary and cancel actions; restore focus on close. |
| Splitter | 1px visual divider with wider invisible hit target; draggable; persist panel dimensions. |
| Status | icon or text alongside semantic color; connecting/loading distinct from failure. |

All applicable controls support default, hover, pressed, focused, selected, disabled, loading and invalid states. Keyboard navigation and visible focus must work. Use one consistent outline icon family (e.g. Lucide); database/vendor marks only where appropriate. Object colors: table/database blue, schema/key amber, view/FK cyan, function/index purple, column neutral. Avoid color-only distinctions.

## Database engine identity

Use recognizable vendor marks for connection roots, the connection picker and the active editor connection selector when the artwork is authorized for that use. Keep generic outline icons for databases, schemas, tables, views and columns beneath the connection. Do not use a generic server glyph for a known engine if an approved mark is available.

- Engine marks: 16 x 16 logical pixel slot in dense controls; 24 x 24 in the connection creation picker. Preserve aspect ratio and use approved dark/light artwork where available.
- Keep connection state separate from the engine mark: connected, connecting, disconnected or error indicator plus accessible text. Production environment labels are independent of engine identity and state.
- Resolve icons by provider ID, never by parsing connection names. The UI resolves an optional provider icon resource through a generic registry; unknown or unavailable marks fall back to an engine abbreviation or neutral database glyph.
- Bundle approved SVG assets locally in the native app. Do not fetch icons over the network at runtime, recolor protected marks or infer permission from an icon library license.
- Review the [PostgreSQL trademark policy](https://www.postgresql.org/about/policies/trademarks/) and [MySQL logo policy](https://www.mysql.com/about/legal/logos.html) before distribution. The MySQL original logo has explicit permission restrictions. Use a neutral `MY` fallback if permission has not been established; use `PG` similarly if PostgreSQL logo permission is unresolved. The HTML reference optionally previews third-party artwork over the network; it does not grant redistribution rights.

## SQL editor and grid

Syntax palette: keyword purple, string green, numeric/constant amber, function cyan, type blue, identifier primary, operator secondary, comment muted. Keep syntax highlighting independent of database connectivity. No parser error may prevent sending SQL to the database.

Grid: 24px rows, 36px typed headers, subtle alternating surfaces and dividers; row number gutter; right-align numeric cells. NULL is muted italic text distinct from empty string. Selection fill and focused-cell border are separate. Truncate visually, preserve full values for copy/inspection. Use virtualization and bounded buffers; never load all data simply to render or filter it. Be explicit whether filtering acts on fetched results or the server. Editing must be visually distinct from selection, if supported.

## Implementation and validation

1. Inspect existing GPUI components and theme integration; reuse existing primitives.
2. Map semantic tokens to theme; build only necessary wrappers and a development component gallery.
3. Migrate shell and existing views incrementally. Preserve the database/SQL/result engine contracts and performance.
4. Verify dark and light themes, focus/hover/disabled states, multiple window sizes, connected/disconnected/error/loading states, large grids, keyboard navigation and high-DPI rendering. Capture real native screenshots. The supplied reference is illustrative, not evidence of implemented capabilities.

The proposed palette and dimensions are starting points, not verified native rendering measurements. Changes should be intentional and reflected in the token files and this specification.

## Document lifecycle and application menus

- Distinguish saved SQL files, scratch consoles and object inspectors. Tab labels and icons reflect document type; a connection marker can provide context without replacing the document icon. Close buttons are real actions with accessible labels and tooltips; keep a fixed slot on every document tab. A dirty dot occupies the same slot and changes to a close icon on hover/focus. Prompt Save / Discard / Cancel for unsaved file changes; closing a console must not silently commit or roll back an open transaction. Warn about active queries and transaction state and offer appropriate actions.
- Tab strip: new console, overflow menu, scrolling when crowded, drag reorder, middle-click close, keyboard navigation. Context menu: Close, Close Others, Close All, Pin/Unpin and Rename where meaningful. Reopen recently closed documents where supported; never restore a transaction implicitly.
- File menu: New SQL Console (Ctrl+N), Open SQL File (Ctrl+O), Save (Ctrl+S), Save As (Ctrl+Shift+S), Close Tab (Ctrl+W), Reopen Closed Tab (Ctrl+Shift+T), Exit. View toggles explorer/results and theme; Database contains connection actions; Query contains execution actions. Other menus and commands appear only when implemented. Use the shared command registry. Platform shortcut conventions take precedence.
- Results and explorer panel headers include an accessible collapse/close action and overflow when needed. Closing a panel hides it, not its data or session. Restore via View or activity bar. Persist layout separately from document/session state.

## New connection workflow

Replace engine-specific buttons with a single New Connection entry point (sidebar plus, Database menu, command palette). Open a modal with a searchable, keyboard-navigable provider list on the left and a configuration form on the right. Only registered, usable providers appear in the production picker (initially PostgreSQL and MySQL); future engines are not disabled placeholders. Search by display name/aliases; preserve selected provider and show an empty state when no match. Provider entries have approved engine mark, name, optional brief description, and clear selected state. Arrow keys navigate the focused list, Enter selects; Tab moves to form; Escape cancels; restore focus on dismiss. Do not unexpectedly submit the connection when selecting a provider.

- Provider selection determines form fields and validation through provider-supplied descriptors or a registered form implementation, not hardcoded branches in the shared picker. Default ports PostgreSQL 5432, MySQL 3306; allow override. Preserve unsaved input per provider during selection changes when practical; never copy passwords across providers.
- Right pane: connection name, host, port, database (optional when provider allows), username, password, and supported TLS/SSH configuration. General / TLS / SSH sections only if implemented. Passwords use secure local storage; do not log secrets. Test Connection reports progress, success or actionable error without closing. Save creates/updates the profile; Connect may be a separate explicit action or a clearly named Save & Connect action. Cancel discards edits; never imply a successful test when none occurred. Disable conflicting actions during in-flight operations.
- Use 24px engine marks in picker, 16px in compact selectors. Use a 220px provider pane and 720px suggested dialog width (adapt to available space); 48px provider rows, 32px search field, 20px close hit area. At narrow sizes switch to a two-step provider selection then form with Back. Keep labels and focus visible in both themes.
- Active query connection selection is a separate searchable popover of saved profiles, with engine logo, name, state, and environment if configured. It must not silently switch an existing session with an active transaction. Namespace selector is separate. No selection is derived implicitly from explorer focus.

The 0.2.0 HTML includes interactive illustrative menus, tab closing and provider selection, not real file I/O, connection testing or database operations. Any unavailable functionality in the native application must be implemented before exposing its command, or omitted until supported.

## UI Restraint Rules

Every visual element, badge, border, and line of copy must serve a clear functional purpose (orient the user, communicate state, or guide an action):

- **No perpetual normal-state badges:** Show status pills only for non-default or exceptional states (`Disconnected`, `Connecting…`, `Isolated`, `Error`, `Running`). Omit `Connected` or `Shared` pills when in the normal steady state.
- **No context leakage in copy:** User-facing strings describe the user's task, never internal architecture, storage mechanics, or engineering rationale (no *"so the UI stays fast"*, *"stored in OS keyring"*, etc.).
- **No redundant explainer sentences:** Do not place a sentence beneath buttons that repeats what the buttons already say.
- **No emojis or decorative gradients:** Use pure neutral Graphite grays (monochrome accent in both dark and light modes) and consistent Lucide / official Devicon / Simple Icons monochrome SVGs.
- **Plain, literal voice:** Use direct nouns and verbs; never marketing filler.
