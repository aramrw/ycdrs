use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, Modifiers, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderOnce,
    SharedString, Size, StyledText, TextLayout, UnderlineStyle, Window, px,
};

/// Returns the UTF-8 byte range of the character containing `byte_ix`, or `None` if out of bounds.
pub fn char_range_at(text: &str, byte_ix: usize) -> Option<Range<usize>> {
    if text.is_empty() || byte_ix >= text.len() {
        return None;
    }
    for (start, ch) in text.char_indices() {
        let end = start + ch.len_utf8();
        if byte_ix < end {
            return Some(start..end);
        }
    }
    None
}

/// Clamps `range` to valid UTF-8 character boundaries within `text`.
fn clamp_to_char_bounds(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    if text.is_empty() || range.start >= range.end || range.start >= text.len() {
        return None;
    }
    let mut start = range.start.min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = range.end.min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    (start < end).then_some(start..end)
}

type HoverCallback = Box<dyn Fn(Option<usize>, MouseMoveEvent, &mut Window, &mut App) + 'static>;
type ClickCallback = Box<dyn Fn(usize, &mut Window, &mut App) + 'static>;

/// Cross-platform hoverable & clickable text built on GPUI's `StyledText`
/// and GPU-shaped `TextLayout` hit-testing with configurable hit padding.
///
/// Works identically across macOS, Linux, Windows, and mobile GPUI backends
/// without per-character `div` layout overhead.
#[derive(IntoElement)]
pub struct HoverText {
    id: ElementId,
    text: SharedString,
    highlight_range: Option<Range<usize>>,
    selection_range: Option<Range<usize>>,
    highlight_color: Hsla,
    accent_color: Hsla,
    hit_padding: Pixels,
    clickable_ranges: Vec<Range<usize>>,
    on_hover: Option<HoverCallback>,
    on_click: Option<ClickCallback>,
}

impl HoverText {
    /// Creates a new `HoverText` element with forgiving default hit padding (`8px`).
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            highlight_range: None,
            selection_range: None,
            highlight_color: gpui_kit::rgba(0x3b82f644).into(),
            accent_color: gpui_kit::rgb(0x60a5fa).into(),
            hit_padding: px(8.0),
            clickable_ranges: Vec::new(),
            on_hover: None,
            on_click: None,
        }
    }

    /// Sets invisible padding around the text layout that still snaps hover/click hits
    /// to the nearest character (useful for small or padded text pills).
    pub fn hit_padding(mut self, padding: Pixels) -> Self {
        self.hit_padding = padding.max(px(0.0));
        self
    }

    /// Highlights and underlines a UTF-8 byte range (typically the matched dictionary word).
    pub fn highlight_range(mut self, range: Option<Range<usize>>) -> Self {
        self.highlight_range = range;
        self
    }

    /// Highlights an active drag-selection UTF-8 byte range (takes visual precedence over `highlight_range`).
    pub fn selection_range(mut self, range: Option<Range<usize>>) -> Self {
        self.selection_range = range;
        self
    }

    /// Sets the highlight background and underline accent colors.
    pub fn highlight_colors(mut self, background: Hsla, underline: Hsla) -> Self {
        self.highlight_color = background;
        self.accent_color = underline;
        self
    }

    /// Registers a character-level hover listener receiving `Some(byte_offset)` over text.
    pub fn on_hover(
        mut self,
        listener: impl Fn(Option<usize>, MouseMoveEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Some(Box::new(listener));
        self
    }

    /// Registers clickable byte ranges inside the text.
    pub fn on_click(
        mut self,
        ranges: Vec<Range<usize>>,
        listener: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.clickable_ranges = ranges;
        self.on_click = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for HoverText {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let selection = self
            .selection_range
            .and_then(|r| clamp_to_char_bounds(self.text.as_ref(), r));

        let highlights: Vec<(Range<usize>, HighlightStyle)> = if let Some(clamped) = selection {
            vec![(
                clamped,
                HighlightStyle {
                    background_color: Some(gpui_kit::rgba(0x3b82f677).into()),
                    ..Default::default()
                },
            )]
        } else {
            self.highlight_range
                .and_then(|r| clamp_to_char_bounds(self.text.as_ref(), r))
                .map(|clamped| {
                    vec![(
                        clamped,
                        HighlightStyle {
                            background_color: Some(self.highlight_color),
                            underline: Some(UnderlineStyle {
                                thickness: px(2.0),
                                color: Some(self.accent_color),
                                wavy: false,
                            }),
                            ..Default::default()
                        },
                    )]
                })
                .unwrap_or_default()
        };

        let styled = if highlights.is_empty() {
            StyledText::new(self.text)
        } else {
            StyledText::new(self.text).with_highlights(highlights)
        };

        HoverTextElement {
            id: self.id,
            text: styled,
            hit_padding: self.hit_padding,
            clickable_ranges: self.clickable_ranges,
            on_hover: self.on_hover,
            on_click: self.on_click,
        }
    }
}

#[derive(Default)]
struct HoverTextState {
    hovered_index: Rc<Cell<Option<usize>>>,
    last_modifiers: Rc<Cell<Modifiers>>,
    mouse_down_index: Rc<Cell<Option<usize>>>,
}

struct HoverTextElement {
    id: ElementId,
    text: StyledText,
    hit_padding: Pixels,
    clickable_ranges: Vec<Range<usize>>,
    on_hover: Option<HoverCallback>,
    on_click: Option<ClickCallback>,
}

fn resolve_padded_index(
    text_layout: &TextLayout,
    position: Point<Pixels>,
    text_bounds: Bounds<Pixels>,
    pad: Pixels,
) -> Option<usize> {
    if let Ok(ix) = text_layout.index_for_position(position) {
        return Some(ix);
    }
    if pad <= px(0.0) || text_bounds.size.width <= px(0.0) || text_bounds.size.height <= px(0.0) {
        return None;
    }

    let min_y = text_bounds.top() + px(0.5);
    let max_y = (text_bounds.bottom() - px(0.5)).max(min_y);
    let clamped_y = position.y.clamp(min_y, max_y);

    // Vertical forgiveness: snap directly above/below characters without hitting empty space
    // past the end of shorter wrapped lines.
    if let Ok(ix) = text_layout.index_for_position(Point::new(position.x, clamped_y)) {
        return Some(ix);
    }

    // Horizontal edge forgiveness within `pad`.
    let min_x = text_bounds.left() + px(0.5);
    let max_x = (text_bounds.right() - px(0.5)).max(min_x);
    if position.x < text_bounds.left() && text_bounds.left() - position.x <= pad {
        return text_layout
            .index_for_position(Point::new(min_x, clamped_y))
            .ok();
    }
    if position.x >= text_bounds.left() {
        let nudged_x = (position.x - pad).clamp(min_x, max_x);
        return text_layout
            .index_for_position(Point::new(nudged_x, clamped_y))
            .ok();
    }

    None
}

impl Element for HoverTextElement {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Bounds<Pixels>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.text
            .prepaint(None, inspector_id, bounds, state, window, cx);
        let pad = self.hit_padding.max(px(0.0));
        let hit_bounds = Bounds {
            origin: Point::new(bounds.origin.x - pad, bounds.origin.y - pad),
            size: Size::new(bounds.size.width + pad * 2.0, bounds.size.height + pad * 2.0),
        };
        let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
        (hitbox, bounds)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (hitbox, text_bounds) = prepaint.clone();
        let text_layout = self.text.layout().clone();
        let hit_padding = self.hit_padding.max(px(0.0));
        let on_hover = self.on_hover.take().map(Rc::new);
        let on_click = self.on_click.take().map(Rc::new);
        let clickable_ranges = std::mem::take(&mut self.clickable_ranges);

        window.with_element_state::<HoverTextState, _>(
            global_id.unwrap(),
            |existing_state, window| {
                let state = existing_state.unwrap_or_default();

                if let Some(cb) = on_hover {
                    let hovered_index = state.hovered_index.clone();
                    let last_modifiers = state.last_modifiers.clone();
                    let hitbox_move = hitbox.clone();
                    let text_layout_move = text_layout.clone();
                    let cb_move = cb.clone();

                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        if hitbox_move.is_hovered(window) {
                            let prev = hovered_index.get();
                            let prev_mods = last_modifiers.get();
                            let updated = resolve_padded_index(
                                &text_layout_move,
                                event.position,
                                text_bounds,
                                hit_padding,
                            );
                            if prev != updated || (updated.is_some() && prev_mods.shift != event.modifiers.shift)
                            {
                                hovered_index.set(updated);
                                last_modifiers.set(event.modifiers);
                                cb_move(updated, event.clone(), window, cx);
                            }
                        } else if hovered_index.get().is_some() {
                            hovered_index.set(None);
                            last_modifiers.set(event.modifiers);
                            cb_move(None, event.clone(), window, cx);
                        }
                    });

                    let hovered_index_exit = state.hovered_index.clone();
                    let last_modifiers_exit = state.last_modifiers.clone();
                    window.on_mouse_event(move |event: &MouseExitEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        if hovered_index_exit.get().is_some() {
                            hovered_index_exit.set(None);
                            last_modifiers_exit.set(event.modifiers);
                            cb(
                                None,
                                MouseMoveEvent {
                                    position: event.position,
                                    pressed_button: event.pressed_button,
                                    modifiers: event.modifiers,
                                },
                                window,
                                cx,
                            );
                        }
                    });
                }

                if let Some(click_cb) = on_click {
                    let down_state = state.mouse_down_index.clone();
                    let hitbox_down = hitbox.clone();
                    let text_layout_down = text_layout.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && hitbox_down.is_hovered(window)
                        {
                            let ix = resolve_padded_index(
                                &text_layout_down,
                                event.position,
                                text_bounds,
                                hit_padding,
                            );
                            down_state.set(ix);
                        }
                    });

                    let up_state = state.mouse_down_index.clone();
                    let hitbox_up = hitbox.clone();
                    let text_layout_up = text_layout.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                            return;
                        }
                        let Some(down_ix) = up_state.take() else {
                            return;
                        };
                        if !hitbox_up.is_hovered(window) {
                            return;
                        }
                        if let Some(up_ix) = resolve_padded_index(
                            &text_layout_up,
                            event.position,
                            text_bounds,
                            hit_padding,
                        ) {
                            let same_range = clickable_ranges
                                .iter()
                                .any(|r| r.contains(&down_ix) && r.contains(&up_ix));
                            if same_range {
                                click_cb(down_ix, window, cx);
                            }
                        }
                    });
                }

                self.text
                    .paint(None, inspector_id, bounds, request_state, &mut (), window, cx);
                ((), state)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{char_range_at, clamp_to_char_bounds};

    #[test]
    fn char_range_and_clamp_respect_utf8_boundaries() {
        let s = "食べる!";
        assert_eq!(char_range_at(s, 0), Some(0..3));
        assert_eq!(char_range_at(s, 2), Some(0..3));
        assert_eq!(char_range_at(s, 3), Some(3..6));
        assert_eq!(char_range_at(s, 9), Some(9..10));
        assert_eq!(char_range_at(s, 10), None);

        assert_eq!(clamp_to_char_bounds(s, 1..5), Some(0..6));
        assert_eq!(clamp_to_char_bounds(s, 10..12), None);
    }
}
