use serde::{Deserialize, Serialize};

/// Screen-coordinate anchor of a target word and its surrounding line/region, used to position
/// floating dictionary popups directly above or below the anchor without occluding it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PopupAnchor {
    /// Horizontal screen coordinate (e.g. cursor X or center of the target word).
    #[serde(alias = "word_x")]
    pub x: f32,
    /// Top Y edge of the region/line to avoid covering.
    #[serde(alias = "bar_top_y")]
    pub top_y: f32,
    /// Bottom Y edge of the region/line to avoid covering.
    #[serde(alias = "bar_bottom_y")]
    pub bottom_y: f32,
}

/// Computes `(x, y)` top-left window origin in screen coordinates for a popup of size
/// `(popup_w, popup_h)` on a display `(display_x, display_y, display_w, display_h)`.
///
/// When `prefer_below` is `false`, opens centered over `anchor.x` and directly above
/// `anchor.top_y` when space permits, flipping below `anchor.bottom_y` near the top of the screen.
/// When `prefer_below` is `true`, prefers placing directly below `anchor.bottom_y`.
fn compute_popup_origin_with_preference(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
    prefer_below: bool,
) -> (f32, f32) {
    let margin = 12.0;
    let gap = 8.0;

    if let Some(a) = anchor {
        let min_x = display_x + margin;
        let max_x = (display_x + display_w - popup_w - margin).max(min_x);
        let x = (a.x - popup_w * 0.5).clamp(min_x, max_x);

        let space_above = a.top_y - display_y;
        let space_below = (display_y + display_h) - a.bottom_y;
        let min_y = display_y + margin;
        let max_y = (display_y + display_h - popup_h - margin).max(min_y);

        let y = if prefer_below {
            if space_below >= popup_h + gap || space_below >= space_above {
                (a.bottom_y + gap).clamp(min_y, max_y)
            } else {
                (a.top_y - popup_h - gap).clamp(min_y, max_y)
            }
        } else if space_above >= popup_h + gap || space_above >= space_below {
            (a.top_y - popup_h - gap).clamp(min_y, max_y)
        } else {
            (a.bottom_y + gap).clamp(min_y, max_y)
        };
        (x, y)
    } else {
        let x = display_x + (display_w - popup_w) * 0.5;
        let y = (display_y + display_h - popup_h - 140.0).max(display_y + 24.0);
        (x, y)
    }
}

/// Computes `(x, y)` top-left window origin in screen coordinates for a popup of size
/// `(popup_w, popup_h)` on a display `(display_x, display_y, display_w, display_h)`.
///
/// Opens centered over `anchor.x` and directly above `anchor.top_y` when space permits,
/// flipping smoothly below `anchor.bottom_y` when placed near the top of the screen.
pub fn compute_popup_origin(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
) -> (f32, f32) {
    compute_popup_origin_with_preference(
        anchor,
        popup_w,
        popup_h,
        display_x,
        display_y,
        display_w,
        display_h,
        false,
    )
}

/// Same as [`compute_popup_origin`], except it prefers placing the popup directly below
/// `anchor.bottom_y` (e.g. dropdown-style popups triggered from a header toolbar button).
pub fn compute_popup_origin_below(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
) -> (f32, f32) {
    compute_popup_origin_with_preference(
        anchor,
        popup_w,
        popup_h,
        display_x,
        display_y,
        display_w,
        display_h,
        true,
    )
}
