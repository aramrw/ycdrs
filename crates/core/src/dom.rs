//! Pure-Rust lightweight HTML DOM parser for Yomitan glossary definitions.

/// A single CSS declaration (`property: value [!important]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

/// Splits `input` on ASCII delimiter `delim` when outside quotes, parentheses, and brackets.
pub fn split_outside_parens_and_quotes(input: &str, delim: u8) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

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

        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' if paren_depth > 0 => paren_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' if bracket_depth > 0 => bracket_depth -= 1,
            c if c == delim && paren_depth == 0 && bracket_depth == 0 => {
                out.push(&input[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }

    out.push(&input[start..]);
    out
}

/// Searches `haystack` from the right for an ASCII case-insensitive match of `needle`.
pub fn rfind_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .rev()
        .find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Parses a semicolon-separated declaration list (from a rule body or inline `style="..."`).
pub fn parse_inline_declarations(style_attr: &str) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    for raw_decl in split_outside_parens_and_quotes(style_attr, b';') {
        let trimmed = raw_decl.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((prop_raw, val_raw)) = trimmed.split_once(':') else {
            continue;
        };
        let property = prop_raw.trim().to_ascii_lowercase();
        if property.is_empty() {
            continue;
        }
        let mut val = val_raw.trim();
        let mut important = false;
        if let Some(idx) = rfind_ascii_ignore_case(val, "!important") {
            let after = val[idx + "!important".len()..].trim();
            if after.is_empty() {
                important = true;
                val = val[..idx].trim();
            }
        }
        if !val.is_empty() {
            declarations.push(Declaration {
                property,
                value: val.to_string(),
                important,
            });
        }
    }
    declarations
}

/// A node in a parsed HTML glossary fragment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomNode {
    Element(ElementNode),
    Text(String),
}

/// An HTML element with lowercase tag/attribute names and child nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementNode {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub inline_decls: Vec<Declaration>,
    pub children: Vec<DomNode>,
}

impl ElementNode {
    /// Returns the attribute value for `name` (case-insensitive), if present.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Returns `true` if attribute `name` (case-insensitive) is present on this element.
    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    /// Iterates over CSS classes in the `class` attribute.
    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class")
            .unwrap_or("")
            .split_whitespace()
            .filter(|s| !s.is_empty())
    }

    /// Returns the element's `lang` attribute, if present.
    pub fn lang(&self) -> Option<&str> {
        self.attr("lang")
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "br" | "img" | "hr" | "wbr" | "input" | "meta" | "link" | "area" | "base" | "col"
            | "embed" | "param" | "source" | "track"
    )
}

/// Parses an HTML fragment into a tree of [`DomNode`]s.
pub fn parse_html(input: &str) -> Vec<DomNode> {
    if input.is_empty() {
        return Vec::new();
    }

    let mut roots: Vec<DomNode> = Vec::new();
    let mut stack: Vec<ElementNode> = Vec::new();

    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let text = decode_html_entities(&input[start..i]);
            if !text.is_empty() {
                push_node(&mut roots, &mut stack, DomNode::Text(text));
            }
            continue;
        }

        // Comment: <!-- ... -->
        if input[i..].starts_with("<!--") {
            if let Some(rel_end) = input[i + 4..].find("-->") {
                i = i + 4 + rel_end + 3;
            } else {
                break;
            }
            continue;
        }

        // Doctype / declaration / processing instruction: <!...> or <?...>
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            if let Some(gt) = find_tag_end(input, i) {
                i = gt + 1;
            } else {
                break;
            }
            continue;
        }

        // Closing tag: </tag>
        if i + 1 < len && bytes[i + 1] == b'/' {
            let Some(gt) = find_tag_end(input, i) else {
                break;
            };
            let tag_name = input[i + 2..gt].trim().to_ascii_lowercase();
            i = gt + 1;
            if let Some(match_pos) = stack.iter().rposition(|el| el.tag == tag_name) {
                while stack.len() > match_pos {
                    let closed = stack.pop().unwrap();
                    push_node(&mut roots, &mut stack, DomNode::Element(closed));
                }
            }
            continue;
        }

        // Opening tag: <tag ...>
        let Some(gt) = find_tag_end(input, i) else {
            // Stray '<' treated as text
            let text = decode_html_entities(&input[i..]);
            if !text.is_empty() {
                push_node(&mut roots, &mut stack, DomNode::Text(text));
            }
            break;
        };

        let raw_tag = &input[i + 1..gt];
        i = gt + 1;

        let trimmed = raw_tag.trim_end();
        let self_closing = trimmed.ends_with('/');
        let core = if self_closing {
            trimmed[..trimmed.len() - 1].trim_end()
        } else {
            trimmed
        };

        let Some(first_ch) = core.chars().next() else {
            continue;
        };
        if !first_ch.is_ascii_alphabetic() {
            continue;
        }

        let name_end = core
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(core.len());
        let tag_name = core[..name_end].to_ascii_lowercase();
        let attr_str = &core[name_end..];
        let attrs = parse_attrs(attr_str);
        let inline_decls = attrs
            .iter()
            .find(|(k, _)| k == "style")
            .map(|(_, v)| parse_inline_declarations(v))
            .unwrap_or_default();

        let elem = ElementNode {
            tag: tag_name.clone(),
            attrs,
            inline_decls,
            children: Vec::new(),
        };

        if self_closing || is_void_tag(&tag_name) {
            push_node(&mut roots, &mut stack, DomNode::Element(elem));
        } else if tag_name == "style" || tag_name == "script" {
            // Skip raw style/script body inside HTML if present
            let close_pat = format!("</{tag_name}>");
            if let Some(rel) = find_ascii_ignore_case(&input[i..], &close_pat) {
                i += rel + close_pat.len();
            } else {
                i = len;
            }
        } else {
            stack.push(elem);
        }
    }

    while let Some(elem) = stack.pop() {
        push_node(&mut roots, &mut stack, DomNode::Element(elem));
    }

    roots
}

fn push_node(roots: &mut Vec<DomNode>, stack: &mut [ElementNode], node: DomNode) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
    } else {
        roots.push(node);
    }
}

fn find_tag_end(s: &str, open_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = open_pos + 1;
    let mut quote: Option<u8> = None;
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

fn parse_attrs(attr_str: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = attr_str.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = attr_str[name_start..i].to_ascii_lowercase();
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != q {
                    i += 1;
                }
                let raw_val = &attr_str[val_start..i];
                if i < len {
                    i += 1;
                }
                attrs.push((name, decode_html_entities(raw_val)));
            } else {
                let val_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let raw_val = &attr_str[val_start..i];
                attrs.push((name, decode_html_entities(raw_val)));
            }
        } else if !name.is_empty() {
            attrs.push((name, String::new()));
        }
    }

    attrs
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// Decodes standard named and numeric HTML character entities.
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = bytes[i + 1..].iter().take(12).position(|&b| b == b';') {
                let entity = &input[i + 1..i + 1 + semi_rel];
                if let Some(decoded) = decode_entity_name(entity) {
                    out.push_str(&decoded);
                    i += semi_rel + 2;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn decode_entity_name(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" | "#39" | "#x27" | "#X27" => Some("'".to_string()),
        "nbsp" | "#160" | "#xa0" | "#xA0" => Some("\u{00A0}".to_string()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            let ch = char::from_u32(code)?;
            Some(ch.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            let ch = char::from_u32(code)?;
            Some(ch.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_details_data_sc_br_and_entities() {
        let html = r#"<div><div data-sc-content="preamble"><details open data-sc-content="details-entry-Grammar"><summary data-sc-content="summary-entry">Grammar</summary><div data-sc-content="Grammar-content" style="color: #777;">line 1 &amp; &quot;2&quot;<br>line 3</div></details></div></div>"#;
        let nodes = parse_html(html);
        assert_eq!(nodes.len(), 1);
        let DomNode::Element(root) = &nodes[0] else {
            panic!("expected root div");
        };
        assert_eq!(root.tag, "div");
        let DomNode::Element(preamble) = &root.children[0] else {
            panic!("expected preamble div");
        };
        assert_eq!(preamble.attr("data-sc-content"), Some("preamble"));
        let DomNode::Element(details) = &preamble.children[0] else {
            panic!("expected details");
        };
        assert!(details.has_attr("open"));
        assert_eq!(details.attr("open"), Some(""));
        assert_eq!(details.children.len(), 2);

        let DomNode::Element(content) = &details.children[1] else {
            panic!("expected Grammar-content");
        };
        assert_eq!(content.attr("style"), Some("color: #777;"));
        assert_eq!(content.children.len(), 3);
        assert_eq!(content.children[0], DomNode::Text("line 1 & \"2\"".to_string()));
        assert!(matches!(&content.children[1], DomNode::Element(e) if e.tag == "br"));
        assert_eq!(content.children[2], DomNode::Text("line 3".to_string()));
    }

    #[test]
    fn handles_unclosed_and_void_tags() {
        let html = r#"<ol lang="en"><li><img src="x.png" alt="a &lt; b">text"#;
        let nodes = parse_html(html);
        assert_eq!(nodes.len(), 1);
        let DomNode::Element(ol) = &nodes[0] else {
            panic!("expected ol");
        };
        assert_eq!(ol.lang(), Some("en"));
        let DomNode::Element(li) = &ol.children[0] else {
            panic!("expected li");
        };
        assert_eq!(li.children.len(), 2);
        let DomNode::Element(img) = &li.children[0] else {
            panic!("expected img");
        };
        assert_eq!(img.tag, "img");
        assert_eq!(img.attr("alt"), Some("a < b"));
        assert_eq!(li.children[1], DomNode::Text("text".to_string()));
    }
}
