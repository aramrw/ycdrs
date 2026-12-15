//! Generic compiler from DOM + CSS [`Stylesheet`] to native GPUI elements.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use rapidhash::HashMapExt as _;

use crate::{FastHashMap, FastHashSet};

use gpui_kit::{
    AnyElement, App, BorderStyle, Bounds, Corners, DispatchPhase, Edges, Element, ElementId,
    FlexDirection, GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement, InteractiveText, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, Subscription, TextAlign,
    TextLayout, UnderlineStyle, Window,
    assets::IconName,
    base::{
        SelectableText, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun, Theme,
    },
    component::{ActiveTheme, Icon, Sizable, h_flex, v_flex},
    div, px, relative, transparent_black,
};

use crate::glossary::{OnGlossaryLinkClick, OnToggleDetail};
use crate::html::extract_yomitan_query_link;

use super::cascade::{
    AncestorFrame, ComputedStyle, CssDisplay, CssLength, ListStyleType, compute_element_style,
    compute_pseudo_style,
};
use super::dom::{DomNode, ElementNode};
use super::parser::{CssThemeVars, PseudoElement, Stylesheet};

struct RenderCtx<'a> {
    scope: &'a str,
    stylesheet: &'a Stylesheet,
    theme: CssThemeVars,
    expanded_details: &'a FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &'a App,
    counters: FastHashMap<String, i32>,
    next_id: usize,
    doc_order: &'a mut u64,
    selectable: bool,
}

impl<'a> RenderCtx<'a> {
    fn alloc_id(&mut self, prefix: &str) -> ElementId {
        let id = self.next_id;
        self.next_id += 1;
        ElementId::Name(format!("{}-{prefix}-{id}", self.scope).into())
    }

    fn next_doc_order(&mut self) -> u64 {
        let order = *self.doc_order;
        *self.doc_order = self.doc_order.saturating_add(1);
        order
    }
}

enum InlineItem {
    TextSpan {
        text: String,
        highlight: HighlightStyle,
        link_href: Option<String>,
    },
    Box(AnyElement),
    BlockBreak(AnyElement),
}

/// Compiles a parsed HTML DOM tree and optional dictionary [`Stylesheet`] into GPUI elements.
pub fn render_styled_dom(
    scope: &str,
    nodes: &[DomNode],
    stylesheet: &Stylesheet,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    let mut doc_order = 0u64;
    render_styled_dom_with_order(
        scope,
        nodes,
        stylesheet,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        &mut doc_order,
        cx,
    )
}

/// Compiles a parsed HTML DOM tree and optional dictionary [`Stylesheet`] into GPUI elements,
/// assigning monotonic `document_order` values across selectable text spans using `doc_order`.
#[allow(clippy::too_many_arguments)]
pub fn render_styled_dom_with_order(
    scope: &str,
    nodes: &[DomNode],
    stylesheet: &Stylesheet,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let theme = CssThemeVars {
        foreground: t.foreground,
        muted_foreground: t.muted_foreground,
        link: t.link,
        accent: t.accent,
        border: t.border,
        root_font_size: 14.0,
    };

    let root_style = ComputedStyle::root(&theme);
    let mut ctx = RenderCtx {
        scope,
        stylesheet,
        theme,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        cx,
        counters: FastHashMap::new(),
        next_id: 0,
        doc_order,
        selectable: true,
    };

    render_children_sequence(scope, nodes, &[], &root_style, false, None, &mut ctx)
}

fn build_theme_highlight(style: &ComputedStyle) -> HighlightStyle {
    HighlightStyle {
        color: Some(style.color),
        font_weight: Some(style.font_weight),
        font_style: Some(style.font_style),
        background_color: style.background,
        underline: if style.underline {
            Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(style.color),
                wavy: false,
            })
        } else {
            None
        },
        strikethrough: if style.line_through {
            Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(style.color),
            })
        } else {
            None
        },
        fade_out: None,
    }
}

fn apply_box_style<E: Styled>(
    mut el: E,
    style: &ComputedStyle,
    in_flex_row: bool,
    force_w_full: bool,
) -> E {
    let s = el.style();

    if force_w_full && !in_flex_row && style.width.is_none() {
        s.size.width = Some(relative(1.0).into());
    }
    if let Some(w) = style.width {
        match w {
            CssLength::Px(px_val) => s.size.width = Some(px(px_val).into()),
            CssLength::Percent(pct) => s.size.width = Some(relative(pct).into()),
            CssLength::Auto => {}
        }
    }
    if let Some(mh) = style.min_height {
        if mh > 0.0 {
            s.min_size.height = Some(px(mh).into());
        }
    }

    if style.padding != [0.0; 4] {
        s.padding.top = Some(px(style.padding[0]).into());
        s.padding.right = Some(px(style.padding[1]).into());
        s.padding.bottom = Some(px(style.padding[2]).into());
        s.padding.left = Some(px(style.padding[3]).into());
    }
    if style.margin != [0.0; 4] {
        s.margin.top = Some(px(style.margin[0]).into());
        s.margin.right = Some(px(style.margin[1]).into());
        s.margin.bottom = Some(px(style.margin[2]).into());
        s.margin.left = Some(px(style.margin[3]).into());
    }

    let borders = style.effective_border_widths();
    if borders != [0.0; 4] {
        s.border_widths.top = Some(px(borders[0]).into());
        s.border_widths.right = Some(px(borders[1]).into());
        s.border_widths.bottom = Some(px(borders[2]).into());
        s.border_widths.left = Some(px(borders[3]).into());
        s.border_color = Some(style.border_color.unwrap_or(style.color));
    }

    if style.border_radius != [0.0; 4] {
        s.corner_radii.top_left = Some(px(style.border_radius[0]).into());
        s.corner_radii.top_right = Some(px(style.border_radius[1]).into());
        s.corner_radii.bottom_right = Some(px(style.border_radius[2]).into());
        s.corner_radii.bottom_left = Some(px(style.border_radius[3]).into());
    }

    if let Some(bg) = style.background {
        s.background = Some(bg.into());
    }

    if matches!(style.display, CssDisplay::Flex | CssDisplay::InlineFlex) {
        s.flex_direction = Some(style.flex_direction);
        s.flex_wrap = Some(style.flex_wrap);
        if style.column_gap > 0.0 {
            s.gap.width = Some(px(style.column_gap).into());
        }
        if style.row_gap > 0.0 {
            s.gap.height = Some(px(style.row_gap).into());
        }
        if let Some(jc) = style.justify_content {
            s.justify_content = Some(jc);
        }
        if let Some(ai) = style.align_items {
            s.align_items = Some(ai);
        }
    }

    if let Some(grow) = style.flex_grow {
        s.flex_grow = Some(grow);
    }
    if let Some(shrink) = style.flex_shrink {
        s.flex_shrink = Some(shrink);
    }
    if let Some(basis) = style.flex_basis {
        match basis {
            CssLength::Px(v) => s.flex_basis = Some(px(v).into()),
            CssLength::Percent(pct) => {
                s.flex_basis = Some(relative(pct).into());
                if pct >= 0.99 {
                    s.size.width = Some(relative(1.0).into());
                }
            }
            CssLength::Auto => {}
        }
    }

    s.text.color = Some(style.color);
    if style.font_size > 0.5 {
        s.text.font_size = Some(px(style.font_size).into());
    }
    s.text.font_weight = Some(style.font_weight);
    s.text.font_style = Some(style.font_style);
    if let Some(lh) = style.line_height {
        if lh > 0.0 {
            s.text.line_height = Some(px(lh).into());
        }
    }
    if let Some(ta) = style.text_align {
        s.text.text_align = Some(ta);
    }

    el
}

fn element_sibling_count(nodes: &[DomNode]) -> usize {
    nodes
        .iter()
        .filter(|n| matches!(n, DomNode::Element(_)))
        .count()
}

fn render_children_sequence(
    scope: &str,
    children: &[DomNode],
    parent_chain: &[AncestorFrame<'_>],
    parent_style: &ComputedStyle,
    parent_in_flex_row: bool,
    inherited_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let sib_count = element_sibling_count(children);
    let mut blocks: Vec<AnyElement> = Vec::new();
    let mut inline_run: Vec<(usize, &DomNode)> = Vec::new();

    for (idx, child) in children.iter().enumerate() {
        match child {
            DomNode::Text(t) => {
                if !t.is_empty() {
                    inline_run.push((idx, child));
                }
            }
            DomNode::Element(elem) => {
                let mut child_chain = parent_chain.to_vec();
                let is_open = if elem.tag == "details" {
                    let key = format!("{scope}-{idx}");
                    elem.has_attr("open") ^ ctx.expanded_details.contains(&key)
                } else {
                    false
                };
                child_chain.push(AncestorFrame {
                    elem,
                    child_index: idx,
                    sibling_count: sib_count,
                    siblings: children,
                    is_open,
                    inherited_lang,
                });

                let elem_style =
                    compute_element_style(&child_chain, parent_style, ctx.stylesheet, &ctx.theme);
                if elem_style.display == CssDisplay::None {
                    continue;
                }

                let is_inline_like = matches!(
                    elem_style.display,
                    CssDisplay::Inline | CssDisplay::InlineBlock
                );

                if is_inline_like && !parent_in_flex_row {
                    inline_run.push((idx, child));
                } else {
                    if !inline_run.is_empty() {
                        blocks.push(render_inline_run(
                            scope,
                            &inline_run,
                            children,
                            sib_count,
                            parent_chain,
                            parent_style,
                            inherited_lang,
                            ctx,
                        ));
                        inline_run.clear();
                    }
                    blocks.push(render_block_element(
                        &format!("{scope}-{idx}"),
                        &child_chain,
                        &elem_style,
                        parent_in_flex_row,
                        ctx,
                    ));
                }
            }
        }
    }

    if !inline_run.is_empty() {
        blocks.push(render_inline_run(
            scope,
            &inline_run,
            children,
            sib_count,
            parent_chain,
            parent_style,
            inherited_lang,
            ctx,
        ));
    }

    if blocks.is_empty() {
        return div().into_any_element();
    }
    if blocks.len() == 1 {
        return blocks.pop().unwrap();
    }

    if parent_in_flex_row {
        let mut row = h_flex().flex_wrap().items_center().gap_1();
        for b in blocks {
            row = row.child(b);
        }
        row.into_any_element()
    } else {
        let mut col = v_flex().w_full().gap_0p5();
        for b in blocks {
            col = col.child(b);
        }
        col.into_any_element()
    }
}

fn render_block_element(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    in_flex_row: bool,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let next_lang = elem.lang().or(frame.inherited_lang);

    if let Some((ref name, init)) = style.counter_reset {
        ctx.counters.insert(name.clone(), init);
    }
    if let Some((ref name, step)) = style.counter_increment {
        *ctx.counters.entry(name.clone()).or_insert(0) += step;
    }

    match elem.tag.as_str() {
        "details" => render_details_block(key, chain, style, in_flex_row, next_lang, ctx),
        "ol" | "ul" => render_list_block(key, chain, style, in_flex_row, next_lang, ctx),
        "table" => render_table_block(key, chain, style, in_flex_row, next_lang, ctx),
        _ => {
            let is_flex_row = matches!(style.display, CssDisplay::Flex | CssDisplay::InlineFlex)
                && matches!(
                    style.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                );
            let mut container = div();
            if !matches!(style.display, CssDisplay::Flex | CssDisplay::InlineFlex) {
                container = container.flex().flex_col();
            } else {
                container = container.flex();
            }
            let force_w_full = !in_flex_row && style.display != CssDisplay::InlineFlex;
            container = apply_box_style(container, style, in_flex_row, force_w_full);

            if !elem.children.is_empty() {
                container = container.child(render_children_sequence(
                    key,
                    &elem.children,
                    chain,
                    style,
                    is_flex_row,
                    next_lang,
                    ctx,
                ));
            }
            container.into_any_element()
        }
    }
}

fn render_details_block(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    in_flex_row: bool,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let is_open = frame.is_open;
    let sib_count = element_sibling_count(&elem.children);

    let summary_idx = elem
        .children
        .iter()
        .position(|n| matches!(n, DomNode::Element(e) if e.tag == "summary"));

    let (summary_style, marker_color, summary_body) = if let Some(s_idx) = summary_idx {
        let DomNode::Element(sum_elem) = &elem.children[s_idx] else {
            unreachable!()
        };
        let mut sum_chain = chain.to_vec();
        sum_chain.push(AncestorFrame {
            elem: sum_elem,
            child_index: s_idx,
            sibling_count: sib_count,
            siblings: &elem.children,
            is_open: false,
            inherited_lang: next_lang,
        });
        let s_style = compute_element_style(&sum_chain, style, ctx.stylesheet, &ctx.theme);
        let m_style = compute_pseudo_style(
            &sum_chain,
            &s_style,
            PseudoElement::Marker,
            ctx.stylesheet,
            &ctx.theme,
            &ctx.counters,
        );
        let m_color = m_style.map(|m| m.color).unwrap_or(s_style.color);

        let prev_selectable = ctx.selectable;
        ctx.selectable = false;
        let body = render_children_sequence(
            &format!("{key}-sum"),
            &sum_elem.children,
            &sum_chain,
            &s_style,
            false,
            sum_elem.lang().or(next_lang),
            ctx,
        );
        ctx.selectable = prev_selectable;
        (s_style, m_color, body)
    } else {
        let s_style = style.clone();
        let body = div()
            .text_sm()
            .text_color(s_style.color)
            .child("Details")
            .into_any_element();
        (s_style, ctx.theme.muted_foreground, body)
    };

    let toggle_key = key.to_string();
    let toggle_cb = ctx.on_toggle_detail.clone();
    let trigger_id = ctx.alloc_id("det-sum");
    let mut trigger = h_flex()
        .id(trigger_id)
        .items_center()
        .gap_1()
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            toggle_cb(toggle_key.clone(), window, cx);
        })
        .child(
            Icon::new(if is_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall()
            .text_color(marker_color),
        )
        .child(summary_body);

    trigger = apply_box_style(trigger, &summary_style, true, false);

    let mut container = v_flex();
    let force_w_full = !in_flex_row;
    container = apply_box_style(container, style, in_flex_row, force_w_full);
    container = container.child(trigger);

    if is_open {
        let body_nodes: Vec<DomNode> = elem
            .children
            .iter()
            .enumerate()
            .filter(|(idx, _)| Some(*idx) != summary_idx)
            .map(|(_, node)| node.clone())
            .collect();
        if !body_nodes.is_empty() {
            let mut body_box = v_flex()
                .w_full()
                .pl_2p5()
                .pt_1()
                .pb_1()
                .gap_0p5()
                .border_l_2()
                .border_color(ctx.theme.border);
            body_box = body_box.child(render_children_sequence(
                &format!("{key}-body"),
                &body_nodes,
                chain,
                style,
                false,
                next_lang,
                ctx,
            ));
            container = container.child(body_box);
        }
    }

    container.into_any_element()
}

fn render_list_block(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    in_flex_row: bool,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let sib_count = element_sibling_count(&elem.children);

    if matches!(style.display, CssDisplay::Flex | CssDisplay::InlineFlex) {
        let is_flex_row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let mut container = apply_box_style(div().flex(), style, in_flex_row, !in_flex_row);
        container = container.child(render_children_sequence(
            key,
            &elem.children,
            chain,
            style,
            is_flex_row,
            next_lang,
            ctx,
        ));
        return container.into_any_element();
    }

    let mut list = v_flex().gap_1();
    list = apply_box_style(list, style, in_flex_row, !in_flex_row);

    let mut item_ordinal = 0usize;
    for (idx, child) in elem.children.iter().enumerate() {
        let DomNode::Element(li_elem) = child else {
            continue;
        };
        let mut li_chain = chain.to_vec();
        li_chain.push(AncestorFrame {
            elem: li_elem,
            child_index: idx,
            sibling_count: sib_count,
            siblings: &elem.children,
            is_open: false,
            inherited_lang: next_lang,
        });

        let li_style = compute_element_style(&li_chain, style, ctx.stylesheet, &ctx.theme);
        if li_style.display == CssDisplay::None {
            continue;
        }
        if let Some((ref name, step)) = li_style.counter_increment {
            *ctx.counters.entry(name.clone()).or_insert(0) += step;
        }

        let before_style = compute_pseudo_style(
            &li_chain,
            &li_style,
            PseudoElement::Before,
            ctx.stylesheet,
            &ctx.theme,
            &ctx.counters,
        );

        let (marker_text, marker_color, marker_size) = if let Some(bs) = before_style {
            if let Some(txt) = bs.content {
                (Some(txt), bs.color, bs.font_size)
            } else {
                (None, li_style.color, li_style.font_size)
            }
        } else {
            let txt = match &li_style.list_style_type {
                ListStyleType::None => None,
                ListStyleType::Decimal => Some(format!("{}.", item_ordinal + 1)),
                ListStyleType::Disc => Some("•".to_string()),
                ListStyleType::UpperRoman => Some(format!("{}.", to_upper_roman(item_ordinal + 1))),
                ListStyleType::Custom(s) => Some(s.clone()),
            };
            (txt, ctx.theme.muted_foreground, li_style.font_size * 0.9)
        };
        item_ordinal += 1;

        let li_lang = li_elem.lang().or(next_lang);
        let li_body = render_children_sequence(
            &format!("{key}-li-{idx}"),
            &li_elem.children,
            &li_chain,
            &li_style,
            false,
            li_lang,
            ctx,
        );

        let mut row = h_flex().w_full().items_start().gap_1p5();
        row = apply_box_style(row, &li_style, false, true);
        if let Some(marker) = marker_text {
            let mut m_div = div()
                .min_w(px(18.0))
                .text_right()
                .text_color(marker_color)
                .child(SharedString::from(marker));
            if marker_size > 0.5 {
                m_div.style().text.font_size = Some(px(marker_size).into());
            }
            row = row.child(m_div);
        }
        row = row.child(v_flex().flex_1().min_w(px(0.0)).child(li_body));
        list = list.child(row);
    }

    list.into_any_element()
}

fn render_table_block(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    in_flex_row: bool,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let mut table = v_flex().gap_0p5();
    table = apply_box_style(table, style, in_flex_row, !in_flex_row);

    let mut rows: Vec<(String, Vec<AncestorFrame<'_>>, ComputedStyle, &ElementNode)> = Vec::new();
    collect_table_rows(
        key,
        &elem.children,
        chain,
        style,
        next_lang,
        ctx,
        &mut rows,
    );

    for (row_key, row_chain, row_style, row_elem) in rows {
        let mut row_div = h_flex().w_full().items_stretch().gap_2();
        row_div = apply_box_style(row_div, &row_style, false, true);
        let row_lang = row_elem.lang().or(next_lang);
        let cell_sib_count = element_sibling_count(&row_elem.children);

        for (c_idx, cell_node) in row_elem.children.iter().enumerate() {
            let DomNode::Element(cell_elem) = cell_node else {
                continue;
            };
            let mut cell_chain = row_chain.clone();
            cell_chain.push(AncestorFrame {
                elem: cell_elem,
                child_index: c_idx,
                sibling_count: cell_sib_count,
                siblings: &row_elem.children,
                is_open: false,
                inherited_lang: row_lang,
            });
            let cell_style =
                compute_element_style(&cell_chain, &row_style, ctx.stylesheet, &ctx.theme);
            if cell_style.display == CssDisplay::None {
                continue;
            }
            let mut cell_div = div().flex_1().min_w(px(0.0));
            cell_div = apply_box_style(cell_div, &cell_style, true, false);
            cell_div = cell_div.child(render_children_sequence(
                &format!("{row_key}-c-{c_idx}"),
                &cell_elem.children,
                &cell_chain,
                &cell_style,
                false,
                cell_elem.lang().or(row_lang),
                ctx,
            ));
            row_div = row_div.child(cell_div);
        }
        table = table.child(row_div);
    }

    table.into_any_element()
}

fn collect_table_rows<'a>(
    scope: &str,
    nodes: &'a [DomNode],
    parent_chain: &[AncestorFrame<'a>],
    parent_style: &ComputedStyle,
    inherited_lang: Option<&'a str>,
    ctx: &RenderCtx<'_>,
    out: &mut Vec<(String, Vec<AncestorFrame<'a>>, ComputedStyle, &'a ElementNode)>,
) {
    let sib_count = element_sibling_count(nodes);
    for (idx, node) in nodes.iter().enumerate() {
        let DomNode::Element(el) = node else {
            continue;
        };
        let mut chain = parent_chain.to_vec();
        chain.push(AncestorFrame {
            elem: el,
            child_index: idx,
            sibling_count: sib_count,
            siblings: nodes,
            is_open: false,
            inherited_lang,
        });
        let el_style = compute_element_style(&chain, parent_style, ctx.stylesheet, &ctx.theme);
        if el_style.display == CssDisplay::None {
            continue;
        }
        let next_lang = el.lang().or(inherited_lang);
        if el.tag == "tr" {
            out.push((format!("{scope}-r-{idx}"), chain, el_style, el));
        } else {
            collect_table_rows(
                &format!("{scope}-s-{idx}"),
                &el.children,
                &chain,
                &el_style,
                next_lang,
                ctx,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_inline_run(
    scope: &str,
    run: &[(usize, &DomNode)],
    siblings: &[DomNode],
    sib_count: usize,
    parent_chain: &[AncestorFrame<'_>],
    parent_style: &ComputedStyle,
    inherited_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let mut items: Vec<InlineItem> = Vec::new();
    for &(idx, node) in run {
        flatten_inline_node(
            scope,
            idx,
            node,
            siblings,
            sib_count,
            parent_chain,
            parent_style,
            None,
            inherited_lang,
            ctx,
            &mut items,
        );
    }

    let mut block_breaks: Vec<AnyElement> = Vec::new();
    let mut row_items: Vec<InlineItem> = Vec::new();
    for item in items {
        match item {
            InlineItem::BlockBreak(el) => block_breaks.push(el),
            other => row_items.push(other),
        }
    }

    let inline_el = layout_inline_items(row_items, parent_style, ctx);

    if block_breaks.is_empty() {
        inline_el
    } else {
        let mut col = v_flex().w_full().gap_1();
        col = col.child(inline_el);
        for bb in block_breaks {
            col = col.child(bb);
        }
        col.into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_inline_node(
    scope: &str,
    child_idx: usize,
    node: &DomNode,
    siblings: &[DomNode],
    sib_count: usize,
    parent_chain: &[AncestorFrame<'_>],
    parent_style: &ComputedStyle,
    active_link: Option<&str>,
    inherited_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
    out: &mut Vec<InlineItem>,
) {
    match node {
        DomNode::Text(text) => {
            if text.is_empty() || parent_style.font_size <= 0.5 {
                return;
            }
            out.push(InlineItem::TextSpan {
                text: text.clone(),
                highlight: build_theme_highlight(parent_style),
                link_href: active_link.map(ToOwned::to_owned),
            });
        }
        DomNode::Element(elem) => {
            if elem.tag == "br" {
                out.push(InlineItem::TextSpan {
                    text: "\n".to_string(),
                    highlight: build_theme_highlight(parent_style),
                    link_href: active_link.map(ToOwned::to_owned),
                });
                return;
            }

            let key = format!("{scope}-{child_idx}");
            let is_open = if elem.tag == "details" {
                elem.has_attr("open") ^ ctx.expanded_details.contains(&key)
            } else {
                false
            };

            let mut chain = parent_chain.to_vec();
            chain.push(AncestorFrame {
                elem,
                child_index: child_idx,
                sibling_count: sib_count,
                siblings,
                is_open,
                inherited_lang,
            });

            let style = compute_element_style(&chain, parent_style, ctx.stylesheet, &ctx.theme);
            if style.display == CssDisplay::None {
                return;
            }

            let next_lang = elem.lang().or(inherited_lang);

            if elem.tag == "details" {
                flatten_inline_details(&key, &chain, &style, next_lang, ctx, out);
                return;
            }

            if elem.tag == "ruby" {
                flatten_ruby(elem, &chain, &style, active_link, next_lang, ctx, out);
                return;
            }

            if style.has_box_decoration() {
                let chip = render_inline_box_element(&key, &chain, &style, active_link, next_lang, ctx);
                out.push(InlineItem::Box(chip));
                return;
            }

            let next_link = if elem.tag == "a" {
                elem.attr("href").or(active_link)
            } else {
                active_link
            };

            let inner_sibs = element_sibling_count(&elem.children);
            for (idx, child) in elem.children.iter().enumerate() {
                flatten_inline_node(
                    &key,
                    idx,
                    child,
                    &elem.children,
                    inner_sibs,
                    &chain,
                    &style,
                    next_link,
                    next_lang,
                    ctx,
                    out,
                );
            }
        }
    }
}

fn flatten_inline_details(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
    out: &mut Vec<InlineItem>,
) {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let is_open = frame.is_open;
    let sib_count = element_sibling_count(&elem.children);

    let summary_idx = elem
        .children
        .iter()
        .position(|n| matches!(n, DomNode::Element(e) if e.tag == "summary"));

    let trigger_el = if let Some(s_idx) = summary_idx {
        let DomNode::Element(sum_elem) = &elem.children[s_idx] else {
            unreachable!()
        };
        let mut sum_chain = chain.to_vec();
        sum_chain.push(AncestorFrame {
            elem: sum_elem,
            child_index: s_idx,
            sibling_count: sib_count,
            siblings: &elem.children,
            is_open: false,
            inherited_lang: next_lang,
        });
        let s_style = compute_element_style(&sum_chain, style, ctx.stylesheet, &ctx.theme);
        let before = compute_pseudo_style(
            &sum_chain,
            &s_style,
            PseudoElement::Before,
            ctx.stylesheet,
            &ctx.theme,
            &ctx.counters,
        );
        let after = compute_pseudo_style(
            &sum_chain,
            &s_style,
            PseudoElement::After,
            ctx.stylesheet,
            &ctx.theme,
            &ctx.counters,
        );

        let toggle_key = key.to_string();
        let toggle_cb = ctx.on_toggle_detail.clone();
        let mut btn = h_flex()
            .id(ctx.alloc_id("in-det"))
            .items_center()
            .gap_0p5()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                toggle_cb(toggle_key.clone(), window, cx);
            });
        btn = apply_box_style(btn, &s_style, true, false);

        if let Some(bs) = before {
            if let Some(txt) = bs.content.clone() {
                let mut b_div = div().child(SharedString::from(txt));
                b_div = apply_box_style(b_div, &bs, true, false);
                btn = btn.child(b_div);
            }
        }
        if s_style.font_size > 0.5 {
            let prev_selectable = ctx.selectable;
            ctx.selectable = false;
            btn = btn.child(render_children_sequence(
                &format!("{key}-sum"),
                &sum_elem.children,
                &sum_chain,
                &s_style,
                true,
                sum_elem.lang().or(next_lang),
                ctx,
            ));
            ctx.selectable = prev_selectable;
        }
        if let Some(as_style) = after {
            if let Some(txt) = as_style.content.clone() {
                let mut a_div = div().child(SharedString::from(txt));
                a_div = apply_box_style(a_div, &as_style, true, false);
                btn = btn.child(a_div);
            }
        }
        btn.into_any_element()
    } else {
        let toggle_key = key.to_string();
        let toggle_cb = ctx.on_toggle_detail.clone();
        h_flex()
            .id(ctx.alloc_id("in-det-fb"))
            .cursor_pointer()
            .text_xs()
            .text_color(ctx.theme.link)
            .on_click(move |_, window, cx| {
                toggle_cb(toggle_key.clone(), window, cx);
            })
            .child(if is_open { "▾" } else { "▸" })
            .into_any_element()
    };

    out.push(InlineItem::Box(trigger_el));

    if is_open {
        let body_nodes: Vec<DomNode> = elem
            .children
            .iter()
            .enumerate()
            .filter(|(idx, _)| Some(*idx) != summary_idx)
            .map(|(_, node)| node.clone())
            .collect();
        if !body_nodes.is_empty() {
            out.push(InlineItem::BlockBreak(render_children_sequence(
                &format!("{key}-body"),
                &body_nodes,
                chain,
                style,
                false,
                next_lang,
                ctx,
            )));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_ruby(
    elem: &ElementNode,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    active_link: Option<&str>,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
    out: &mut Vec<InlineItem>,
) {
    let has_rp = elem
        .children
        .iter()
        .any(|n| matches!(n, DomNode::Element(e) if e.tag == "rp"));
    let sib_count = element_sibling_count(&elem.children);

    for (idx, child) in elem.children.iter().enumerate() {
        match child {
            DomNode::Element(el) if el.tag == "rt" && !has_rp => {
                let mut rt_hl = build_theme_highlight(style);
                rt_hl.color = Some(ctx.theme.muted_foreground);
                out.push(InlineItem::TextSpan {
                    text: "（".to_string(),
                    highlight: rt_hl,
                    link_href: active_link.map(ToOwned::to_owned),
                });
                flatten_inline_node(
                    "ruby",
                    idx,
                    child,
                    &elem.children,
                    sib_count,
                    chain,
                    style,
                    active_link,
                    next_lang,
                    ctx,
                    out,
                );
                out.push(InlineItem::TextSpan {
                    text: "）".to_string(),
                    highlight: rt_hl,
                    link_href: active_link.map(ToOwned::to_owned),
                });
            }
            _ => {
                flatten_inline_node(
                    "ruby",
                    idx,
                    child,
                    &elem.children,
                    sib_count,
                    chain,
                    style,
                    active_link,
                    next_lang,
                    ctx,
                    out,
                );
            }
        }
    }
}

fn render_inline_box_element(
    key: &str,
    chain: &[AncestorFrame<'_>],
    style: &ComputedStyle,
    active_link: Option<&str>,
    next_lang: Option<&str>,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let frame = *chain.last().unwrap();
    let elem = frame.elem;
    let next_link = if elem.tag == "a" {
        elem.attr("href").or(active_link)
    } else {
        active_link
    };

    let mut inner_items: Vec<InlineItem> = Vec::new();
    let sib_count = element_sibling_count(&elem.children);
    for (idx, child) in elem.children.iter().enumerate() {
        flatten_inline_node(
            key,
            idx,
            child,
            &elem.children,
            sib_count,
            chain,
            style,
            next_link,
            next_lang,
            ctx,
            &mut inner_items,
        );
    }

    let content = layout_inline_items_intrinsic(inner_items, style, ctx);
    let mut chip = h_flex().items_center().justify_center();
    chip = apply_box_style(chip, style, true, false);
    chip.child(content).into_any_element()
}

#[derive(Clone, Copy)]
enum TextWidthMode {
    /// Shrink-wrap to intrinsic content width (used inside inline chips/badges).
    Intrinsic,
    /// Take 100% of parent width and allow shrinking below unwrapped content width.
    Full,
    /// Shrink-wrap short runs inside a `flex_wrap` row, but clamp to 100% of row width
    /// with `min-width: 0` so long runs wrap instead of overflowing.
    WrapWithinParent,
}

fn layout_inline_items_intrinsic(
    items: Vec<InlineItem>,
    style: &ComputedStyle,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let groups = coalesce_inline_items(items);
    if groups.is_empty() {
        return div().into_any_element();
    }
    if groups.len() == 1 {
        return match groups.into_iter().next().unwrap() {
            CoalescedItem::Text(spans) => {
                build_text_element(spans, style, TextWidthMode::Intrinsic, ctx)
            }
            CoalescedItem::Element(el) => el,
        };
    }

    let mut row = h_flex().items_center().gap_1();
    for g in groups {
        match g {
            CoalescedItem::Text(spans) => {
                row = row.child(build_text_element(
                    spans,
                    style,
                    TextWidthMode::Intrinsic,
                    ctx,
                ));
            }
            CoalescedItem::Element(el) => row = row.child(el),
        }
    }
    row.into_any_element()
}

fn layout_inline_items(
    items: Vec<InlineItem>,
    style: &ComputedStyle,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let mut groups = coalesce_inline_items(items);
    if groups.is_empty() {
        return div().into_any_element();
    }

    let is_right = style.text_align == Some(TextAlign::Right);

    if groups.len() == 1 {
        return match groups.pop().unwrap() {
            CoalescedItem::Text(spans) => build_text_element(spans, style, TextWidthMode::Full, ctx),
            CoalescedItem::Element(el) => {
                let mut row = h_flex().w_full().items_center();
                if is_right {
                    row = row.justify_end();
                }
                row.child(el).into_any_element()
            }
        };
    }

    // Leading chip(s) followed by a single trailing text block -> keep chips aligned with
    // wrapping text column on the same line (e.g., `[vr] [🇪🇸] to stall (an engine)`).
    let last_is_text = matches!(groups.last(), Some(CoalescedItem::Text(_)));
    let earlier_all_boxes = groups[..groups.len() - 1]
        .iter()
        .all(|g| matches!(g, CoalescedItem::Element(_)));
    if last_is_text && earlier_all_boxes {
        let Some(CoalescedItem::Text(spans)) = groups.pop() else {
            unreachable!()
        };
        let mut row = h_flex().w_full().items_start();
        if is_right {
            row = row.justify_end();
        }
        for g in groups {
            if let CoalescedItem::Element(el) = g {
                row = row.child(el);
            }
        }
        let text_el = build_text_element(spans, style, TextWidthMode::Full, ctx);
        row = row.child(div().flex_1().min_w(px(0.0)).child(text_el));
        return row.into_any_element();
    }

    // General wrapping inline flow (e.g., `to soak ▸`, or multiple synonym/tag chips).
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .w_full()
        .min_w(px(0.0));
    if is_right {
        row = row.justify_end();
    }
    for g in groups {
        match g {
            CoalescedItem::Text(spans) => {
                row = row.child(build_text_element(
                    spans,
                    style,
                    TextWidthMode::WrapWithinParent,
                    ctx,
                ));
            }
            CoalescedItem::Element(el) => {
                row = row.child(el);
            }
        }
    }
    row.into_any_element()
}

struct TextSpanData {
    text: String,
    highlight: HighlightStyle,
    link_href: Option<String>,
}

enum CoalescedItem {
    Text(Vec<TextSpanData>),
    Element(AnyElement),
}

fn coalesce_inline_items(items: Vec<InlineItem>) -> Vec<CoalescedItem> {
    let mut out: Vec<CoalescedItem> = Vec::new();
    let mut pending_spans: Vec<TextSpanData> = Vec::new();

    for item in items {
        match item {
            InlineItem::TextSpan {
                text,
                highlight,
                link_href,
            } => {
                pending_spans.push(TextSpanData {
                    text,
                    highlight,
                    link_href,
                });
            }
            InlineItem::Box(el) => {
                if !pending_spans.is_empty() {
                    out.push(CoalescedItem::Text(std::mem::take(&mut pending_spans)));
                }
                out.push(CoalescedItem::Element(el));
            }
            InlineItem::BlockBreak(_) => {}
        }
    }

    if !pending_spans.is_empty() {
        out.push(CoalescedItem::Text(pending_spans));
    }

    out
}

fn build_text_element(
    spans: Vec<TextSpanData>,
    style: &ComputedStyle,
    width_mode: TextWidthMode,
    ctx: &mut RenderCtx<'_>,
) -> AnyElement {
    let mut full_text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut link_ranges: Vec<(Range<usize>, String)> = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let start = full_text.len();
        full_text.push_str(&span.text);
        let end = full_text.len();
        highlights.push((start..end, span.highlight));
        if let Some(href) = span.link_href {
            link_ranges.push((start..end, href));
        }
    }

    if full_text.is_empty() {
        return div().into_any_element();
    }

    let inner: AnyElement = if !ctx.selectable {
        let styled = StyledText::new(SharedString::from(full_text)).with_highlights(highlights);
        if link_ranges.is_empty() {
            styled.into_any_element()
        } else {
            let ranges: Vec<Range<usize>> = link_ranges.iter().map(|(r, _)| r.clone()).collect();
            let hrefs: Vec<String> = link_ranges.into_iter().map(|(_, h)| h).collect();
            let on_link_click = ctx.on_link_click.clone();
            let id = ctx.alloc_id("css-link-txt");

            InteractiveText::new(id, styled)
                .on_click(ranges, move |range_idx, window, cx| {
                    if let Some(href) = hrefs.get(range_idx) {
                        if let Some(query) = extract_yomitan_query_link(href) {
                            on_link_click(query, window, cx);
                        } else if href.starts_with("http://") || href.starts_with("https://") {
                            cx.open_url(href);
                        }
                    }
                })
                .into_any_element()
        }
    } else if link_ranges.is_empty() {
        let id = ctx.alloc_id("css-sel-txt");
        let order = ctx.next_doc_order();
        SelectableText::new(id, SharedString::from(full_text))
            .document_order(order)
            .highlights(highlights)
            .into_any_element()
    } else {
        let id = ctx.alloc_id("css-sel-link-txt");
        let order = ctx.next_doc_order();
        let ranges: Vec<Range<usize>> = link_ranges.iter().map(|(r, _)| r.clone()).collect();
        let hrefs: Vec<String> = link_ranges.into_iter().map(|(_, h)| h).collect();
        let on_link_click = ctx.on_link_click.clone();
        let text = SharedString::from(full_text);
        let styled = StyledText::new(text.clone()).with_highlights(highlights);

        SelectableInteractiveText {
            id,
            text,
            styled_text: styled,
            document_order: order,
            clickable_ranges: ranges,
            on_click: Some(Rc::new(move |range_idx, window, cx| {
                if let Some(href) = hrefs.get(range_idx) {
                    if let Some(query) = extract_yomitan_query_link(href) {
                        on_link_click(query, window, cx);
                    } else if href.starts_with("http://") || href.starts_with("https://") {
                        cx.open_url(href);
                    }
                }
            })),
        }
        .into_any_element()
    };

    let mut wrapper = div();
    match width_mode {
        TextWidthMode::Intrinsic => {}
        TextWidthMode::Full => {
            wrapper = wrapper.w_full().min_w(px(0.0));
        }
        TextWidthMode::WrapWithinParent => {
            wrapper = wrapper.min_w(px(0.0)).max_w_full();
        }
    }
    let ws = wrapper.style();
    ws.text.color = Some(style.color);
    if style.font_size > 0.5 {
        ws.text.font_size = Some(px(style.font_size).into());
    }
    ws.text.font_weight = Some(style.font_weight);
    ws.text.font_style = Some(style.font_style);
    if let Some(lh) = style.line_height {
        if lh > 0.0 {
            ws.text.line_height = Some(px(lh).into());
        }
    }
    if let Some(ta) = style.text_align {
        ws.text.text_align = Some(ta);
    }
    wrapper.child(inner).into_any_element()
}

fn to_upper_roman(mut num: usize) -> String {
    let table = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (val, sym) in table {
        while num >= val {
            out.push_str(sym);
            num -= val;
        }
    }
    out
}

type LinkRangeClickCallback = Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>;

struct SelectableInteractiveState {
    handle: TextSelectionHandle,
    _refresh: Subscription,
    mouse_down: Rc<Cell<Option<(Point<Pixels>, usize)>>>,
}

struct SelectableInteractiveText {
    id: ElementId,
    text: SharedString,
    styled_text: StyledText,
    document_order: u64,
    clickable_ranges: Vec<Range<usize>>,
    on_click: Option<LinkRangeClickCallback>,
}

fn selection_quad_bounds(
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

fn paint_selection_quads(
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

impl Element for SelectableInteractiveText {
    type RequestLayoutState = TextSelectionHandle;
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
        let handle = window.with_element_state(
            global_id.expect("SelectableInteractiveText must have a stable element id"),
            |retained: Option<SelectableInteractiveState>, window| {
                let retained = retained.unwrap_or_else(|| {
                    let handle = TextSelectionHandle::new(self.text.clone(), cx);
                    let refresh = handle.refresh_window_on_change(window, cx);
                    SelectableInteractiveState {
                        handle,
                        _refresh: refresh,
                        mouse_down: Rc::new(Cell::new(None)),
                    }
                });
                (retained.handle.clone(), retained)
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
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_document_order(self.document_order)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(handle, window, cx);
        handle.register(registration, window, cx);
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
        let projection = handle.update_runs(
            &[
                TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)
                    .with_document_order(self.document_order),
            ],
            cx,
        );
        let color = Theme::global(cx).tokens.colors.selection;
        for range in projection.ranges().iter().flatten().cloned() {
            paint_selection_quads(&layout, range, color, window);
        }

        let clickable_ranges = std::mem::take(&mut self.clickable_ranges);
        if let Some(on_click) = self.on_click.take() {
            let mouse_down = window.with_element_state(
                global_id.expect("SelectableInteractiveText must have a stable element id"),
                |retained: Option<SelectableInteractiveState>, _| {
                    let state = retained.expect("SelectableInteractiveState initialized in request_layout");
                    (state.mouse_down.clone(), state)
                },
            );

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
            let layout_up = layout;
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

        self.styled_text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    use super::selection_quad_bounds;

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
