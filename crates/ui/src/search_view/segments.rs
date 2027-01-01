use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
    },
    div,
};

use super::SearchView;

/// Renders the segmented sentence bar when a multi-segment lookup is active.
pub fn render_segments_bar(view: &SearchView, cx: &mut Context<SearchView>) -> AnyElement {
    let muted = cx.theme().muted_foreground;

    let mut segments_bar = h_flex().w_full().flex_wrap().items_center().gap_1();
    for (idx, seg) in view.segments.iter().enumerate() {
        let has_entries = !seg.entries.is_empty();
        let is_active = view.active_segment_idx == Some(idx);
        if has_entries {
            let mut btn = Button::new(("seg", idx))
                .xsmall()
                .label(seg.text.clone());
            btn = if is_active {
                btn.primary()
            } else {
                btn.outline()
            };
            segments_bar = segments_bar.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.select_segment(idx, cx);
            })));
        } else if !seg.text.trim().is_empty() {
            segments_bar = segments_bar.child(
                div()
                    .px_0p5()
                    .text_xs()
                    .text_color(muted)
                    .child(SharedString::from(seg.text.clone())),
            );
        }
    }

    segments_bar.into_any_element()
}
