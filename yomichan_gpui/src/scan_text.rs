use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, BorderStyle, Bounds, Corners, DispatchPhase, Edges, Element, ElementId,
    GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, SharedString, StyledText, Subscription, TextLayout,
    Window,
    base::{TextSelectionHandle, TextSelectionRegistration, TextSelectionRun, Theme},
    component::ActiveTheme,
    px, transparent_black,
};
use yomichan_ipc::PopupAnchor;

/// Metadata emitted when the pointer hovers over a character inside a [`ScanText`] span.
#[derive(Clone, Debug)]
pub struct ScanHoverHit {
    pub span_id: ElementId,
    pub text: SharedString,
    pub byte_offset: usize,
    /// Anchor relative to the containing window's top-left origin.
    pub window_anchor: PopupAnchor,
    /// Anchor in screen coordinates (for floating OS popup windows).
    pub screen_anchor: PopupAnchor,
    pub modifiers: Modifiers,
    pub mouse_button_down: bool,
}

/// Identifies the currently scanned/matched byte range within a specific [`ScanText`] span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveScanHighlight {
    pub span_id: ElementId,
    pub range: Range<usize>,
}

/// Callback invoked when the pointer moves across characters in a [`ScanText`] span
/// (`Some(hit)`) or leaves the span (`None`).
pub type OnScanHover = Arc<dyn Fn(Option<ScanHoverHit>, &mut Window, &mut App) + Send + Sync>;

type RangeClickCallback = Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>;

struct ScanTextState {
    selection: Option<(SharedString, TextSelectionHandle, Subscription)>,
    mouse_down: Rc<Cell<Option<(Point<Pixels>, usize)>>>,
    last_hover: Rc<Cell<Option<(usize, Modifiers, bool)>>>,
}

impl Default for ScanTextState {
    fn default() -> Self {
        Self {
            selection: None,
            mouse_down: Rc::new(Cell::new(None)),
            last_hover: Rc::new(Cell::new(None)),
        }
    }
}

/// Unified GPUI text element supporting GPU-shaped `TextLayout` hit-testing,
/// cross-element drag selection (`TextSelectionHandle`), clickable link ranges,
/// Yomitan-style matched-word scan highlighting, and character-level hover scanning.
pub struct ScanText {
    id: ElementId,
    text: SharedString,
    styled_text: StyledText,
    document_order: u64,
    selectable: bool,
    clickable_ranges: Vec<Range<usize>>,
    on_click: Option<RangeClickCallback>,
    scan_highlight: Option<Range<usize>>,
    on_hover_scan: Option<OnScanHover>,
}

impl ScanText {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        let styled_text = StyledText::new(text.clone());
        Self {
            id: id.into(),
            text,
            styled_text,
            document_order: 0,
            selectable: true,
            clickable_ranges: Vec::new(),
            on_click: None,
            scan_highlight: None,
            on_hover_scan: None,
        }
    }

    pub fn highlights(mut self, highlights: Vec<(Range<usize>, HighlightStyle)>) -> Self {
        self.styled_text = StyledText::new(self.text.clone()).with_highlights(highlights);
        self
    }

    pub fn document_order(mut self, order: u64) -> Self {
        self.document_order = order;
        self
    }

    pub fn selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    pub fn clickable_ranges(
        mut self,
        ranges: Vec<Range<usize>>,
        on_click: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.clickable_ranges = ranges;
        self.on_click = Some(Rc::new(on_click));
        self
    }

    pub fn scan_highlight(mut self, range: Option<Range<usize>>) -> Self {
        self.scan_highlight = range;
        self
    }

    pub fn on_hover_scan(mut self, on_hover_scan: Option<OnScanHover>) -> Self {
        self.on_hover_scan = on_hover_scan;
        self
    }
}

/// Clamps `range` outward to valid UTF-8 character boundaries within `text`.
pub(crate) fn clamp_to_char_bounds(text: &str, range: Range<usize>) -> Option<Range<usize>> {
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

pub(crate) fn selection_quad_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )];
    }

    let mut quads = vec![Bounds::from_corners(
        start,
        Point::new(bounds.right(), start.y + line_height),
    )];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), start.y + line_height),
            Point::new(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        Point::new(bounds.left(), end.y),
        Point::new(end.x, end.y + line_height),
    ));
    quads
}

fn paint_quads_for_range(
    layout: &TextLayout,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    for bounds in selection_quad_bounds(start, end, layout.bounds(), layout.line_height()) {
        window.paint_quad(PaintQuad {
            bounds,
            background: color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
    }
}

impl Element for ScanText {
    type RequestLayoutState = Option<TextSelectionHandle>;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let global_id = global_id.expect("ScanText must have a stable element id");
        let handle = window.with_element_state(
            global_id,
            |retained: Option<ScanTextState>, window| {
                let mut state = retained.unwrap_or_default();
                let handle = if self.selectable {
                    let needs_new = state
                        .selection
                        .as_ref()
                        .is_none_or(|(prev_text, _, _)| prev_text != &self.text);
                    if needs_new {
                        let new_handle = TextSelectionHandle::new(self.text.clone(), cx);
                        let refresh = new_handle.refresh_window_on_change(window, cx);
                        state.selection = Some((self.text.clone(), new_handle.clone(), refresh));
                        state.mouse_down.set(None);
                        state.last_hover.set(None);
                        Some(new_handle)
                    } else {
                        state.selection.as_ref().map(|(_, h, _)| h.clone())
                    }
                } else {
                    state.selection = None;
                    None
                };
                (handle, state)
            },
        );
        let (layout_id, ()) = self.styled_text.request_layout(None, inspector_id, window, cx);
        (layout_id, handle)
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled_text
            .prepaint(None, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        if let Some(sel_handle) = handle {
            let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_document_order(self.document_order)
                .with_text_bounds(vec![bounds])
                .with_rendered_element(sel_handle, window, cx);
            sel_handle.register(registration, window, cx);
        }
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled_text.layout().clone();

        if let Some(sel_handle) = handle {
            let projection = sel_handle.update_runs(
                &[
                    TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)
                        .with_document_order(self.document_order),
                ],
                cx,
            );
            let color = Theme::global(cx).tokens.colors.selection;
            for range in projection.ranges().iter().flatten().cloned() {
                paint_quads_for_range(&layout, range, color, window);
            }
        }

        if let Some(range) = self
            .scan_highlight
            .clone()
            .and_then(|r| clamp_to_char_bounds(self.text.as_ref(), r))
        {
            let highlight_color: Hsla = if cx.theme().mode.is_dark() {
                gpui_kit::rgba(0x9ca3af55).into()
            } else {
                gpui_kit::rgba(0x6b728044).into()
            };
            paint_quads_for_range(&layout, range, highlight_color, window);
        }

        let clickable_ranges = std::mem::take(&mut self.clickable_ranges);
        let on_click = self.on_click.take();
        let on_hover_scan = self.on_hover_scan.take();

        if on_click.is_some() || on_hover_scan.is_some() {
            let global_id = global_id.expect("ScanText must have a stable element id");
            let (mouse_down, last_hover) = window.with_element_state(
                global_id,
                |retained: Option<ScanTextState>, _| {
                    let state = retained.unwrap_or_default();
                    (
                        (state.mouse_down.clone(), state.last_hover.clone()),
                        state,
                    )
                },
            );

            if let Some(on_click) = on_click {
                let hitbox_down = hitbox.clone();
                let layout_down = layout.clone();
                let down_cell = mouse_down.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox_down.is_hovered(window)
                    {
                        if let Ok(ix) = layout_down.index_for_position(event.position) {
                            down_cell.set(Some((event.position, ix)));
                        } else {
                            down_cell.set(None);
                        }
                    }
                });

                let hitbox_up = hitbox.clone();
                let layout_up = layout.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let Some((down_pos, down_ix)) = mouse_down.take() else {
                        return;
                    };
                    if !hitbox_up.is_hovered(window) {
                        return;
                    }
                    if (event.position.x - down_pos.x).abs() > px(4.0)
                        || (event.position.y - down_pos.y).abs() > px(4.0)
                    {
                        return;
                    }
                    if let Ok(up_ix) = layout_up.index_for_position(event.position) {
                        if let Some(range_idx) = clickable_ranges
                            .iter()
                            .position(|r| r.contains(&down_ix) && r.contains(&up_ix))
                        {
                            on_click(range_idx, window, cx);
                        }
                    }
                });
            }

            if let Some(on_hover_scan) = on_hover_scan {
                let hitbox_move = hitbox.clone();
                let layout_move = layout.clone();
                let last_hover_move = last_hover.clone();
                let span_id = self.id.clone();
                let text = self.text.clone();
                let cb_move = on_hover_scan.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if hitbox_move.is_hovered(window) {
                        match layout_move.index_for_position(event.position) {
                            Ok(ix) if ix < text.len() => {
                                let button_down = event.pressed_button.is_some();
                                let key = (ix, event.modifiers, button_down);
                                if last_hover_move.get() != Some(key) {
                                    last_hover_move.set(Some(key));
                                    let char_pos = layout_move
                                        .position_for_index(ix)
                                        .unwrap_or(event.position);
                                    let line_h = layout_move.line_height();
                                    let window_anchor = PopupAnchor {
                                        x: f32::from(event.position.x),
                                        top_y: f32::from(char_pos.y),
                                        bottom_y: f32::from(char_pos.y + line_h),
                                    };
                                    let origin = window.window_bounds().get_bounds().origin;
                                    let screen_anchor = PopupAnchor {
                                        x: f32::from(origin.x) + window_anchor.x,
                                        top_y: f32::from(origin.y) + window_anchor.top_y,
                                        bottom_y: f32::from(origin.y) + window_anchor.bottom_y,
                                    };
                                    cb_move(
                                        Some(ScanHoverHit {
                                            span_id: span_id.clone(),
                                            text: text.clone(),
                                            byte_offset: ix,
                                            window_anchor,
                                            screen_anchor,
                                            modifiers: event.modifiers,
                                            mouse_button_down: button_down,
                                        }),
                                        window,
                                        cx,
                                    );
                                }
                            }
                            _ => {
                                if last_hover_move.take().is_some() {
                                    cb_move(None, window, cx);
                                }
                            }
                        }
                    } else if last_hover_move.take().is_some() {
                        cb_move(None, window, cx);
                    }
                });

                window.on_mouse_event(move |_event: &MouseExitEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if last_hover.take().is_some() {
                        on_hover_scan(None, window, cx);
                    }
                });
            }
        }

        self.styled_text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    use super::{clamp_to_char_bounds, selection_quad_bounds};

    #[test]
    fn clamp_to_char_bounds_handles_utf8_and_invalid_ranges() {
        let s = "食べる!";
        assert_eq!(clamp_to_char_bounds(s, 0..3), Some(0..3));
        assert_eq!(clamp_to_char_bounds(s, 1..5), Some(0..6));
        assert_eq!(clamp_to_char_bounds(s, 9..100), Some(9..10));
        assert_eq!(clamp_to_char_bounds(s, 5..5), None);
        assert_eq!(clamp_to_char_bounds(s, 10..12), None);
        assert_eq!(clamp_to_char_bounds("", 0..1), None);
    }

    #[test]
    fn selection_quad_bounds_single_two_and_three_plus_lines() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(100.)));

        // Single line
        assert_eq!(
            selection_quad_bounds(point(px(20.), px(20.)), point(px(60.), px(20.)), bounds, px(20.)),
            vec![Bounds::from_corners(
                point(px(20.), px(20.)),
                point(px(60.), px(40.)),
            )]
        );

        // Two lines (no middle full-width quad)
        assert_eq!(
            selection_quad_bounds(point(px(30.), px(20.)), point(px(50.), px(40.)), bounds, px(20.)),
            vec![
                Bounds::from_corners(point(px(30.), px(20.)), point(px(110.), px(40.))),
                Bounds::from_corners(point(px(10.), px(40.)), point(px(50.), px(60.))),
            ]
        );

        // Three+ lines (includes full-width middle quad)
        assert_eq!(
            selection_quad_bounds(point(px(40.), px(20.)), point(px(30.), px(80.)), bounds, px(20.)),
            vec![
                Bounds::from_corners(point(px(40.), px(20.)), point(px(110.), px(40.))),
                Bounds::from_corners(point(px(10.), px(40.)), point(px(110.), px(80.))),
                Bounds::from_corners(point(px(10.), px(80.)), point(px(30.), px(100.))),
            ]
        );
    }
}
