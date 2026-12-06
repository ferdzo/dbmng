use dbmng_storage::ThemePreference;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{rgb, App, Hsla, Window};
use serde::Deserialize;

const DARK_TOKENS_JSON: &str = include_str!("../../../design/tokens/graphite-dark.json");
const LIGHT_TOKENS_JSON: &str = include_str!("../../../design/tokens/graphite-light.json");

#[derive(Debug, Deserialize)]
struct TokenFile {
    color: TokenColors,
}

#[derive(Debug, Deserialize)]
struct TokenColors {
    surface: SurfaceTokens,
    foreground: ForegroundTokens,
    border: BorderTokens,
    interaction: InteractionTokens,
    status: StatusTokens,
    syntax: SyntaxTokens,
    grid: GridTokens,
}

#[derive(Debug, Deserialize)]
struct SurfaceTokens {
    canvas: String,
    editor: String,
    panel: String,
    toolbar: String,
    elevated: String,
    overlay: String,
}

#[derive(Debug, Deserialize)]
struct ForegroundTokens {
    primary: String,
    secondary: String,
    muted: String,
    disabled: String,
    inverse: String,
}

#[derive(Debug, Deserialize)]
struct BorderTokens {
    subtle: String,
    default: String,
    strong: String,
    focus: String,
}

#[derive(Debug, Deserialize)]
struct InteractionTokens {
    accent: String,
    hover: String,
    pressed: String,
    selected: String,
    selected_inactive: String,
}

#[derive(Debug, Deserialize)]
struct StatusTokens {
    success: String,
    warning: String,
    error: String,
    info: String,
    disconnected: String,
}

#[derive(Debug, Deserialize)]
struct SyntaxTokens {
    keyword: String,
    string: String,
    number: String,
    function: String,
    type_color: Option<String>,
    #[serde(rename = "type")]
    ty: String,
}

#[derive(Debug, Deserialize)]
struct GridTokens {
    background: String,
    alternate_row: String,
    header: String,
    line: String,
    selected: String,
    null: String,
    number: String,
}

/// Resolved Graphite design system palette derived directly from `design/tokens/*.json`.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct GraphitePalette {
    pub is_dark: bool,
    // Surfaces
    pub canvas: Hsla,
    pub editor: Hsla,
    pub panel: Hsla,
    pub toolbar: Hsla,
    pub elevated: Hsla,
    pub overlay: Hsla,
    // Foregrounds
    pub fg_primary: Hsla,
    pub fg_secondary: Hsla,
    pub fg_muted: Hsla,
    pub fg_disabled: Hsla,
    pub fg_inverse: Hsla,
    // Borders
    pub border_subtle: Hsla,
    pub border_default: Hsla,
    pub border_strong: Hsla,
    pub border_focus: Hsla,
    // Interactions
    pub accent: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub selected: Hsla,
    pub selected_inactive: Hsla,
    // Status
    pub success: Hsla,
    pub warning: Hsla,
    pub error: Hsla,
    pub info: Hsla,
    pub disconnected: Hsla,
    // Object / Syntax accents
    pub syntax_keyword: Hsla,
    pub syntax_string: Hsla,
    pub syntax_number: Hsla,
    pub syntax_function: Hsla,
    pub syntax_type: Hsla,
    // Grid
    pub grid_bg: Hsla,
    pub grid_alt: Hsla,
    pub grid_header: Hsla,
    pub grid_line: Hsla,
    pub grid_selected: Hsla,
    pub grid_null: Hsla,
    pub grid_number: Hsla,
}

fn parse_hex(hex: &str) -> Hsla {
    let trimmed = hex.trim().trim_start_matches('#');
    let value = u32::from_str_radix(trimmed, 16).unwrap_or(0x171717);
    rgb(value).into()
}

impl GraphitePalette {
    pub fn for_preference(pref: ThemePreference) -> Self {
        let (json, is_dark) = match pref {
            ThemePreference::Dark => (DARK_TOKENS_JSON, true),
            ThemePreference::Light => (LIGHT_TOKENS_JSON, false),
        };
        let parsed: TokenFile =
            serde_json::from_str(json).expect("embedded Graphite token JSON must be valid");
        let c = parsed.color;
        Self {
            is_dark,
            canvas: parse_hex(&c.surface.canvas),
            editor: parse_hex(&c.surface.editor),
            panel: parse_hex(&c.surface.panel),
            toolbar: parse_hex(&c.surface.toolbar),
            elevated: parse_hex(&c.surface.elevated),
            overlay: parse_hex(&c.surface.overlay),
            fg_primary: parse_hex(&c.foreground.primary),
            fg_secondary: parse_hex(&c.foreground.secondary),
            fg_muted: parse_hex(&c.foreground.muted),
            fg_disabled: parse_hex(&c.foreground.disabled),
            fg_inverse: parse_hex(&c.foreground.inverse),
            border_subtle: parse_hex(&c.border.subtle),
            border_default: parse_hex(&c.border.default),
            border_strong: parse_hex(&c.border.strong),
            border_focus: parse_hex(&c.border.focus),
            accent: parse_hex(&c.interaction.accent),
            hover: parse_hex(&c.interaction.hover),
            pressed: parse_hex(&c.interaction.pressed),
            selected: parse_hex(&c.interaction.selected),
            selected_inactive: parse_hex(&c.interaction.selected_inactive),
            success: parse_hex(&c.status.success),
            warning: parse_hex(&c.status.warning),
            error: parse_hex(&c.status.error),
            info: parse_hex(&c.status.info),
            disconnected: parse_hex(&c.status.disconnected),
            syntax_keyword: parse_hex(&c.syntax.keyword),
            syntax_string: parse_hex(&c.syntax.string),
            syntax_number: parse_hex(&c.syntax.number),
            syntax_function: parse_hex(&c.syntax.function),
            syntax_type: parse_hex(c.syntax.type_color.as_deref().unwrap_or(&c.syntax.ty)),
            grid_bg: parse_hex(&c.grid.background),
            grid_alt: parse_hex(&c.grid.alternate_row),
            grid_header: parse_hex(&c.grid.header),
            grid_line: parse_hex(&c.grid.line),
            grid_selected: parse_hex(&c.grid.selected),
            grid_null: parse_hex(&c.grid.null),
            grid_number: parse_hex(&c.grid.number),
        }
    }
}

/// Apply the Graphite palette onto `gpui-component`'s global `Theme` so built-in
/// controls (`Editor`, `Input`, `Button`, `PopupMenu`, scrollbars) match Graphite.
pub fn apply_graphite_theme(
    pref: ThemePreference,
    window: Option<&mut Window>,
    cx: &mut App,
) -> GraphitePalette {
    let mode = match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
    };
    Theme::change(mode, window, cx);

    let p = GraphitePalette::for_preference(pref);
    let theme = Theme::global_mut(cx);
    let colors = &mut theme.colors;

    colors.background = p.editor;
    colors.foreground = p.fg_primary;
    colors.border = p.border_default;
    colors.input = p.border_default;
    colors.ring = p.border_focus;
    colors.caret = p.accent;
    colors.selection = p.selected;

    colors.primary = p.accent;
    colors.primary_foreground = p.fg_inverse;
    colors.primary_hover = p.accent.opacity(0.9);
    colors.primary_active = p.accent.opacity(0.8);

    colors.secondary = p.panel;
    colors.secondary_foreground = p.fg_primary;
    colors.secondary_hover = p.hover;
    colors.secondary_active = p.pressed;

    colors.accent = p.hover;
    colors.accent_foreground = p.fg_primary;

    colors.muted = p.elevated;
    colors.muted_foreground = p.fg_muted;

    colors.popover = p.overlay;
    colors.popover_foreground = p.fg_primary;

    colors.sidebar = p.panel;
    colors.sidebar_foreground = p.fg_primary;
    colors.sidebar_border = p.border_default;
    colors.sidebar_accent = p.selected;
    colors.sidebar_accent_foreground = p.fg_primary;

    colors.tab_bar = p.panel;
    colors.tab = p.panel;
    colors.tab_foreground = p.fg_secondary;
    colors.tab_active = p.editor;
    colors.tab_active_foreground = p.fg_primary;

    colors.table = p.grid_bg;
    colors.table_even = p.grid_alt;
    colors.table_head = p.grid_header;
    colors.table_head_foreground = p.fg_primary;
    colors.table_row_border = p.grid_line;
    colors.table_hover = p.hover;
    colors.table_active = p.grid_selected;
    colors.table_active_border = p.border_focus;

    colors.title_bar = p.toolbar;
    colors.title_bar_border = p.border_default;

    colors.success = p.success;
    colors.success_foreground = p.fg_inverse;
    colors.warning = p.warning;
    colors.warning_foreground = p.fg_inverse;
    colors.danger = p.error;
    colors.danger_foreground = p.fg_inverse;
    colors.info = p.info;
    colors.info_foreground = p.fg_inverse;

    colors.button = p.elevated;
    colors.button_foreground = p.fg_primary;
    colors.button_hover = p.hover;
    colors.button_active = p.pressed;
    colors.button_primary = p.accent;
    colors.button_primary_foreground = p.fg_inverse;
    colors.button_primary_hover = p.accent.opacity(0.9);
    colors.button_primary_active = p.accent.opacity(0.8);

    p
}
