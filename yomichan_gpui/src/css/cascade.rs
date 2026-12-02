//! Generic CSS selector matching and style cascade onto [`ComputedStyle`].

use gpui_kit::{AlignItems, FlexDirection, FlexWrap, FontStyle, FontWeight, Hsla, JustifyContent, TextAlign};
use rapidhash::HashMapExt as _;

use crate::FastHashMap;

use super::dom::{DomNode, ElementNode};
use super::parser::{
    AttrSelector, Combinator, ComplexSelector, CompoundSelector, CssThemeVars, Declaration,
    PseudoClass, PseudoElement, RelativeSelector, Stylesheet, parse_color, parse_content_value,
    parse_length_px, parse_percent, resolve_vars,
};

/// Context frame for an element within the DOM tree during selector matching.
#[derive(Clone, Copy)]
pub struct AncestorFrame<'a> {
    pub elem: &'a ElementNode,
    pub child_index: usize,
    pub sibling_count: usize,
    pub siblings: &'a [DomNode],
    pub is_open: bool,
    pub inherited_lang: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssDisplay {
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    ListItem,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssLength {
    Px(f32),
    Percent(f32),
    Auto,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListStyleType {
    None,
    Decimal,
    Disc,
    UpperRoman,
    Custom(String),
}

/// Resolved CSS properties for a DOM element or pseudo-element.
#[derive(Clone, Debug)]
pub struct ComputedStyle {
    pub display: CssDisplay,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub flex_basis: Option<CssLength>,
    pub justify_content: Option<JustifyContent>,
    pub align_items: Option<AlignItems>,
    pub row_gap: f32,
    pub column_gap: f32,
    /// Top, Right, Bottom, Left in px.
    pub padding: [f32; 4],
    /// Top, Right, Bottom, Left in px.
    pub margin: [f32; 4],
    /// Top, Right, Bottom, Left in px.
    pub border_widths: [f32; 4],
    /// Whether each side has a non-`none` border-style.
    pub border_visible: [bool; 4],
    pub border_color: Option<Hsla>,
    /// TopLeft, TopRight, BottomRight, BottomLeft in px.
    pub border_radius: [f32; 4],
    pub background: Option<Hsla>,
    pub color: Hsla,
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub line_height: Option<f32>,
    pub text_align: Option<TextAlign>,
    pub underline: bool,
    pub line_through: bool,
    pub width: Option<CssLength>,
    pub min_height: Option<f32>,
    pub list_style_type: ListStyleType,
    pub content: Option<String>,
    pub counter_reset: Option<(String, i32)>,
    pub counter_increment: Option<(String, i32)>,
}

impl ComputedStyle {
    /// Creates root initial style from theme defaults.
    pub fn root(theme: &CssThemeVars) -> Self {
        Self {
            display: CssDisplay::Block,
            flex_direction: FlexDirection::Column,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: None,
            flex_shrink: None,
            flex_basis: None,
            justify_content: None,
            align_items: None,
            row_gap: 0.0,
            column_gap: 0.0,
            padding: [0.0; 4],
            margin: [0.0; 4],
            border_widths: [0.0; 4],
            border_visible: [false; 4],
            border_color: None,
            border_radius: [0.0; 4],
            background: None,
            color: theme.foreground,
            font_size: theme.root_font_size,
            font_weight: FontWeight::NORMAL,
            font_style: FontStyle::Normal,
            line_height: None,
            text_align: None,
            underline: false,
            line_through: false,
            width: None,
            min_height: None,
            list_style_type: ListStyleType::Disc,
            content: None,
            counter_reset: None,
            counter_increment: None,
        }
    }

    fn inherited_for_element(tag: &str, parent: &ComputedStyle, theme: &CssThemeVars) -> Self {
        let mut s = Self {
            display: ua_default_display(tag),
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: None,
            flex_shrink: None,
            flex_basis: None,
            justify_content: None,
            align_items: None,
            row_gap: 0.0,
            column_gap: 0.0,
            padding: [0.0; 4],
            margin: [0.0; 4],
            border_widths: [0.0; 4],
            border_visible: [false; 4],
            border_color: None,
            border_radius: [0.0; 4],
            background: None,
            color: parent.color,
            font_size: parent.font_size,
            font_weight: parent.font_weight,
            font_style: parent.font_style,
            line_height: parent.line_height,
            text_align: parent.text_align,
            underline: parent.underline,
            line_through: parent.line_through,
            width: None,
            min_height: None,
            list_style_type: match tag {
                "ol" => ListStyleType::Decimal,
                "ul" => ListStyleType::Disc,
                _ => parent.list_style_type.clone(),
            },
            content: None,
            counter_reset: None,
            counter_increment: None,
        };

        match tag {
            "b" | "strong" | "th" => s.font_weight = FontWeight::BOLD,
            "i" | "em" => s.font_style = FontStyle::Italic,
            "u" => s.underline = true,
            "s" | "del" => s.line_through = true,
            "a" => {
                s.color = theme.link;
                s.underline = true;
            }
            "small" => s.font_size = parent.font_size * 0.85,
            "h1" => {
                s.font_size = parent.font_size * 1.4;
                s.font_weight = FontWeight::BOLD;
            }
            "h2" => {
                s.font_size = parent.font_size * 1.25;
                s.font_weight = FontWeight::BOLD;
            }
            "h3" | "h4" | "h5" | "h6" => {
                s.font_size = parent.font_size * 1.1;
                s.font_weight = FontWeight::BOLD;
            }
            "blockquote" => {
                s.padding = [2.0, 0.0, 2.0, 10.0];
                s.border_widths = [0.0, 0.0, 0.0, 2.0];
                s.border_visible = [false, false, false, true];
                s.border_color = Some(theme.border);
            }
            _ => {}
        }

        s
    }

    /// Returns `true` if this element has visual box styling (background, visible border,
    /// padding, margin, or `inline-block` display) that requires rendering as a GPUI box.
    pub fn has_box_decoration(&self) -> bool {
        if self.background.is_some() || self.display == CssDisplay::InlineBlock {
            return true;
        }
        let has_border = self
            .border_widths
            .iter()
            .zip(self.border_visible.iter())
            .any(|(&w, &vis)| vis && w > 0.0);
        if has_border {
            return true;
        }
        self.padding.iter().any(|&p| p > 0.0) || self.margin.iter().any(|&m| m != 0.0)
    }

    /// Returns resolved `[top, right, bottom, left]` border widths (0 for sides with `border-style: none`).
    pub fn effective_border_widths(&self) -> [f32; 4] {
        [
            if self.border_visible[0] { self.border_widths[0] } else { 0.0 },
            if self.border_visible[1] { self.border_widths[1] } else { 0.0 },
            if self.border_visible[2] { self.border_widths[2] } else { 0.0 },
            if self.border_visible[3] { self.border_widths[3] } else { 0.0 },
        ]
    }
}

fn ua_default_display(tag: &str) -> CssDisplay {
    match tag {
        "span" | "a" | "b" | "strong" | "i" | "em" | "u" | "s" | "del" | "code" | "ruby"
        | "rt" | "rp" | "mark" | "small" | "sup" | "sub" | "br" | "img" | "wbr" => {
            CssDisplay::Inline
        }
        "li" => CssDisplay::ListItem,
        _ => CssDisplay::Block,
    }
}

fn collect_matched_rules<'a>(
    chain: &[AncestorFrame<'_>],
    target: &AncestorFrame<'_>,
    stylesheet: &'a Stylesheet,
    pseudo: Option<PseudoElement>,
) -> Vec<(bool, (u16, u16, u16), usize, &'a Declaration)> {
    let bucket = stylesheet.bucket(pseudo);
    if bucket.is_empty() {
        return Vec::new();
    }

    let mut rule_specs: Vec<(usize, (u16, u16, u16))> = Vec::new();
    bucket.for_each_candidate(
        &target.elem.tag,
        target.elem.attr("class"),
        &target.elem.attrs,
        target.is_open,
        |rule_idx, sel_idx| {
            let rule = &stylesheet.rules[rule_idx];
            let sel = &rule.selectors[sel_idx];
            if matches_complex_selector(sel, chain) {
                if let Some((_, best)) = rule_specs.iter_mut().find(|(idx, _)| *idx == rule_idx) {
                    if sel.specificity > *best {
                        *best = sel.specificity;
                    }
                } else {
                    rule_specs.push((rule_idx, sel.specificity));
                }
            }
        },
    );

    let mut matched = Vec::new();
    for (rule_idx, spec) in rule_specs {
        let rule = &stylesheet.rules[rule_idx];
        for decl in &rule.declarations {
            matched.push((decl.important, spec, rule.source_order, decl));
        }
    }
    matched
}

/// Computes the cascaded [`ComputedStyle`] for the element at `chain.last()`.
pub fn compute_element_style(
    chain: &[AncestorFrame<'_>],
    parent_style: &ComputedStyle,
    stylesheet: &Stylesheet,
    theme: &CssThemeVars,
) -> ComputedStyle {
    let Some(target) = chain.last() else {
        return parent_style.clone();
    };

    let mut style = ComputedStyle::inherited_for_element(&target.elem.tag, parent_style, theme);
    let mut matched = collect_matched_rules(chain, target, stylesheet, None);

    let inline_order = stylesheet.rules.len();
    for decl in &target.elem.inline_decls {
        matched.push((decl.important, (u16::MAX, 0, 0), inline_order, decl));
    }

    matched.sort_by_key(|(imp, spec, order, _)| (*imp, *spec, *order));

    // Pass 1: resolve font-size so `em` units in pass 2 use this element's own font-size.
    for (_, _, _, decl) in &matched {
        if decl.property == "font-size" {
            apply_font_size(&decl.value, parent_style.font_size, &mut style, theme);
        }
    }

    // Pass 2: apply all non-font-size declarations.
    let dummy_counters = FastHashMap::new();
    for (_, _, _, decl) in &matched {
        if decl.property != "font-size" {
            apply_declaration(decl, &mut style, theme, &dummy_counters);
        }
    }

    style
}

/// Computes the cascaded style for a pseudo-element (`::before`, `::after`, `::marker`) on
/// `chain.last()`, returning `None` if no matching rule exists for that pseudo-element.
pub fn compute_pseudo_style(
    chain: &[AncestorFrame<'_>],
    element_style: &ComputedStyle,
    pseudo: PseudoElement,
    stylesheet: &Stylesheet,
    theme: &CssThemeVars,
    counters: &FastHashMap<String, i32>,
) -> Option<ComputedStyle> {
    if stylesheet.bucket(Some(pseudo)).is_empty() {
        return None;
    }
    let target = chain.last()?;
    let mut matched = collect_matched_rules(chain, target, stylesheet, Some(pseudo));
    if matched.is_empty() {
        return None;
    }

    matched.sort_by_key(|(imp, spec, order, _)| (*imp, *spec, *order));

    let mut style = ComputedStyle::inherited_for_element("span", element_style, theme);
    for (_, _, _, decl) in &matched {
        if decl.property == "font-size" {
            apply_font_size(&decl.value, element_style.font_size, &mut style, theme);
        }
    }
    for (_, _, _, decl) in &matched {
        if decl.property != "font-size" {
            apply_declaration(decl, &mut style, theme, counters);
        }
    }

    Some(style)
}

fn apply_font_size(
    raw_val: &str,
    parent_font_size: f32,
    style: &mut ComputedStyle,
    theme: &CssThemeVars,
) {
    let resolved = resolve_vars(raw_val.trim(), theme);
    let v = resolved.trim();
    if v.eq_ignore_ascii_case("inherit") {
        style.font_size = parent_font_size;
        return;
    }
    if let Some(pct) = parse_percent(v) {
        style.font_size = (parent_font_size * pct).max(0.0);
        return;
    }
    if let Some(px_val) = parse_length_px(v, parent_font_size, theme.root_font_size, theme) {
        style.font_size = px_val.max(0.0);
    }
}

fn apply_declaration(
    decl: &Declaration,
    style: &mut ComputedStyle,
    theme: &CssThemeVars,
    counters: &FastHashMap<String, i32>,
) {
    let prop = decl.property.as_str();
    let val = decl.value.trim();
    let em = if style.font_size > 0.0 {
        style.font_size
    } else {
        theme.root_font_size
    };
    let rem = theme.root_font_size;

    match prop {
        "display" => {
            style.display = match val.to_ascii_lowercase().as_str() {
                "block" => CssDisplay::Block,
                "inline" => CssDisplay::Inline,
                "inline-block" => CssDisplay::InlineBlock,
                "flex" => CssDisplay::Flex,
                "inline-flex" => CssDisplay::InlineFlex,
                "list-item" => CssDisplay::ListItem,
                "none" => CssDisplay::None,
                _ => style.display,
            };
            if matches!(style.display, CssDisplay::Flex | CssDisplay::InlineFlex) {
                style.flex_direction = FlexDirection::Row;
            }
        }
        "flex-direction" => {
            style.flex_direction = match val.to_ascii_lowercase().as_str() {
                "column" => FlexDirection::Column,
                "row-reverse" => FlexDirection::RowReverse,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => FlexDirection::Row,
            };
        }
        "flex-wrap" => {
            style.flex_wrap = match val.to_ascii_lowercase().as_str() {
                "wrap" => FlexWrap::Wrap,
                "wrap-reverse" => FlexWrap::WrapReverse,
                _ => FlexWrap::NoWrap,
            };
        }
        "flex" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            if parts.len() == 1 {
                if let Ok(g) = parts[0].parse::<f32>() {
                    style.flex_grow = Some(g);
                }
            } else if parts.len() >= 3 {
                if let Ok(g) = parts[0].parse::<f32>() {
                    style.flex_grow = Some(g);
                }
                if let Ok(sh) = parts[1].parse::<f32>() {
                    style.flex_shrink = Some(sh);
                }
                style.flex_basis = parse_css_length(parts[2], em, rem, theme);
            }
        }
        "flex-grow" => {
            if let Ok(g) = val.parse::<f32>() {
                style.flex_grow = Some(g);
            }
        }
        "flex-shrink" => {
            if let Ok(sh) = val.parse::<f32>() {
                style.flex_shrink = Some(sh);
            }
        }
        "flex-basis" => {
            style.flex_basis = parse_css_length(val, em, rem, theme);
        }
        "justify-content" => {
            style.justify_content = match val.to_ascii_lowercase().as_str() {
                "flex-start" | "start" => Some(JustifyContent::Start),
                "flex-end" | "end" => Some(JustifyContent::End),
                "center" => Some(JustifyContent::Center),
                "space-between" => Some(JustifyContent::SpaceBetween),
                "space-around" => Some(JustifyContent::SpaceAround),
                "space-evenly" => Some(JustifyContent::SpaceEvenly),
                _ => style.justify_content,
            };
        }
        "align-items" => {
            style.align_items = match val.to_ascii_lowercase().as_str() {
                "flex-start" | "start" => Some(AlignItems::Start),
                "flex-end" | "end" => Some(AlignItems::End),
                "center" => Some(AlignItems::Center),
                "baseline" => Some(AlignItems::Baseline),
                "stretch" => Some(AlignItems::Stretch),
                _ => style.align_items,
            };
        }
        "gap" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            if parts.len() == 1 {
                if let Some(g) = parse_length_px(parts[0], em, rem, theme) {
                    style.row_gap = g;
                    style.column_gap = g;
                }
            } else if parts.len() >= 2 {
                if let Some(rg) = parse_length_px(parts[0], em, rem, theme) {
                    style.row_gap = rg;
                }
                if let Some(cg) = parse_length_px(parts[1], em, rem, theme) {
                    style.column_gap = cg;
                }
            }
        }
        "row-gap" => {
            if let Some(g) = parse_length_px(val, em, rem, theme) {
                style.row_gap = g;
            }
        }
        "column-gap" => {
            if let Some(g) = parse_length_px(val, em, rem, theme) {
                style.column_gap = g;
            }
        }
        "padding" => {
            if let Some(edges) = parse_4_edges(val, em, rem, theme) {
                style.padding = edges;
            }
        }
        "padding-top" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.padding[0] = v;
            }
        }
        "padding-right" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.padding[1] = v;
            }
        }
        "padding-bottom" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.padding[2] = v;
            }
        }
        "padding-left" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.padding[3] = v;
            }
        }
        "margin" => {
            if let Some(edges) = parse_4_edges(val, em, rem, theme) {
                style.margin = edges;
            }
        }
        "margin-top" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.margin[0] = v;
            }
        }
        "margin-right" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.margin[1] = v;
            }
        }
        "margin-bottom" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.margin[2] = v;
            }
        }
        "margin-left" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.margin[3] = v;
            }
        }
        "border" => {
            apply_border_shorthand(val, style, em, rem, theme);
        }
        "border-width" => {
            if let Some(edges) = parse_4_edges(val, em, rem, theme) {
                style.border_widths = edges;
            }
        }
        "border-style" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            let to_vis = |s: &str| !s.eq_ignore_ascii_case("none") && !s.eq_ignore_ascii_case("hidden");
            match parts.len() {
                1 => {
                    let v = to_vis(parts[0]);
                    style.border_visible = [v, v, v, v];
                }
                2 => {
                    let tb = to_vis(parts[0]);
                    let rl = to_vis(parts[1]);
                    style.border_visible = [tb, rl, tb, rl];
                }
                3 => {
                    let t = to_vis(parts[0]);
                    let rl = to_vis(parts[1]);
                    let b = to_vis(parts[2]);
                    style.border_visible = [t, rl, b, rl];
                }
                4 => {
                    style.border_visible = [
                        to_vis(parts[0]),
                        to_vis(parts[1]),
                        to_vis(parts[2]),
                        to_vis(parts[3]),
                    ];
                }
                _ => {}
            }
        }
        "border-color" => {
            if let Some(c) = parse_color(val, theme, style.color) {
                style.border_color = Some(c);
            }
        }
        "border-radius" => {
            if let Some(corners) = parse_4_edges(val, em, rem, theme) {
                style.border_radius = corners;
            }
        }
        "background-color" | "background" => {
            if let Some(c) = parse_color(val, theme, style.color) {
                style.background = Some(c);
            }
        }
        "color" => {
            if let Some(c) = parse_color(val, theme, style.color) {
                style.color = c;
            }
        }
        "font-weight" => {
            let lower = val.to_ascii_lowercase();
            style.font_weight = match lower.as_str() {
                "normal" => FontWeight::NORMAL,
                "bold" => FontWeight::BOLD,
                "lighter" => FontWeight::LIGHT,
                "bolder" => FontWeight::SEMIBOLD,
                _ => {
                    if let Ok(num) = lower.parse::<u16>() {
                        if num >= 700 {
                            FontWeight::BOLD
                        } else if num >= 600 {
                            FontWeight::SEMIBOLD
                        } else if num >= 500 {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        }
                    } else {
                        style.font_weight
                    }
                }
            };
        }
        "font-style" => {
            style.font_style = match val.to_ascii_lowercase().as_str() {
                "italic" | "oblique" => FontStyle::Italic,
                "normal" => FontStyle::Normal,
                _ => style.font_style,
            };
        }
        "line-height" => {
            if let Ok(mult) = val.parse::<f32>() {
                style.line_height = Some(mult * em);
            } else if let Some(px_val) = parse_length_px(val, em, rem, theme) {
                style.line_height = Some(px_val);
            }
        }
        "text-align" => {
            style.text_align = match val.to_ascii_lowercase().as_str() {
                "left" | "start" => Some(TextAlign::Left),
                "right" | "end" => Some(TextAlign::Right),
                "center" => Some(TextAlign::Center),
                _ => style.text_align,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            let lower = val.to_ascii_lowercase();
            if lower == "none" {
                style.underline = false;
                style.line_through = false;
            } else {
                if lower.contains("underline") {
                    style.underline = true;
                }
                if lower.contains("line-through") {
                    style.line_through = true;
                }
            }
        }
        "width" => {
            style.width = parse_css_length(val, em, rem, theme);
        }
        "min-height" => {
            if let Some(v) = parse_length_px(val, em, rem, theme) {
                style.min_height = Some(v);
            }
        }
        "list-style" | "list-style-type" => {
            let trimmed = val.trim();
            if let Some(custom) = super::parser::parse_css_string(trimmed) {
                style.list_style_type = ListStyleType::Custom(custom);
            } else {
                let first_tok = trimmed.split_whitespace().next().unwrap_or("");
                match first_tok.to_ascii_lowercase().as_str() {
                    "none" => style.list_style_type = ListStyleType::None,
                    "decimal" => style.list_style_type = ListStyleType::Decimal,
                    "disc" => style.list_style_type = ListStyleType::Disc,
                    "upper-roman" => style.list_style_type = ListStyleType::UpperRoman,
                    _ => {}
                }
            }
        }
        "content" => {
            style.content = parse_content_value(val, counters);
        }
        "counter-reset" => {
            let mut parts = val.split_whitespace();
            if let Some(name) = parts.next() {
                if !name.eq_ignore_ascii_case("none") {
                    let init = parts.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
                    style.counter_reset = Some((name.to_string(), init));
                }
            }
        }
        "counter-increment" => {
            let mut parts = val.split_whitespace();
            if let Some(name) = parts.next() {
                if !name.eq_ignore_ascii_case("none") {
                    let step = parts.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(1);
                    style.counter_increment = Some((name.to_string(), step));
                }
            }
        }
        _ => {}
    }
}

fn parse_css_length(val: &str, em: f32, rem: f32, theme: &CssThemeVars) -> Option<CssLength> {
    let t = val.trim();
    if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("max-content") {
        return Some(CssLength::Auto);
    }
    if let Some(pct) = parse_percent(t) {
        return Some(CssLength::Percent(pct));
    }
    parse_length_px(t, em, rem, theme).map(CssLength::Px)
}

fn parse_4_edges(val: &str, em: f32, rem: f32, theme: &CssThemeVars) -> Option<[f32; 4]> {
    let parts = split_css_tokens(val);
    let mut vals = Vec::with_capacity(parts.len());
    for part in parts {
        vals.push(parse_length_px(&part, em, rem, theme)?);
    }
    match vals.len() {
        1 => Some([vals[0], vals[0], vals[0], vals[0]]),
        2 => Some([vals[0], vals[1], vals[0], vals[1]]),
        3 => Some([vals[0], vals[1], vals[2], vals[1]]),
        4 => Some([vals[0], vals[1], vals[2], vals[3]]),
        _ => None,
    }
}

fn apply_border_shorthand(
    val: &str,
    style: &mut ComputedStyle,
    em: f32,
    rem: f32,
    theme: &CssThemeVars,
) {
    if val.eq_ignore_ascii_case("none") {
        style.border_widths = [0.0; 4];
        style.border_visible = [false; 4];
        return;
    }

    for tok in split_css_tokens(val) {
        let lower = tok.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset"
        ) {
            style.border_visible = [true; 4];
        } else if lower == "none" || lower == "hidden" {
            style.border_visible = [false; 4];
        } else if let Some(w) = parse_length_px(&tok, em, rem, theme) {
            style.border_widths = [w; 4];
            if w > 0.0 && style.border_visible == [false; 4] {
                style.border_visible = [true; 4];
            }
        } else if let Some(c) = parse_color(&tok, theme, style.color) {
            style.border_color = Some(c);
        }
    }
}

fn split_css_tokens(val: &str) -> Vec<String> {
    let mut toks = Vec::new();
    let bytes = val.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut paren = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if b == b'"' || b == b'\'' {
                quote = Some(b);
                i += 1;
                continue;
            }
            if b == b'(' {
                paren += 1;
            } else if b == b')' && paren > 0 {
                paren -= 1;
            } else if b.is_ascii_whitespace() && paren == 0 {
                break;
            }
            i += 1;
        }
        toks.push(val[start..i].to_string());
    }
    toks
}

/// Evaluates whether a [`ComplexSelector`] matches the element at `chain.last()`.
pub fn matches_complex_selector(sel: &ComplexSelector, chain: &[AncestorFrame<'_>]) -> bool {
    if chain.is_empty() || sel.parts.is_empty() {
        return false;
    }

    let last_part_idx = sel.parts.len() - 1;
    let target_idx = chain.len() - 1;
    matches_part_recursive(sel, last_part_idx, chain, target_idx)
}

fn matches_part_recursive(
    sel: &ComplexSelector,
    part_idx: usize,
    chain: &[AncestorFrame<'_>],
    frame_idx: usize,
) -> bool {
    if !matches_compound(&sel.parts[part_idx].0, &chain[frame_idx], chain) {
        return false;
    }
    if part_idx == 0 {
        return true;
    }

    let prev_part = part_idx - 1;
    let comb = sel.parts[prev_part].1.unwrap_or(Combinator::Descendant);
    match comb {
        Combinator::Child => {
            if frame_idx == 0 {
                return false;
            }
            matches_part_recursive(sel, prev_part, chain, frame_idx - 1)
        }
        Combinator::Descendant => {
            for anc in (0..frame_idx).rev() {
                if matches_part_recursive(sel, prev_part, chain, anc) {
                    return true;
                }
            }
            false
        }
        Combinator::AdjacentSibling => {
            let cur = &chain[frame_idx];
            let Some(prev_sib_idx) = prev_element_sibling_idx(cur.siblings, cur.child_index) else {
                return false;
            };
            let Some(DomNode::Element(sib_elem)) = cur.siblings.get(prev_sib_idx) else {
                return false;
            };
            let mut next_chain = chain[..=frame_idx].to_vec();
            next_chain[frame_idx] = AncestorFrame {
                elem: sib_elem,
                child_index: prev_sib_idx,
                sibling_count: cur.sibling_count,
                siblings: cur.siblings,
                is_open: sib_elem.has_attr("open"),
                inherited_lang: cur.inherited_lang,
            };
            matches_part_recursive(sel, prev_part, &next_chain, frame_idx)
        }
        Combinator::GeneralSibling => {
            let cur = &chain[frame_idx];
            let mut scan = cur.child_index;
            while let Some(prev_sib_idx) = prev_element_sibling_idx(cur.siblings, scan) {
                if let Some(DomNode::Element(sib_elem)) = cur.siblings.get(prev_sib_idx) {
                    let mut next_chain = chain[..=frame_idx].to_vec();
                    next_chain[frame_idx] = AncestorFrame {
                        elem: sib_elem,
                        child_index: prev_sib_idx,
                        sibling_count: cur.sibling_count,
                        siblings: cur.siblings,
                        is_open: sib_elem.has_attr("open"),
                        inherited_lang: cur.inherited_lang,
                    };
                    if matches_part_recursive(sel, prev_part, &next_chain, frame_idx) {
                        return true;
                    }
                }
                scan = prev_sib_idx;
            }
            false
        }
    }
}

fn prev_element_sibling_idx(siblings: &[DomNode], before: usize) -> Option<usize> {
    (0..before)
        .rev()
        .find(|&idx| matches!(siblings.get(idx), Some(DomNode::Element(_))))
}

fn matches_compound(
    comp: &CompoundSelector,
    frame: &AncestorFrame<'_>,
    chain: &[AncestorFrame<'_>],
) -> bool {
    if let Some(tag) = &comp.tag {
        if frame.elem.tag != *tag {
            return false;
        }
    }
    if let Some(id) = &comp.id {
        if frame.elem.attr("id") != Some(id.as_str()) {
            return false;
        }
    }
    for cls in &comp.classes {
        if !frame.elem.classes().any(|c| c == cls) {
            return false;
        }
    }
    for attr in &comp.attrs {
        if !matches_attr(attr, frame) {
            return false;
        }
    }
    for pseudo in &comp.pseudos {
        if !matches_pseudo(pseudo, frame, chain) {
            return false;
        }
    }
    true
}

fn matches_attr(attr: &AttrSelector, frame: &AncestorFrame<'_>) -> bool {
    let elem = frame.elem;
    let effective_open = elem.tag == "details" && frame.is_open;

    let get_attr = |name: &str| -> Option<&str> {
        if elem.tag == "details" && name == "open" {
            if effective_open {
                Some("")
            } else {
                None
            }
        } else {
            elem.attr(name)
        }
    };

    match attr {
        AttrSelector::Exists(name) => get_attr(name).is_some(),
        AttrSelector::Exact(name, val) => get_attr(name) == Some(val.as_str()),
        AttrSelector::Prefix(name, val) => get_attr(name).is_some_and(|v| v.starts_with(val)),
        AttrSelector::Suffix(name, val) => get_attr(name).is_some_and(|v| v.ends_with(val)),
        AttrSelector::Contains(name, val) => get_attr(name).is_some_and(|v| v.contains(val)),
    }
}

fn matches_pseudo(
    pseudo: &PseudoClass,
    frame: &AncestorFrame<'_>,
    chain: &[AncestorFrame<'_>],
) -> bool {
    match pseudo {
        PseudoClass::Hover | PseudoClass::Unknown => false,
        PseudoClass::FirstChild => element_index_in_siblings(frame.siblings, frame.child_index) == 1,
        PseudoClass::LastChild => {
            let total = element_count_in_siblings(frame.siblings);
            total > 0 && element_index_in_siblings(frame.siblings, frame.child_index) == total
        }
        PseudoClass::NthChild(n) => {
            *n > 0 && element_index_in_siblings(frame.siblings, frame.child_index) == *n
        }
        PseudoClass::Lang(expected) => {
            let effective_lang = frame.elem.lang().or(frame.inherited_lang);
            effective_lang.is_some_and(|actual| {
                let actual_lower = actual.to_ascii_lowercase();
                actual_lower == *expected || actual_lower.starts_with(&format!("{expected}-"))
            })
        }
        PseudoClass::Not(inner) => !matches_compound(inner, frame, chain),
        PseudoClass::Is(list) => list.iter().any(|sel| matches_complex_selector(sel, chain)),
        PseudoClass::Has(rel_list) => {
            rel_list.iter().any(|rel| matches_has(rel, frame, chain))
        }
    }
}

fn matches_has(
    rel: &RelativeSelector,
    frame: &AncestorFrame<'_>,
    chain: &[AncestorFrame<'_>],
) -> bool {
    let children = &frame.elem.children;
    let sib_count = element_count_in_siblings(children);
    let next_lang = frame.elem.lang().or(frame.inherited_lang);

    match rel.combinator {
        Combinator::Child => {
            for (idx, child) in children.iter().enumerate() {
                if let DomNode::Element(el) = child {
                    let mut child_chain = chain.to_vec();
                    child_chain.push(AncestorFrame {
                        elem: el,
                        child_index: idx,
                        sibling_count: sib_count,
                        siblings: children,
                        is_open: el.has_attr("open"),
                        inherited_lang: next_lang,
                    });
                    if matches_complex_selector(&rel.selector, &child_chain) {
                        return true;
                    }
                }
            }
            false
        }
        Combinator::Descendant => {
            fn walk(
                nodes: &[DomNode],
                sib_count: usize,
                lang: Option<&str>,
                chain: &[AncestorFrame<'_>],
                target: &ComplexSelector,
            ) -> bool {
                for (idx, child) in nodes.iter().enumerate() {
                    if let DomNode::Element(el) = child {
                        let mut child_chain = chain.to_vec();
                        child_chain.push(AncestorFrame {
                            elem: el,
                            child_index: idx,
                            sibling_count: sib_count,
                            siblings: nodes,
                            is_open: el.has_attr("open"),
                            inherited_lang: lang,
                        });
                        if matches_complex_selector(target, &child_chain) {
                            return true;
                        }
                        let sub_count = element_count_in_siblings(&el.children);
                        let sub_lang = el.lang().or(lang);
                        if walk(&el.children, sub_count, sub_lang, &child_chain, target) {
                            return true;
                        }
                    }
                }
                false
            }
            walk(children, sib_count, next_lang, chain, &rel.selector)
        }
        Combinator::AdjacentSibling | Combinator::GeneralSibling => false,
    }
}

fn element_index_in_siblings(siblings: &[DomNode], target_child_index: usize) -> usize {
    let mut count = 0usize;
    for (idx, node) in siblings.iter().enumerate() {
        if matches!(node, DomNode::Element(_)) {
            count += 1;
        }
        if idx == target_child_index {
            return count;
        }
    }
    0
}

fn element_count_in_siblings(siblings: &[DomNode]) -> usize {
    siblings
        .iter()
        .filter(|n| matches!(n, DomNode::Element(_)))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::dom::parse_html;
    use crate::css::parser::parse_stylesheet;

    const WTY_CSS: &str = r#"
div[data-sc-content="tags"] { display: inline; }
div[data-sc-content="tags"]:has(> span:nth-child(4)) { display: block; margin-bottom: 0.15em; }
div[data-sc-content="tags"] span {
    background-color: rgba(128, 128, 128, 0.2);
    border: 1px solid rgba(128, 128, 128, 0.45);
    border-radius: 1em;
    font-size: 0.8em;
    color: var(--text-color-light3, #777);
    padding: 0.1em 0.55em;
    margin-right: 0.4em;
}
div[data-sc-content="backlink"] { font-size: 0.7em; text-align: right; }
div[data-sc-content="preamble"] { display: flex; flex-wrap: wrap; gap: 0 0.75em; }
div[data-sc-content="preamble"] > details[open] { flex: 1 1 100%; }
details[data-sc-content="details-entry-examples"] { display: inline; }
details[data-sc-content="details-entry-examples"] > summary { display: inline; font-size: 0; }
details[data-sc-content="details-entry-examples"] > summary::before { content: "▸"; font-size: 0.85rem; }
details[data-sc-content="details-entry-examples"][open] > summary::before { content: "▾"; }
"#;

    #[test]
    fn resolves_wty_es_en_styles_accurately() {
        let sheet = parse_stylesheet(WTY_CSS);
        let theme = CssThemeVars::default();
        let root_style = ComputedStyle::root(&theme);

        // 1. Preamble flex + open details flex 1 1 100%
        let html = r#"<div data-sc-content="preamble"><details data-sc-content="details-entry-Grammar"><summary>Grammar</summary><div>g</div></details><details data-sc-content="details-entry-Etymology"><summary>Etymology</summary><div>e</div></details></div>"#;
        let dom = parse_html(html);
        let DomNode::Element(preamble) = &dom[0] else { panic!() };
        let preamble_chain = vec![AncestorFrame {
            elem: preamble,
            child_index: 0,
            sibling_count: 1,
            siblings: &dom,
            is_open: false,
            inherited_lang: None,
        }];
        let preamble_style = compute_element_style(&preamble_chain, &root_style, &sheet, &theme);
        assert_eq!(preamble_style.display, CssDisplay::Flex);
        assert_eq!(preamble_style.flex_wrap, FlexWrap::Wrap);
        assert!(preamble_style.column_gap > 5.0);

        let DomNode::Element(grammar_details) = &preamble.children[0] else { panic!() };
        let closed_chain = vec![
            preamble_chain[0],
            AncestorFrame {
                elem: grammar_details,
                child_index: 0,
                sibling_count: 2,
                siblings: &preamble.children,
                is_open: false,
                inherited_lang: None,
            },
        ];
        let closed_style = compute_element_style(&closed_chain, &preamble_style, &sheet, &theme);
        assert_eq!(closed_style.flex_basis, None);

        let mut open_chain = closed_chain.clone();
        open_chain[1].is_open = true;
        let open_style = compute_element_style(&open_chain, &preamble_style, &sheet, &theme);
        assert_eq!(open_style.flex_grow, Some(1.0));
        assert_eq!(open_style.flex_basis, Some(CssLength::Percent(1.0)));

        // 2. Tags: inline for <=3 spans, block for 4+ spans, and span pill decoration
        let tags_2_dom = parse_html(r#"<div data-sc-content="tags"><span>vr</span><span>es</span></div>"#);
        let DomNode::Element(tags_2) = &tags_2_dom[0] else { panic!() };
        let tags_2_chain = vec![AncestorFrame {
            elem: tags_2,
            child_index: 0,
            sibling_count: 1,
            siblings: &tags_2_dom,
            is_open: false,
            inherited_lang: None,
        }];
        let tags_2_style = compute_element_style(&tags_2_chain, &root_style, &sheet, &theme);
        assert_eq!(tags_2_style.display, CssDisplay::Inline);

        let tags_4_dom = parse_html(r#"<div data-sc-content="tags"><span>a</span><span>b</span><span>c</span><span>d</span></div>"#);
        let DomNode::Element(tags_4) = &tags_4_dom[0] else { panic!() };
        let tags_4_chain = vec![AncestorFrame {
            elem: tags_4,
            child_index: 0,
            sibling_count: 1,
            siblings: &tags_4_dom,
            is_open: false,
            inherited_lang: None,
        }];
        let tags_4_style = compute_element_style(&tags_4_chain, &root_style, &sheet, &theme);
        assert_eq!(tags_4_style.display, CssDisplay::Block);

        let DomNode::Element(vr_span) = &tags_2.children[0] else { panic!() };
        let span_chain = vec![
            tags_2_chain[0],
            AncestorFrame {
                elem: vr_span,
                child_index: 0,
                sibling_count: 2,
                siblings: &tags_2.children,
                is_open: false,
                inherited_lang: None,
            },
        ];
        let span_style = compute_element_style(&span_chain, &tags_2_style, &sheet, &theme);
        assert!(span_style.has_box_decoration());
        assert!(span_style.background.is_some());
        assert!(span_style.border_widths[0] > 0.0);
        assert!(span_style.padding[1] > 0.0);
        assert!(span_style.border_radius[0] > 0.0);

        // 3. Backlink: right-aligned and smaller font
        let backlink_dom = parse_html(r#"<div data-sc-content="backlink"><a href="https://example.com">Wiktionary</a></div>"#);
        let DomNode::Element(backlink) = &backlink_dom[0] else { panic!() };
        let backlink_chain = vec![AncestorFrame {
            elem: backlink,
            child_index: 0,
            sibling_count: 1,
            siblings: &backlink_dom,
            is_open: false,
            inherited_lang: None,
        }];
        let backlink_style = compute_element_style(&backlink_chain, &root_style, &sheet, &theme);
        assert_eq!(backlink_style.text_align, Some(TextAlign::Right));
        assert!(backlink_style.font_size < 14.0);

        // 4. Examples pseudo-element closed vs open
        let ex_dom = parse_html(r#"<details data-sc-content="details-entry-examples"><summary>1 example</summary></details>"#);
        let DomNode::Element(ex_det) = &ex_dom[0] else { panic!() };
        let DomNode::Element(ex_sum) = &ex_det.children[0] else { panic!() };
        let ex_closed_chain = vec![
            AncestorFrame {
                elem: ex_det,
                child_index: 0,
                sibling_count: 1,
                siblings: &ex_dom,
                is_open: false,
                inherited_lang: None,
            },
            AncestorFrame {
                elem: ex_sum,
                child_index: 0,
                sibling_count: 1,
                siblings: &ex_det.children,
                is_open: false,
                inherited_lang: None,
            },
        ];
        let sum_style = compute_element_style(&ex_closed_chain, &root_style, &sheet, &theme);
        assert_eq!(sum_style.font_size, 0.0);
        let counters = FastHashMap::new();
        let before_closed = compute_pseudo_style(
            &ex_closed_chain,
            &sum_style,
            PseudoElement::Before,
            &sheet,
            &theme,
            &counters,
        )
        .unwrap();
        assert_eq!(before_closed.content.as_deref(), Some("▸"));

        let mut ex_open_chain = ex_closed_chain;
        ex_open_chain[0].is_open = true;
        let before_open = compute_pseudo_style(
            &ex_open_chain,
            &sum_style,
            PseudoElement::Before,
            &sheet,
            &theme,
            &counters,
        )
        .unwrap();
        assert_eq!(before_open.content.as_deref(), Some("▾"));
    }

    #[test]
    fn indexed_buckets_handle_classes_attrs_open_universal_and_multi_selectors() {
        let css = r#"
            .badge, div.badge { padding: 4px; margin: 2px; }
            [data-sc-content="note"] { font-style: italic; }
            [open] { display: flex; }
            * { text-decoration: underline; }
            :not(.muted) { font-weight: bold; }
            :is(span.hi, p.hi) { line-height: 20px; }
            .badge::after { content: "!"; }
        "#;
        let sheet = parse_stylesheet(css);
        let theme = CssThemeVars::default();
        let root_style = ComputedStyle::root(&theme);
        let counters = FastHashMap::new();

        // Multi-selector + class + universal + :not + ::after
        let dom = parse_html(r#"<div class="badge" data-sc-content="note" style="padding: 8px;">hi</div>"#);
        let DomNode::Element(el) = &dom[0] else { panic!() };
        assert!(!el.inline_decls.is_empty());
        let chain = vec![AncestorFrame {
            elem: el,
            child_index: 0,
            sibling_count: 1,
            siblings: &dom,
            is_open: false,
            inherited_lang: None,
        }];
        let style = compute_element_style(&chain, &root_style, &sheet, &theme);
        // Inline padding: 8px overrides rule padding: 4px.
        assert_eq!(style.padding, [8.0; 4]);
        assert_eq!(style.margin, [2.0; 4]);
        assert_eq!(style.font_style, FontStyle::Italic);
        assert!(style.underline);
        assert_eq!(style.font_weight, FontWeight::BOLD);

        let after = compute_pseudo_style(&chain, &style, PseudoElement::After, &sheet, &theme, &counters)
            .expect("after pseudo should match");
        assert_eq!(after.content.as_deref(), Some("!"));
        assert!(compute_pseudo_style(&chain, &style, PseudoElement::Marker, &sheet, &theme, &counters).is_none());

        // [open] attribute selector without tag when frame.is_open == true
        let det_dom = parse_html(r#"<details class="muted"><summary>s</summary></details>"#);
        let DomNode::Element(det) = &det_dom[0] else { panic!() };
        let det_chain = vec![AncestorFrame {
            elem: det,
            child_index: 0,
            sibling_count: 1,
            siblings: &det_dom,
            is_open: true,
            inherited_lang: None,
        }];
        let det_style = compute_element_style(&det_chain, &root_style, &sheet, &theme);
        assert_eq!(det_style.display, CssDisplay::Flex);
        assert_eq!(det_style.font_weight, FontWeight::NORMAL);

        // :is(...) universal bucket
        let span_dom = parse_html(r#"<span class="hi">x</span>"#);
        let DomNode::Element(sp) = &span_dom[0] else { panic!() };
        let span_chain = vec![AncestorFrame {
            elem: sp,
            child_index: 0,
            sibling_count: 1,
            siblings: &span_dom,
            is_open: false,
            inherited_lang: None,
        }];
        let span_style = compute_element_style(&span_chain, &root_style, &sheet, &theme);
        assert_eq!(span_style.line_height, Some(20.0));
    }
}
