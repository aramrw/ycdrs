use std::ops::Range;

use gpui_kit::{
    App, ElementId, HighlightStyle, Hsla, InteractiveText, IntoElement, MouseMoveEvent,
    RenderOnce, SharedString, StyledText, UnderlineStyle, Window, px,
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

/// Cross-platform hoverable & clickable text built on GPUI's `InteractiveText`
/// and GPU-shaped `TextLayout` hit-testing.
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
    clickable_ranges: Vec<Range<usize>>,
    on_hover: Option<HoverCallback>,
    on_click: Option<ClickCallback>,
}

impl HoverText {
    /// Creates a new `HoverText` element.
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            highlight_range: None,
            selection_range: None,
            highlight_color: gpui_kit::rgba(0x3b82f644).into(),
            accent_color: gpui_kit::rgb(0x60a5fa).into(),
            clickable_ranges: Vec::new(),
            on_hover: None,
            on_click: None,
        }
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

        let mut interactive = InteractiveText::new(self.id, styled);
        if let Some(on_hover) = self.on_hover {
            interactive = interactive.on_hover(on_hover);
        }
        if let Some(on_click) = self.on_click {
            interactive = interactive.on_click(self.clickable_ranges, on_click);
        }
        interactive
    }
}
