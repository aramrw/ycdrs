use std::sync::{Arc, LazyLock};

use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, collapsible::Collapsible, h_flex, text::TextView, v_flex,
    },
    div, px,
};
use yomichanrs_importer::structured_content::TermGlossaryContentGroup;

use crate::FastHashSet;
use crate::css::{DomNode, Stylesheet, parse_html, render_styled_dom_with_hover};
use crate::html::{GlossaryNode, extract_yomitan_query_link};
use crate::scan_text::{ActiveScanHighlight, OnScanHover, ScanText};

static EMPTY_STYLESHEET: LazyLock<Stylesheet> = LazyLock::new(Stylesheet::default);

/// Callback invoked when a Yomitan cross-reference link inside a definition is clicked.
pub type OnGlossaryLinkClick = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;

/// Callback invoked when a collapsible `<details>` block inside a definition is toggled.
pub type OnToggleDetail = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;

/// Renders a single [`TermGlossaryContentGroup`] natively in GPUI using the generic
/// DOM + CSS compiler.
pub fn render_glossary_entry(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    let mut doc_order = 0u64;
    render_glossary_entry_with_order(
        base_id,
        group,
        plain_text_mode,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        &mut doc_order,
        cx,
    )
}

/// Renders a single [`TermGlossaryContentGroup`] natively in GPUI while advancing `doc_order`
/// for cross-element text selection.
#[allow(clippy::too_many_arguments)]
pub fn render_glossary_entry_with_order(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    render_glossary_entry_with_hover(
        base_id,
        group,
        plain_text_mode,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        None,
        None,
        doc_order,
        cx,
    )
}

/// Renders a single [`TermGlossaryContentGroup`] natively in GPUI while advancing `doc_order`
/// and wiring optional hover-scanning and scan highlight state.
#[allow(clippy::too_many_arguments)]
pub fn render_glossary_entry_with_hover(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    on_hover_scan: Option<OnScanHover>,
    active_scan_highlight: Option<&ActiveScanHighlight>,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    let raw_html = group.as_html();
    if !plain_text_mode && !raw_html.trim().is_empty() {
        let dom = parse_html(raw_html);
        return render_styled_glossary_entry_with_hover(
            base_id,
            group,
            &dom,
            None,
            plain_text_mode,
            expanded_details,
            on_link_click,
            on_toggle_detail,
            on_hover_scan,
            active_scan_highlight,
            doc_order,
            cx,
        );
    }

    render_plain_glossary_text(
        &base_id.into(),
        group,
        on_hover_scan,
        active_scan_highlight,
        doc_order,
        cx,
    )
}

/// Renders a pre-parsed [`DomNode`] slice with an optional compiled dictionary [`Stylesheet`].
#[allow(clippy::too_many_arguments)]
pub fn render_styled_glossary_entry(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    parsed_dom: &[DomNode],
    stylesheet: Option<&Stylesheet>,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    let mut doc_order = 0u64;
    render_styled_glossary_entry_with_order(
        base_id,
        group,
        parsed_dom,
        stylesheet,
        plain_text_mode,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        &mut doc_order,
        cx,
    )
}

/// Renders a pre-parsed [`DomNode`] slice with an optional compiled dictionary [`Stylesheet`]
/// while advancing `doc_order` for cross-element text selection.
#[allow(clippy::too_many_arguments)]
pub fn render_styled_glossary_entry_with_order(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    parsed_dom: &[DomNode],
    stylesheet: Option<&Stylesheet>,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    render_styled_glossary_entry_with_hover(
        base_id,
        group,
        parsed_dom,
        stylesheet,
        plain_text_mode,
        expanded_details,
        on_link_click,
        on_toggle_detail,
        None,
        None,
        doc_order,
        cx,
    )
}

/// Renders a pre-parsed [`DomNode`] slice with an optional compiled dictionary [`Stylesheet`],
/// advancing `doc_order` and wiring optional hover-scanning and scan highlight state.
#[allow(clippy::too_many_arguments)]
pub fn render_styled_glossary_entry_with_hover(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    parsed_dom: &[DomNode],
    stylesheet: Option<&Stylesheet>,
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    on_hover_scan: Option<OnScanHover>,
    active_scan_highlight: Option<&ActiveScanHighlight>,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    let base_id = base_id.into();
    if !plain_text_mode && !parsed_dom.is_empty() {
        return render_styled_dom_with_hover(
            &base_id,
            parsed_dom,
            stylesheet.unwrap_or(&EMPTY_STYLESHEET),
            expanded_details,
            on_link_click,
            on_toggle_detail,
            on_hover_scan,
            active_scan_highlight,
            doc_order,
            cx,
        );
    }

    render_plain_glossary_text(
        &base_id,
        group,
        on_hover_scan,
        active_scan_highlight,
        doc_order,
        cx,
    )
}

fn render_plain_glossary_text(
    base_id: &str,
    group: &TermGlossaryContentGroup,
    on_hover_scan: Option<OnScanHover>,
    active_scan_highlight: Option<&ActiveScanHighlight>,
    doc_order: &mut u64,
    cx: &App,
) -> AnyElement {
    let plain = group.to_plain_text();
    let fg = cx.theme().foreground;
    let order = *doc_order;
    *doc_order = doc_order.saturating_add(1);
    let elem_id = ElementId::Name(format!("{base_id}-plain").into());
    let scan_highlight = active_scan_highlight
        .filter(|h| h.span_id == elem_id)
        .map(|h| h.range.clone());
    div()
        .w_full()
        .min_w(px(0.0))
        .text_sm()
        .text_color(fg)
        .child(
            ScanText::new(elem_id, SharedString::from(plain.to_string()))
                .document_order(order)
                .scan_highlight(scan_highlight)
                .on_hover_scan(on_hover_scan),
        )
        .into_any_element()
}

/// Renders a pre-parsed glossary block slice without re-scanning/re-parsing HTML per frame.
#[allow(clippy::too_many_arguments)]
pub fn render_parsed_glossary_entry(
    base_id: impl Into<String>,
    group: &TermGlossaryContentGroup,
    parsed_blocks: &[GlossaryNode],
    plain_text_mode: bool,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    let base_id = base_id.into();
    if !plain_text_mode && !parsed_blocks.is_empty() {
        return render_nodes(
            &base_id,
            parsed_blocks,
            expanded_details,
            on_link_click,
            on_toggle_detail,
            cx,
        );
    }

    let plain = group.to_plain_text();
    let fg = cx.theme().foreground;
    div()
        .text_sm()
        .text_color(fg)
        .child(SharedString::from(plain.to_string()))
        .into_any_element()
}

fn render_nodes(
    scope: &str,
    nodes: &[GlossaryNode],
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    if nodes.len() == 1 {
        return render_node(
            &format!("{scope}-0"),
            &nodes[0],
            expanded_details,
            on_link_click,
            on_toggle_detail,
            cx,
        );
    }

    let mut col = v_flex().w_full().gap_1();
    for (idx, node) in nodes.iter().enumerate() {
        col = col.child(render_node(
            &format!("{scope}-{idx}"),
            node,
            expanded_details,
            on_link_click.clone(),
            on_toggle_detail.clone(),
            cx,
        ));
    }
    col.into_any_element()
}

fn render_node(
    node_key: &str,
    node: &GlossaryNode,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &App,
) -> AnyElement {
    match node {
        GlossaryNode::Html(html) => {
            let elem_id = ElementId::Name(node_key.to_string().into());
            TextView::html(elem_id, SharedString::from(html.clone()))
                .selectable(true)
                .on_link_click(move |href, _ev, window, cx| {
                    if let Some(query) = extract_yomitan_query_link(href.as_ref()) {
                        on_link_click(query, window, cx);
                    }
                })
                .into_any_element()
        }
        GlossaryNode::OrderedList(items) => {
            let muted = cx.theme().muted_foreground;
            let mut list = v_flex().w_full().gap_1();
            for (idx, item_nodes) in items.iter().enumerate() {
                let item_body = render_nodes(
                    &format!("{node_key}-li-{idx}"),
                    item_nodes,
                    expanded_details,
                    on_link_click.clone(),
                    on_toggle_detail.clone(),
                    cx,
                );
                list = list.child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_1p5()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(SharedString::from(format!("{}.", idx + 1))),
                        )
                        .child(v_flex().flex_1().min_w(px(0.0)).child(item_body)),
                );
            }
            list.into_any_element()
        }
        GlossaryNode::Details {
            summary,
            open_by_default,
            children,
        } => {
            let is_open = *open_by_default ^ expanded_details.contains(node_key);
            let toggle_key = node_key.to_string();
            let toggle_cb = on_toggle_detail.clone();
            let link_color = cx.theme().link;
            let border = cx.theme().border;

            let trigger = h_flex()
                .id(ElementId::Name(format!("{node_key}-summary").into()))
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
                    .text_color(link_color),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(link_color)
                        .child(SharedString::from(summary.clone())),
                );

            if !is_open {
                return Collapsible::new()
                    .open(false)
                    .child(trigger)
                    .into_any_element();
            }

            let content_body = render_nodes(
                &format!("{node_key}-body"),
                children,
                expanded_details,
                on_link_click,
                on_toggle_detail,
                cx,
            );

            Collapsible::new()
                .open(true)
                .child(trigger)
                .content(
                    v_flex()
                        .w_full()
                        .pl_3()
                        .pt_1()
                        .pb_1()
                        .gap_1()
                        .border_l_2()
                        .border_color(border)
                        .child(content_body),
                )
                .into_any_element()
        }
    }
}
