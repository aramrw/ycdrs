mod overlay;
mod scanner;

pub use overlay::{HoverPopupOverlay, compute_in_window_popup_rect};
pub use scanner::{HoverScanConfig, HoverScanTracker, ScanAction, lookup_hover_hit};
