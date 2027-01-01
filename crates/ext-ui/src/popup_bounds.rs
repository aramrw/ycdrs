use gpui_kit::{App, Bounds, Pixels, Point, Size, px};
use ycdrs_ipc::{PopupAnchor, compute_popup_origin, compute_popup_origin_below};

/// Computes GPUI window bounds for a floating popup of `(popup_w, popup_h)` anchored to
/// `anchor` on the matching display (falling back to the primary display).
pub fn popup_bounds_for_anchor(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, false, cx)
}

/// Same as [`popup_bounds_for_anchor`], except it prefers placing the popup directly below
/// `anchor.bottom_y` (ideal for dropdown popups opened from a top header toolbar).
pub fn popup_bounds_for_anchor_below(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, true, cx)
}

fn popup_bounds_for_anchor_with_preference(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    prefer_below: bool,
    cx: &App,
) -> Bounds<Pixels> {
    let display = anchor
        .and_then(|a| {
            cx.displays().into_iter().find(|d| {
                let b = d.bounds();
                let dx = f32::from(b.origin.x);
                let dy = f32::from(b.origin.y);
                let dw = f32::from(b.size.width);
                let dh = f32::from(b.size.height);
                a.x >= dx && a.x <= dx + dw && a.top_y >= dy && a.top_y <= dy + dh
            })
        })
        .or_else(|| cx.primary_display());

    match display {
        Some(display) => {
            let b = display.bounds();
            let (x, y) = if prefer_below {
                compute_popup_origin_below(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            } else {
                compute_popup_origin(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            };
            Bounds {
                origin: Point::new(px(x), px(y)),
                size: Size::new(px(popup_w), px(popup_h)),
            }
        }
        None => Bounds::centered(None, gpui_kit::size(px(popup_w), px(popup_h)), cx),
    }
}
