//! Thin GPUI helper kit for `ycdrs` extensions and host UI.
//!
//! Intentionally depends **only** on `gpui-kit` and `ycdrs-ipc` (zero SQLite, zero `rodio`,
//! zero `yomichan_rs` engine, zero desktop app views) so editing the main app never forces
//! extensions to rebuild.

pub mod anki_term_search;
pub mod hover_text;
pub mod icons;
pub mod platform;
pub mod popup_bounds;
pub mod scan_text;

pub use anki_term_search::{
    AnkiNoteMatch, AnkiNoteSearchFn, AnkiTermInputStyle, AnkiTermSearchEvent, AnkiTermSearchInput,
    ipc_anki_search_fn,
};
pub use hover_text::{HoverText, char_range_at};
pub use icons::resolve_icon_name;
pub use platform::activate_app;
pub use popup_bounds::{popup_bounds_for_anchor, popup_bounds_for_anchor_below};
pub use scan_text::{ActiveScanHighlight, OnScanHover, ScanHoverHit, ScanText};

/// Applies `mode` and enforces sharp 0px corners across all GPUI Component
/// surfaces, buttons, inputs, tags, and switch tracks/thumbs.
pub fn apply_sharp_theme(mode: gpui_kit::component::ThemeMode, cx: &mut gpui_kit::App) {
    gpui_kit::component::Theme::change(mode, None, cx);
    gpui_kit::component::Theme::update(cx, |theme| {
        theme.radius = gpui_kit::px(0.0);
        theme.radius_lg = gpui_kit::px(0.0);
        theme.window_radius = gpui_kit::px(0.0);
    });
}
