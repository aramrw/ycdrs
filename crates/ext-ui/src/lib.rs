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
pub mod theme;

pub use anki_term_search::{
    AnkiNoteMatch, AnkiNoteSearchFn, AnkiTermInputStyle, AnkiTermSearchEvent, AnkiTermSearchInput,
    ipc_anki_search_fn,
};
pub use hover_text::{HoverText, char_range_at};
pub use icons::resolve_icon_name;
pub use platform::activate_app;
pub use popup_bounds::{popup_bounds_for_anchor, popup_bounds_for_anchor_below};
pub use scan_text::{ActiveScanHighlight, OnScanHover, ScanHoverHit, ScanText};
pub use theme::{
    AppTheme, active_app_theme, apply_app_theme, apply_saved_app_theme, apply_sharp_theme,
};
