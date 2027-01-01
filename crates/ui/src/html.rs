//! Lightweight Yomitan HTML preprocessing and link parsing for `gpui_kit::component::text::TextView`.

/// Preprocesses Yomitan structured-content HTML so `gpui_base`'s `html5ever` renderer
/// displays `<ruby>` furigana and `<details>/<summary>` blocks legibly.
///
/// Specifically:
/// - `<ruby>漢<rt>かん</rt></ruby>` without `<rp>` becomes
///   `<ruby>漢<rp>（</rp><rt>かん</rt><rp>）</rp></ruby>` so `TextView::html`
///   separates base text from readings instead of concatenating them as `漢かん`.
/// - `</summary>` gets a `<br>` suffix so summary labels do not collide with the first
///   line inside `<details>`.
pub fn preprocess_yomitan_html(raw_html: &str) -> String {
    if raw_html.is_empty() {
        return String::new();
    }

    let ruby_fixed = inject_ruby_parens(raw_html);
    insert_summary_breaks(&ruby_fixed)
}

fn inject_ruby_parens(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 32);
    let mut rest = input;

    while let Some(ruby_start) = find_ascii_ignore_case(rest, "<ruby") {
        let after_prefix = &rest[ruby_start + 5..];
        let is_ruby_tag = after_prefix
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_ascii_whitespace());

        if !is_ruby_tag {
            out.push_str(&rest[..ruby_start + 5]);
            rest = after_prefix;
            continue;
        }

        out.push_str(&rest[..ruby_start]);

        if let Some(rel_end) = find_ascii_ignore_case(&rest[ruby_start..], "</ruby>") {
            let block_end = ruby_start + rel_end + "</ruby>".len();
            let block = &rest[ruby_start..block_end];
            if has_tag_ignore_case(block, "<rp") {
                out.push_str(block);
            } else {
                out.push_str(&add_rp_around_rt(block));
            }
            rest = &rest[block_end..];
        } else {
            out.push_str(&rest[ruby_start..]);
            return out;
        }
    }

    out.push_str(rest);
    out
}

fn add_rp_around_rt(ruby_block: &str) -> String {
    let mut out = String::with_capacity(ruby_block.len() + 24);
    let mut rest = ruby_block;

    while let Some(rt_pos) = find_ascii_ignore_case(rest, "<rt") {
        let after_rt = &rest[rt_pos + 3..];
        let is_rt_tag = after_rt
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_ascii_whitespace());

        if !is_rt_tag {
            out.push_str(&rest[..rt_pos + 3]);
            rest = after_rt;
            continue;
        }

        out.push_str(&rest[..rt_pos]);
        out.push_str("<rp>（</rp>");

        if let Some(close_rel) = find_ascii_ignore_case(&rest[rt_pos..], "</rt>") {
            let close_end = rt_pos + close_rel + "</rt>".len();
            out.push_str(&rest[rt_pos..close_end]);
            out.push_str("<rp>）</rp>");
            rest = &rest[close_end..];
        } else {
            out.push_str(&rest[rt_pos..]);
            return out;
        }
    }

    out.push_str(rest);
    out
}

fn insert_summary_breaks(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut rest = input;

    while let Some(pos) = find_ascii_ignore_case(rest, "</summary>") {
        let end = pos + "</summary>".len();
        out.push_str(&rest[..end]);
        let tail = &rest[end..];
        if !starts_with_br(tail) {
            out.push_str("<br>");
        }
        rest = tail;
    }

    out.push_str(rest);
    out
}

fn starts_with_br(s: &str) -> bool {
    let trimmed = s.trim_start();
    trimmed.len() >= 3
        && trimmed[..3].eq_ignore_ascii_case("<br")
        && trimmed[3..]
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c == '/' || c.is_ascii_whitespace())
}

fn has_tag_ignore_case(haystack: &str, open_prefix: &str) -> bool {
    let mut pos = 0;
    while let Some(rel) = find_ascii_ignore_case(&haystack[pos..], open_prefix) {
        let idx = pos + rel + open_prefix.len();
        if haystack[idx..]
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_ascii_whitespace())
        {
            return true;
        }
        pos = idx;
    }
    false
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
}

/// Extracts the target lookup term from a Yomitan internal dictionary cross-reference
/// link such as `?query=%E9%A3%9F%E3%81%B9%E3%82%8B`, `yomichan://search?query=...`,
/// or `term://...`.
pub fn extract_yomitan_query_link(href: &str) -> Option<String> {
    let trimmed = href.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some((_, query_part)) = trimmed.split_once('?') {
        for pair in query_part.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "query" || k == "q" || k == "term" {
                    let decoded = percent_decode(v);
                    let clean = decoded.trim();
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
        }
    }

    if let Some(rest) = trimmed
        .strip_prefix("yomichan://")
        .or_else(|| trimmed.strip_prefix("term://"))
    {
        let decoded = percent_decode(rest.trim_matches('/'));
        let clean = decoded.trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }

    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }

    String::from_utf8_lossy(&out).into_owned()
}

/// Structured block parsed from Yomitan definition HTML so `<details>/<summary>`
/// sections can be rendered natively using `gpui_kit::component::collapsible::Collapsible`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlossaryNode {
    Html(String),
    OrderedList(Vec<Vec<GlossaryNode>>),
    Details {
        summary: String,
        open_by_default: bool,
        children: Vec<GlossaryNode>,
    },
}

/// Splits Yomitan glossary HTML into native collapsible `<details>` blocks,
/// `<ol>` lists containing `<details>`, and HTML chunks for `TextView::html`.
pub fn parse_glossary_blocks(raw_html: &str) -> Vec<GlossaryNode> {
    if raw_html.trim().is_empty() {
        return Vec::new();
    }
    if !has_tag_ignore_case(raw_html, "<details") {
        return vec![GlossaryNode::Html(preprocess_yomitan_html(raw_html))];
    }

    let mut nodes = Vec::new();
    let mut emit_start = 0usize;
    let mut scan = 0usize;

    while scan < raw_html.len() {
        let Some((rel_pos, kind)) = find_next_candidate_tag(&raw_html[scan..]) else {
            break;
        };
        let tag_pos = scan + rel_pos;

        match kind {
            CandidateTag::Details => {
                if let Some((tag_end, inner_end, outer_end)) =
                    match_balanced_tag(raw_html, tag_pos, "details")
                {
                    push_html_if_meaningful(&mut nodes, &raw_html[emit_start..tag_pos]);
                    let open_tag = &raw_html[tag_pos..=tag_end];
                    let open_by_default = tag_has_open_attr(open_tag);
                    let inner = &raw_html[tag_end + 1..inner_end];
                    let (summary, body_html) = extract_summary_and_body(inner);
                    let children = parse_glossary_blocks(&body_html);
                    nodes.push(GlossaryNode::Details {
                        summary,
                        open_by_default,
                        children,
                    });
                    emit_start = outer_end;
                    scan = outer_end;
                } else {
                    scan = tag_pos + "<details".len();
                }
            }
            CandidateTag::Div => {
                if let Some((tag_end, inner_end, outer_end)) =
                    match_balanced_tag(raw_html, tag_pos, "div")
                {
                    let inner = &raw_html[tag_end + 1..inner_end];
                    if has_tag_ignore_case(inner, "<details") {
                        push_html_if_meaningful(&mut nodes, &raw_html[emit_start..tag_pos]);
                        nodes.extend(parse_glossary_blocks(inner));
                        emit_start = outer_end;
                    }
                    scan = outer_end;
                } else {
                    scan = tag_pos + "<div".len();
                }
            }
            CandidateTag::Ol => {
                if let Some((tag_end, inner_end, outer_end)) =
                    match_balanced_tag(raw_html, tag_pos, "ol")
                {
                    let inner = &raw_html[tag_end + 1..inner_end];
                    if has_tag_ignore_case(inner, "<details") {
                        push_html_if_meaningful(&mut nodes, &raw_html[emit_start..tag_pos]);
                        let items = parse_ol_items(inner);
                        if !items.is_empty() {
                            nodes.push(GlossaryNode::OrderedList(items));
                        }
                        emit_start = outer_end;
                    }
                    scan = outer_end;
                } else {
                    scan = tag_pos + "<ol".len();
                }
            }
        }
    }

    push_html_if_meaningful(&mut nodes, &raw_html[emit_start..]);
    nodes
}

#[derive(Clone, Copy)]
enum CandidateTag {
    Details,
    Div,
    Ol,
}

fn find_next_candidate_tag(s: &str) -> Option<(usize, CandidateTag)> {
    let mut best: Option<(usize, CandidateTag)> = None;
    for (prefix, kind) in [
        ("<details", CandidateTag::Details),
        ("<div", CandidateTag::Div),
        ("<ol", CandidateTag::Ol),
    ] {
        let mut offset = 0usize;
        while let Some(rel) = find_ascii_ignore_case(&s[offset..], prefix) {
            let pos = offset + rel;
            let after = pos + prefix.len();
            if s[after..]
                .chars()
                .next()
                .is_some_and(|c| c == '>' || c.is_ascii_whitespace())
            {
                if best.is_none_or(|(b_pos, _)| pos < b_pos) {
                    best = Some((pos, kind));
                }
                break;
            }
            offset = after;
        }
    }
    best
}

fn find_tag_end(s: &str, open_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = open_pos;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn is_tag_boundary(s: &str, pos: usize) -> bool {
    s[pos..]
        .chars()
        .next()
        .is_some_and(|c| c == '>' || c.is_ascii_whitespace())
}

/// Finds `(open_tag_end, inner_end, outer_end)` for `<tag_name ...>...</tag_name>` at `start`.
fn match_balanced_tag(s: &str, start: usize, tag_name: &str) -> Option<(usize, usize, usize)> {
    let open_end = find_tag_end(s, start)?;
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");

    let mut depth = 1usize;
    let mut pos = open_end + 1;

    while pos < s.len() {
        let next_open = {
            let mut search = pos;
            let mut found = None;
            while let Some(rel) = find_ascii_ignore_case(&s[search..], &open_prefix) {
                let abs = search + rel;
                if is_tag_boundary(s, abs + open_prefix.len()) {
                    found = Some(abs);
                    break;
                }
                search = abs + open_prefix.len();
            }
            found
        };
        let next_close = find_ascii_ignore_case(&s[pos..], &close_tag).map(|rel| pos + rel);

        match (next_open, next_close) {
            (_, None) => return None,
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                pos = find_tag_end(s, o)? + 1;
            }
            (_, Some(c)) => {
                depth -= 1;
                let outer_end = c + close_tag.len();
                if depth == 0 {
                    return Some((open_end, c, outer_end));
                }
                pos = outer_end;
            }
        }
    }
    None
}

fn tag_has_open_attr(open_tag: &str) -> bool {
    let inner = open_tag
        .trim_start_matches('<')
        .trim_end_matches('>');
    inner
        .split(|c: char| c.is_ascii_whitespace() || c == '=')
        .any(|tok| tok.eq_ignore_ascii_case("open"))
}

fn extract_summary_and_body(inner: &str) -> (String, String) {
    let mut pos = 0usize;
    while let Some(rel) = find_ascii_ignore_case(&inner[pos..], "<summary") {
        let abs = pos + rel;
        if is_tag_boundary(inner, abs + "<summary".len()) {
            if let Some((tag_end, inner_end, outer_end)) =
                match_balanced_tag(inner, abs, "summary")
            {
                let raw_summary = &inner[tag_end + 1..inner_end];
                let summary = strip_tags_and_unescape(raw_summary);
                let label = if summary.is_empty() {
                    "Details".to_string()
                } else {
                    summary
                };
                let mut body = String::with_capacity(inner.len());
                body.push_str(&inner[..abs]);
                body.push_str(&inner[outer_end..]);
                return (label, body);
            }
        }
        pos = abs + "<summary".len();
    }
    ("Details".to_string(), inner.to_string())
}

fn parse_ol_items(ol_inner: &str) -> Vec<Vec<GlossaryNode>> {
    let mut items = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_ascii_ignore_case(&ol_inner[pos..], "<li") {
        let abs = pos + rel;
        if !is_tag_boundary(ol_inner, abs + "<li".len()) {
            pos = abs + "<li".len();
            continue;
        }
        if let Some((tag_end, inner_end, outer_end)) = match_balanced_tag(ol_inner, abs, "li") {
            let li_inner = &ol_inner[tag_end + 1..inner_end];
            items.push(parse_glossary_blocks(li_inner));
            pos = outer_end;
        } else {
            break;
        }
    }
    items
}

fn push_html_if_meaningful(nodes: &mut Vec<GlossaryNode>, raw: &str) {
    if is_trivial_wrapper_fragment(raw) {
        return;
    }
    nodes.push(GlossaryNode::Html(preprocess_yomitan_html(raw)));
}

fn is_trivial_wrapper_fragment(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    // Strip empty wrapper tags (`<div>`, `</div>`, `<span>`, `</span>`) to check if any real
    // content or self-contained elements remain.
    let mut rest = trimmed;
    let mut out = String::new();
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let Some(gt) = find_tag_end(rest, lt) else {
            out.push_str(&rest[lt..]);
            rest = "";
            break;
        };
        let tag = rest[lt + 1..gt].trim();
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_ascii_whitespace())
            .next()
            .unwrap_or("");
        if !name.eq_ignore_ascii_case("div") && !name.eq_ignore_ascii_case("span") {
            return false;
        }
        rest = &rest[gt + 1..];
    }
    out.push_str(rest);
    out.trim().is_empty()
}

fn strip_tags_and_unescape(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GlossaryNode, extract_yomitan_query_link, parse_glossary_blocks, preprocess_yomitan_html,
    };

    #[test]
    fn ruby_without_rp_gets_parentheses() {
        let raw = "<div><ruby>漢字<rt>かんじ</rt></ruby>の意味</div>";
        assert_eq!(
            preprocess_yomitan_html(raw),
            "<div><ruby>漢字<rp>（</rp><rt>かんじ</rt><rp>）</rp></ruby>の意味</div>"
        );
    }

    #[test]
    fn ruby_with_existing_rp_is_untouched() {
        let raw = "<ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp></ruby>";
        assert_eq!(preprocess_yomitan_html(raw), raw);
    }

    #[test]
    fn summary_gets_line_break() {
        let raw = "<details><summary>活用</summary><span>五段</span></details>";
        assert_eq!(
            preprocess_yomitan_html(raw),
            "<details><summary>活用</summary><br><span>五段</span></details>"
        );
    }

    #[test]
    fn extracts_yomitan_query_links() {
        assert_eq!(
            extract_yomitan_query_link("?query=%E9%A3%9F%E3%81%B9%E3%82%8B"),
            Some("食べる".to_string())
        );
        assert_eq!(
            extract_yomitan_query_link("?query=hello+world&wildcards=off"),
            Some("hello world".to_string())
        );
        assert_eq!(
            extract_yomitan_query_link("https://example.com/path"),
            None
        );
    }

    #[test]
    fn parses_wty_details_grammar_etymology_and_ol_examples() {
        let raw = r#"<div><div data-sc-content="preamble"><details data-sc-content="details-entry-Grammar"><summary data-sc-content="summary-entry">Grammar</summary><div data-sc-content="Grammar-content">sollen (aux haben)</div></details><details data-sc-content="details-entry-Etymology" open><summary>Etymology</summary><div>From Middle High German</div></details></div></div><ol lang="en"><li><div>should; ought<details><summary>2 examples</summary><div>Ich soll das machen.</div></details></div></li><li><div>to be recommended</div></li></ol><div data-sc-content="backlink"><a href="https://example.com">Wiktionary</a></div>"#;

        let nodes = parse_glossary_blocks(raw);
        assert_eq!(nodes.len(), 4);

        match &nodes[0] {
            GlossaryNode::Details {
                summary,
                open_by_default,
                children,
            } => {
                assert_eq!(summary, "Grammar");
                assert!(!open_by_default);
                assert_eq!(children.len(), 1);
            }
            other => panic!("expected Grammar Details, got {other:?}"),
        }

        match &nodes[1] {
            GlossaryNode::Details {
                summary,
                open_by_default,
                ..
            } => {
                assert_eq!(summary, "Etymology");
                assert!(*open_by_default);
            }
            other => panic!("expected Etymology Details, got {other:?}"),
        }

        match &nodes[2] {
            GlossaryNode::OrderedList(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].len(), 2);
                assert!(matches!(items[0][0], GlossaryNode::Html(_)));
                assert!(matches!(
                    &items[0][1],
                    GlossaryNode::Details { summary, .. } if summary == "2 examples"
                ));
                assert_eq!(items[1].len(), 1);
                assert!(matches!(items[1][0], GlossaryNode::Html(_)));
            }
            other => panic!("expected OrderedList, got {other:?}"),
        }

        assert!(matches!(
            &nodes[3],
            GlossaryNode::Html(h) if h.contains("Wiktionary")
        ));
    }

    #[test]
    fn fast_path_for_html_without_details() {
        let raw = "<ol><li>one</li><li>two</li></ol>";
        let nodes = parse_glossary_blocks(raw);
        assert_eq!(nodes, vec![GlossaryNode::Html(raw.to_string())]);
    }
}
