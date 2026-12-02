//! Generic CSS stylesheet, selector, and value parser for Yomitan dictionary styles.

use gpui_kit::{Hsla, Rgba};
use rapidhash::HashMapExt as _;

use crate::FastHashMap;

/// A compiled CSS stylesheet consisting of rules in source order.
#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<CssRule>,
    index: StyleIndex,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RuleBucketIndex {
    is_empty: bool,
    by_tag: FastHashMap<String, Vec<(usize, usize)>>,
    by_class: FastHashMap<String, Vec<(usize, usize)>>,
    by_attr: FastHashMap<String, Vec<(usize, usize)>>,
    universal: Vec<(usize, usize)>,
}

impl RuleBucketIndex {
    fn push(&mut self, sel: &ComplexSelector, rule_idx: usize, sel_idx: usize) {
        self.is_empty = false;
        let entry = (rule_idx, sel_idx);
        let Some((rightmost, _)) = sel.parts.last() else {
            self.universal.push(entry);
            return;
        };
        if let Some(tag) = &rightmost.tag {
            self.by_tag.entry(tag.clone()).or_default().push(entry);
        } else if let Some(cls) = rightmost.classes.first() {
            self.by_class.entry(cls.clone()).or_default().push(entry);
        } else if let Some(attr) = rightmost.attrs.first() {
            self.by_attr
                .entry(attr.name().to_string())
                .or_default()
                .push(entry);
        } else {
            self.universal.push(entry);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.is_empty
    }

    pub(crate) fn for_each_candidate(
        &self,
        tag: &str,
        classes: Option<&str>,
        attrs: &[(String, String)],
        is_open: bool,
        mut f: impl FnMut(usize, usize),
    ) {
        if self.is_empty {
            return;
        }
        for &(r, s) in &self.universal {
            f(r, s);
        }
        if let Some(list) = self.by_tag.get(tag) {
            for &(r, s) in list {
                f(r, s);
            }
        }
        if let Some(class_str) = classes {
            for cls in class_str.split_whitespace().filter(|c| !c.is_empty()) {
                if let Some(list) = self.by_class.get(cls) {
                    for &(r, s) in list {
                        f(r, s);
                    }
                }
            }
        }
        let mut saw_open = false;
        for (name, _) in attrs {
            if name == "open" {
                saw_open = true;
            }
            if let Some(list) = self.by_attr.get(name.as_str()) {
                for &(r, s) in list {
                    f(r, s);
                }
            }
        }
        if is_open && !saw_open && tag == "details" {
            if let Some(list) = self.by_attr.get("open") {
                for &(r, s) in list {
                    f(r, s);
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct StyleIndex {
    element: RuleBucketIndex,
    before: RuleBucketIndex,
    after: RuleBucketIndex,
    marker: RuleBucketIndex,
}

impl Default for StyleIndex {
    fn default() -> Self {
        Self {
            element: RuleBucketIndex {
                is_empty: true,
                by_tag: FastHashMap::new(),
                by_class: FastHashMap::new(),
                by_attr: FastHashMap::new(),
                universal: Vec::new(),
            },
            before: RuleBucketIndex {
                is_empty: true,
                by_tag: FastHashMap::new(),
                by_class: FastHashMap::new(),
                by_attr: FastHashMap::new(),
                universal: Vec::new(),
            },
            after: RuleBucketIndex {
                is_empty: true,
                by_tag: FastHashMap::new(),
                by_class: FastHashMap::new(),
                by_attr: FastHashMap::new(),
                universal: Vec::new(),
            },
            marker: RuleBucketIndex {
                is_empty: true,
                by_tag: FastHashMap::new(),
                by_class: FastHashMap::new(),
                by_attr: FastHashMap::new(),
                universal: Vec::new(),
            },
        }
    }
}

impl StyleIndex {
    fn build(rules: &[CssRule]) -> Self {
        let mut index = Self::default();
        for (rule_idx, rule) in rules.iter().enumerate() {
            for (sel_idx, sel) in rule.selectors.iter().enumerate() {
                let bucket = match sel.pseudo_element {
                    None => &mut index.element,
                    Some(PseudoElement::Before) => &mut index.before,
                    Some(PseudoElement::After) => &mut index.after,
                    Some(PseudoElement::Marker) => &mut index.marker,
                };
                bucket.push(sel, rule_idx, sel_idx);
            }
        }
        index
    }
}

impl Stylesheet {
    pub(crate) fn bucket(&self, pseudo: Option<PseudoElement>) -> &RuleBucketIndex {
        match pseudo {
            None => &self.index.element,
            Some(PseudoElement::Before) => &self.index.before,
            Some(PseudoElement::After) => &self.index.after,
            Some(PseudoElement::Marker) => &self.index.marker,
        }
    }
}

/// A single CSS rule with its parsed selector list and declarations.
#[derive(Clone, Debug)]
pub struct CssRule {
    pub selectors: Vec<ComplexSelector>,
    pub declarations: Vec<Declaration>,
    pub source_order: usize,
}

/// A single CSS declaration (`property: value [!important]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

/// A complex CSS selector stored left-to-right: `parts[i].1` is the combinator between
/// `parts[i].0` and `parts[i + 1].0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComplexSelector {
    pub parts: Vec<(CompoundSelector, Option<Combinator>)>,
    pub pseudo_element: Option<PseudoElement>,
    pub specificity: (u16, u16, u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<PseudoClass>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttrSelector {
    Exists(String),
    Exact(String, String),
    Prefix(String, String),
    Suffix(String, String),
    Contains(String, String),
}

impl AttrSelector {
    fn name(&self) -> &str {
        match self {
            Self::Exists(name)
            | Self::Exact(name, _)
            | Self::Prefix(name, _)
            | Self::Suffix(name, _)
            | Self::Contains(name, _) => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PseudoClass {
    Not(Box<CompoundSelector>),
    Is(Vec<ComplexSelector>),
    Lang(String),
    Has(Vec<RelativeSelector>),
    NthChild(usize),
    FirstChild,
    LastChild,
    Hover,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelativeSelector {
    pub combinator: Combinator,
    pub selector: ComplexSelector,
}

/// Theme-backed CSS custom properties exposed to Yomitan stylesheets.
#[derive(Clone, Copy, Debug)]
pub struct CssThemeVars {
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub link: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub root_font_size: f32,
}

impl Default for CssThemeVars {
    fn default() -> Self {
        Self {
            foreground: Rgba { r: 0.9, g: 0.9, b: 0.9, a: 1.0 }.into(),
            muted_foreground: Rgba { r: 0.55, g: 0.55, b: 0.55, a: 1.0 }.into(),
            link: Rgba { r: 0.1, g: 0.45, b: 0.91, a: 1.0 }.into(),
            accent: Rgba { r: 0.25, g: 0.25, b: 0.28, a: 1.0 }.into(),
            border: Rgba { r: 0.3, g: 0.3, b: 0.3, a: 1.0 }.into(),
            root_font_size: 14.0,
        }
    }
}

/// Parses a dictionary's raw `styles.css` into a [`Stylesheet`].
pub fn parse_stylesheet(raw_css: &str) -> Stylesheet {
    if raw_css.trim().is_empty() {
        return Stylesheet::default();
    }

    let stripped = strip_css_comments(raw_css);
    let bytes = stripped.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut rules = Vec::new();
    let mut source_order = 0usize;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        if bytes[i] == b'@' {
            i = skip_at_rule(&stripped, i);
            continue;
        }

        let Some((brace_pos, block_end)) = find_rule_block(&stripped, i) else {
            break;
        };

        let raw_selectors = &stripped[i..brace_pos];
        let raw_body = &stripped[brace_pos + 1..block_end];
        i = block_end + 1;

        let selectors = parse_selector_list(raw_selectors);
        if selectors.is_empty() {
            continue;
        }
        let declarations = parse_inline_declarations(raw_body);
        if declarations.is_empty() {
            continue;
        }

        rules.push(CssRule {
            selectors,
            declarations,
            source_order,
        });
        source_order += 1;
    }

    let index = StyleIndex::build(&rules);
    Stylesheet { rules, index }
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

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            if b == b'\\' && i + 1 < len {
                let next = input[i + 1..].chars().next().unwrap();
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            continue;
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn skip_at_rule(css: &str, start: usize) -> usize {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut quote: Option<u8> = None;
    let mut depth = 0usize;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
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
            b'{' => depth += 1,
            b'}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
            }
            b';' if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }

    len
}

fn find_rule_block(css: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut quote: Option<u8> = None;
    let mut open_brace = None;
    let mut depth = 0usize;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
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
            b'{' => {
                if depth == 0 {
                    open_brace = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        return open_brace.map(|open| (open, i));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    None
}

fn split_outside_parens_and_quotes(input: &str, delim: u8) -> Vec<&str> {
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

fn rfind_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .rev()
        .find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

pub fn parse_selector_list(raw: &str) -> Vec<ComplexSelector> {
    split_outside_parens_and_quotes(raw, b',')
        .into_iter()
        .filter_map(|s| parse_complex_selector(s.trim()))
        .collect()
}

pub fn parse_complex_selector(raw: &str) -> Option<ComplexSelector> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut parts: Vec<(CompoundSelector, Option<Combinator>)> = Vec::new();
    let mut pending_combinator: Option<Combinator> = None;
    let mut pseudo_element: Option<PseudoElement> = None;

    while i < len {
        let mut had_ws = false;
        while i < len && bytes[i].is_ascii_whitespace() {
            had_ws = true;
            i += 1;
        }
        if i >= len {
            break;
        }

        match bytes[i] {
            b'>' => {
                pending_combinator = Some(Combinator::Child);
                i += 1;
                continue;
            }
            b'+' => {
                pending_combinator = Some(Combinator::AdjacentSibling);
                i += 1;
                continue;
            }
            b'~' => {
                pending_combinator = Some(Combinator::GeneralSibling);
                i += 1;
                continue;
            }
            _ => {
                if had_ws && !parts.is_empty() && pending_combinator.is_none() {
                    pending_combinator = Some(Combinator::Descendant);
                }
            }
        }

        let (compound, pe, next_i) = parse_compound_selector(trimmed, i)?;
        if let Some(comb) = pending_combinator.take() {
            if let Some(last) = parts.last_mut() {
                last.1 = Some(comb);
            }
        }
        parts.push((compound, None));
        if pe.is_some() {
            pseudo_element = pe;
        }
        i = next_i;
    }

    if parts.is_empty() {
        return None;
    }

    let specificity = compute_specificity(&parts, pseudo_element);
    Some(ComplexSelector {
        parts,
        pseudo_element,
        specificity,
    })
}

fn parse_compound_selector(
    s: &str,
    start: usize,
) -> Option<(CompoundSelector, Option<PseudoElement>, usize)> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut compound = CompoundSelector::default();
    let mut pseudo_element: Option<PseudoElement> = None;
    let mut consumed_any = false;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() || matches!(b, b'>' | b'+' | b'~') {
            break;
        }

        consumed_any = true;
        match b {
            b'*' => {
                i += 1;
            }
            b'#' => {
                i += 1;
                let (ident, next) = read_ident(s, i);
                if ident.is_empty() {
                    return None;
                }
                compound.id = Some(ident.to_string());
                i = next;
            }
            b'.' => {
                i += 1;
                let (ident, next) = read_ident(s, i);
                if ident.is_empty() {
                    return None;
                }
                compound.classes.push(ident.to_string());
                i = next;
            }
            b'[' => {
                let Some((attr_sel, next)) = parse_attr_selector(s, i) else {
                    return None;
                };
                compound.attrs.push(attr_sel);
                i = next;
            }
            b':' => {
                if i + 1 < len && bytes[i + 1] == b':' {
                    i += 2;
                    let (pe_name, next) = read_ident(s, i);
                    pseudo_element = match pe_name.to_ascii_lowercase().as_str() {
                        "before" => Some(PseudoElement::Before),
                        "after" => Some(PseudoElement::After),
                        "marker" => Some(PseudoElement::Marker),
                        _ => None,
                    };
                    i = next;
                } else {
                    i += 1;
                    let (pc_name, next) = read_ident(s, i);
                    i = next;
                    let mut arg: Option<&str> = None;
                    if i < len && bytes[i] == b'(' {
                        let close = find_matching_paren(s, i)?;
                        arg = Some(&s[i + 1..close]);
                        i = close + 1;
                    }
                    let pc = parse_pseudo_class(pc_name, arg);
                    compound.pseudos.push(pc);
                }
            }
            _ => {
                let (tag, next) = read_ident(s, i);
                if tag.is_empty() {
                    return None;
                }
                compound.tag = Some(tag.to_ascii_lowercase());
                i = next;
            }
        }
    }

    if !consumed_any {
        return None;
    }

    Some((compound, pseudo_element, i))
}

fn read_ident(s: &str, start: usize) -> (&str, usize) {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            i += 1;
        } else {
            break;
        }
    }
    (&s[start..i], i)
}

fn find_matching_paren(s: &str, open_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = open_pos + 1;
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;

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
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }

    None
}

fn parse_attr_selector(s: &str, open_pos: usize) -> Option<(AttrSelector, usize)> {
    let bytes = s.as_bytes();
    let mut i = open_pos + 1;
    let mut quote: Option<u8> = None;
    let mut close_pos = None;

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
        } else if b == b']' {
            close_pos = Some(i);
            break;
        }
        i += 1;
    }

    let close = close_pos?;
    let inner = s[open_pos + 1..close].trim();
    if inner.is_empty() {
        return None;
    }

    for (op, ctor) in [
        ("^=", AttrSelector::Prefix as fn(String, String) -> AttrSelector),
        ("$=", AttrSelector::Suffix),
        ("*=", AttrSelector::Contains),
        ("=", AttrSelector::Exact),
    ] {
        if let Some((k, v)) = inner.split_once(op) {
            let attr_name = k.trim().to_ascii_lowercase();
            let val = unquote_css_string(v.trim());
            return Some((ctor(attr_name, val), close + 1));
        }
    }

    Some((AttrSelector::Exists(inner.to_ascii_lowercase()), close + 1))
}

fn unquote_css_string(v: &str) -> String {
    let t = v.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_pseudo_class(name: &str, arg: Option<&str>) -> PseudoClass {
    match name.to_ascii_lowercase().as_str() {
        "hover" => PseudoClass::Hover,
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "nth-child" => arg
            .and_then(|a| a.trim().parse::<usize>().ok())
            .map(PseudoClass::NthChild)
            .unwrap_or(PseudoClass::Unknown),
        "lang" => arg
            .map(|a| unquote_css_string(a).to_ascii_lowercase())
            .filter(|a| !a.is_empty())
            .map(PseudoClass::Lang)
            .unwrap_or(PseudoClass::Unknown),
        "not" => arg
            .and_then(|a| parse_compound_selector(a.trim(), 0))
            .map(|(c, _, _)| PseudoClass::Not(Box::new(c)))
            .unwrap_or(PseudoClass::Unknown),
        "is" | "where" => {
            let list = arg.map(parse_selector_list).unwrap_or_default();
            if list.is_empty() {
                PseudoClass::Unknown
            } else {
                PseudoClass::Is(list)
            }
        }
        "has" => {
            let list = arg.map(parse_relative_selector_list).unwrap_or_default();
            if list.is_empty() {
                PseudoClass::Unknown
            } else {
                PseudoClass::Has(list)
            }
        }
        _ => PseudoClass::Unknown,
    }
}

fn parse_relative_selector_list(raw: &str) -> Vec<RelativeSelector> {
    split_outside_parens_and_quotes(raw, b',')
        .into_iter()
        .filter_map(|item| {
            let t = item.trim();
            if t.is_empty() {
                return None;
            }
            let (comb, rest) = if let Some(r) = t.strip_prefix('>') {
                (Combinator::Child, r.trim())
            } else if let Some(r) = t.strip_prefix('+') {
                (Combinator::AdjacentSibling, r.trim())
            } else if let Some(r) = t.strip_prefix('~') {
                (Combinator::GeneralSibling, r.trim())
            } else {
                (Combinator::Descendant, t)
            };
            parse_complex_selector(rest).map(|selector| RelativeSelector {
                combinator: comb,
                selector,
            })
        })
        .collect()
}

fn compound_specificity(c: &CompoundSelector) -> (u16, u16, u16) {
    let mut a = if c.id.is_some() { 1 } else { 0 };
    let mut b = (c.classes.len() + c.attrs.len()) as u16;
    let mut d = if c.tag.is_some() { 1 } else { 0 };

    for p in &c.pseudos {
        match p {
            PseudoClass::Not(inner) => {
                let (ia, ib, id) = compound_specificity(inner);
                a += ia;
                b += ib;
                d += id;
            }
            PseudoClass::Is(list) => {
                if let Some((ia, ib, id)) = list.iter().map(|s| s.specificity).max() {
                    a += ia;
                    b += ib;
                    d += id;
                }
            }
            PseudoClass::Has(list) => {
                if let Some((ia, ib, id)) = list.iter().map(|r| r.selector.specificity).max() {
                    a += ia;
                    b += ib;
                    d += id;
                }
            }
            PseudoClass::Unknown => {}
            _ => b += 1,
        }
    }

    (a, b, d)
}

fn compute_specificity(
    parts: &[(CompoundSelector, Option<Combinator>)],
    pseudo_element: Option<PseudoElement>,
) -> (u16, u16, u16) {
    let mut total = (0u16, 0u16, if pseudo_element.is_some() { 1 } else { 0 });
    for (c, _) in parts {
        let (a, b, d) = compound_specificity(c);
        total.0 += a;
        total.1 += b;
        total.2 += d;
    }
    total
}

/// Recursively resolves `var(--name)` and `var(--name, fallback)` expressions against theme vars.
pub fn resolve_vars(value: &str, theme: &CssThemeVars) -> String {
    resolve_vars_depth(value, theme, 0)
}

fn resolve_vars_depth(value: &str, theme: &CssThemeVars, depth: usize) -> String {
    if depth > 8 || !value.contains("var(") {
        return value.to_string();
    }

    let mut out = String::with_capacity(value.len());
    let mut rest = value;

    while let Some(pos) = find_ascii_ignore_case(rest, "var(") {
        out.push_str(&rest[..pos]);
        let paren_start = pos + 3;
        if let Some(close) = find_matching_paren(rest, paren_start) {
            let inner = &rest[paren_start + 1..close];
            let (name, fallback) = split_var_args(inner);
            let resolved = match resolve_known_var(name, theme) {
                Some(v) => v,
                None => fallback
                    .map(|fb| resolve_vars_depth(fb.trim(), theme, depth + 1))
                    .unwrap_or_default(),
            };
            out.push_str(&resolved);
            rest = &rest[close + 1..];
        } else {
            out.push_str(&rest[pos..]);
            return out;
        }
    }

    out.push_str(rest);
    out
}

fn split_var_args(inner: &str) -> (&str, Option<&str>) {
    let parts = split_outside_parens_and_quotes(inner, b',');
    if parts.len() <= 1 {
        (inner.trim(), None)
    } else {
        let name = parts[0].trim();
        let comma_pos = inner.find(',').unwrap();
        (name, Some(inner[comma_pos + 1..].trim()))
    }
}

fn resolve_known_var(name: &str, theme: &CssThemeVars) -> Option<String> {
    match name {
        "--text-color" | "--fg" => Some(hsla_to_css_rgba(theme.foreground)),
        "--text-color-light3" | "--text-color-light4" | "--checkbox-disabled-color" => {
            Some(hsla_to_css_rgba(theme.muted_foreground))
        }
        "--link-color" => Some(hsla_to_css_rgba(theme.link)),
        "--notification-background-color-lighter" => Some(hsla_to_css_rgba(theme.accent)),
        "--font-size-no-units" => Some(format!("{}", theme.root_font_size)),
        "--list-padding2" => Some("1.4em".to_string()),
        _ => None,
    }
}

fn hsla_to_css_rgba(hsla: Hsla) -> String {
    let rgba: Rgba = hsla.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgba({r}, {g}, {b}, {:.3})", rgba.a.clamp(0.0, 1.0))
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// Parses a CSS color value (`#hex`, `rgb()`, `rgba()`, named, `var()`, `color-mix()`, `currentcolor`).
pub fn parse_color(value: &str, theme: &CssThemeVars, current_color: Hsla) -> Option<Hsla> {
    let resolved = resolve_vars(value.trim(), theme);
    let t = resolved.trim();
    if t.is_empty() {
        return None;
    }

    let lower = t.to_ascii_lowercase();
    match lower.as_str() {
        "inherit" | "currentcolor" => return Some(current_color),
        "transparent" => {
            return Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }.into());
        }
        "white" => return Some(Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }.into()),
        "black" => return Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }.into()),
        "lime" => return Some(Rgba { r: 0.0, g: 1.0, b: 0.0, a: 1.0 }.into()),
        "red" => return Some(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into()),
        "green" => return Some(Rgba { r: 0.0, g: 0.502, b: 0.0, a: 1.0 }.into()),
        "blue" => return Some(Rgba { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }.into()),
        "gray" | "grey" => return Some(Rgba { r: 0.502, g: 0.502, b: 0.502, a: 1.0 }.into()),
        "yellow" => return Some(Rgba { r: 1.0, g: 1.0, b: 0.0, a: 1.0 }.into()),
        "orange" => return Some(Rgba { r: 1.0, g: 0.647, b: 0.0, a: 1.0 }.into()),
        "purple" => return Some(Rgba { r: 0.502, g: 0.0, b: 0.502, a: 1.0 }.into()),
        _ => {}
    }

    if let Some(hex) = t.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    if lower.starts_with("rgb(") || lower.starts_with("rgba(") {
        let open = t.find('(')?;
        let close = find_matching_paren(t, open)?;
        return parse_rgb_fn(&t[open + 1..close]);
    }

    if lower.starts_with("color-mix(") {
        let open = t.find('(')?;
        let close = find_matching_paren(t, open)?;
        return parse_color_mix(&t[open + 1..close], theme, current_color);
    }

    None
}

fn parse_hex_color(hex: &str) -> Option<Hsla> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (r, g, b, a) = match hex.len() {
        3 => (
            u8::from_str_radix(&hex[0..1], 16).ok()? * 17,
            u8::from_str_radix(&hex[1..2], 16).ok()? * 17,
            u8::from_str_radix(&hex[2..3], 16).ok()? * 17,
            255,
        ),
        4 => (
            u8::from_str_radix(&hex[0..1], 16).ok()? * 17,
            u8::from_str_radix(&hex[1..2], 16).ok()? * 17,
            u8::from_str_radix(&hex[2..3], 16).ok()? * 17,
            u8::from_str_radix(&hex[3..4], 16).ok()? * 17,
        ),
        6 => (
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
            255,
        ),
        8 => (
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
            u8::from_str_radix(&hex[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    Some(
        Rgba {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
        .into(),
    )
}

fn parse_rgb_fn(inner: &str) -> Option<Hsla> {
    let (rgb_part, alpha_opt) = if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            (parts, None)
        } else if parts.len() == 4 {
            let a = parse_alpha(parts[3])?;
            (parts[..3].to_vec(), Some(a))
        } else {
            return None;
        }
    } else {
        let (left, right) = inner
            .split_once('/')
            .map(|(l, r)| (l, Some(r.trim())))
            .unwrap_or((inner, None));
        let parts: Vec<&str> = left.split_whitespace().collect();
        if parts.len() != 3 {
            return None;
        }
        let a = right.and_then(parse_alpha);
        (parts, a)
    };

    let r = parse_channel(rgb_part[0])?;
    let g = parse_channel(rgb_part[1])?;
    let b = parse_channel(rgb_part[2])?;
    let a = alpha_opt.unwrap_or(1.0).clamp(0.0, 1.0);
    Some(Rgba { r, g, b, a }.into())
}

fn parse_channel(tok: &str) -> Option<f32> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        Some((pct.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))
    } else {
        Some((t.parse::<f32>().ok()? / 255.0).clamp(0.0, 1.0))
    }
}

fn parse_alpha(tok: &str) -> Option<f32> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        Some((pct.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))
    } else {
        Some(t.parse::<f32>().ok()?.clamp(0.0, 1.0))
    }
}

fn parse_color_mix(inner: &str, theme: &CssThemeVars, current_color: Hsla) -> Option<Hsla> {
    let args = split_outside_parens_and_quotes(inner, b',');
    if args.len() != 3 {
        return None;
    }

    let (c1, p1) = parse_color_mix_stop(args[1].trim(), theme, current_color)?;
    let (c2, p2) = parse_color_mix_stop(args[2].trim(), theme, current_color)?;

    let (w1, w2) = match (p1, p2) {
        (Some(a), Some(b)) => {
            let sum = a + b;
            if sum <= 0.0 {
                return None;
            }
            (a / sum, b / sum)
        }
        (Some(a), None) => {
            let a = a.clamp(0.0, 1.0);
            (a, 1.0 - a)
        }
        (None, Some(b)) => {
            let b = b.clamp(0.0, 1.0);
            (1.0 - b, b)
        }
        (None, None) => (0.5, 0.5),
    };

    let r1: Rgba = c1.into();
    let r2: Rgba = c2.into();
    let a = (r1.a * w1 + r2.a * w2).clamp(0.0, 1.0);
    if a <= 0.0001 {
        return Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }.into());
    }
    let r = ((r1.r * r1.a * w1 + r2.r * r2.a * w2) / a).clamp(0.0, 1.0);
    let g = ((r1.g * r1.a * w1 + r2.g * r2.a * w2) / a).clamp(0.0, 1.0);
    let b = ((r1.b * r1.a * w1 + r2.b * r2.a * w2) / a).clamp(0.0, 1.0);
    Some(Rgba { r, g, b, a }.into())
}

fn parse_color_mix_stop(
    stop: &str,
    theme: &CssThemeVars,
    current_color: Hsla,
) -> Option<(Hsla, Option<f32>)> {
    let trimmed = stop.trim();
    // Check if trailing whitespace-separated token is a percentage
    if let Some(last_ws) = trimmed.rfind(|c: char| c.is_ascii_whitespace()) {
        // Only treat as trailing percentage if outside parens
        let before = trimmed[..last_ws].trim();
        let tail = trimmed[last_ws + 1..].trim();
        let open_parens = before.matches('(').count();
        let close_parens = before.matches(')').count();
        if open_parens == close_parens {
            if let Some(pct) = parse_percent(tail) {
                let c = parse_color(before, theme, current_color)?;
                return Some((c, Some(pct)));
            }
        }
    }

    let c = parse_color(trimmed, theme, current_color)?;
    Some((c, None))
}

/// Parses a CSS percentage (`"50%"` -> `Some(0.5)`).
pub fn parse_percent(value: &str) -> Option<f32> {
    let t = value.trim();
    let num = t.strip_suffix('%')?.trim().parse::<f32>().ok()?;
    Some(num / 100.0)
}

/// Parses a CSS length (`0`, `px`, `em`, `rem`, `calc(...)`) into pixels.
pub fn parse_length_px(
    value: &str,
    current_em: f32,
    root_rem: f32,
    theme: &CssThemeVars,
) -> Option<f32> {
    let resolved = resolve_vars(value.trim(), theme);
    let t = resolved.trim();
    if t.is_empty() {
        return None;
    }

    if let Some(inner) = strip_ci_func(t, "calc") {
        return eval_calc_expr(inner, current_em, root_rem, theme);
    }

    if t == "0" {
        return Some(0.0);
    }
    let lower = t.to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix("rem") {
        return Some(num.trim().parse::<f32>().ok()? * root_rem);
    }
    if let Some(num) = lower.strip_suffix("em") {
        return Some(num.trim().parse::<f32>().ok()? * current_em);
    }
    if let Some(num) = lower.strip_suffix("px") {
        return num.trim().parse::<f32>().ok();
    }
    lower.parse::<f32>().ok()
}

fn strip_ci_func<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    if s.len() < name.len() + 2 {
        return None;
    }
    if !s[..name.len()].eq_ignore_ascii_case(name) {
        return None;
    }
    if !s[name.len()..].starts_with('(') || !s.ends_with(')') {
        return None;
    }
    Some(&s[name.len() + 1..s.len() - 1])
}

fn eval_calc_expr(expr: &str, current_em: f32, root_rem: f32, theme: &CssThemeVars) -> Option<f32> {
    let tokens = tokenize_calc(expr)?;
    let mut pos = 0usize;
    let val = parse_calc_add_sub(&tokens, &mut pos, current_em, root_rem, theme)?;
    if pos == tokens.len() {
        Some(val)
    } else {
        None
    }
}

#[derive(Debug)]
enum CalcTok {
    Atom(String),
    Op(char),
    LParen,
    RParen,
}

fn tokenize_calc(expr: &str) -> Option<Vec<CalcTok>> {
    let mut toks = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'(' => {
                toks.push(CalcTok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(CalcTok::RParen);
                i += 1;
            }
            b'+' | b'*' | b'/' => {
                toks.push(CalcTok::Op(b as char));
                i += 1;
            }
            b'-' => {
                // Binary minus if preceded by whitespace or atom/rparen and followed by whitespace
                let is_unary = toks.is_empty()
                    || matches!(toks.last(), Some(CalcTok::Op(_) | CalcTok::LParen));
                if is_unary {
                    let start = i;
                    i += 1;
                    while i < bytes.len()
                        && !bytes[i].is_ascii_whitespace()
                        && !matches!(bytes[i], b'(' | b')' | b'+' | b'*' | b'/')
                    {
                        i += 1;
                    }
                    toks.push(CalcTok::Atom(expr[start..i].to_string()));
                } else {
                    toks.push(CalcTok::Op('-'));
                    i += 1;
                }
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'(' | b')' | b'+' | b'*' | b'/')
                {
                    if bytes[i] == b'-' && i > start {
                        // keep e.g. 1px-2px? In CSS +/- must have spaces, so stop if standalone
                    }
                    i += 1;
                }
                toks.push(CalcTok::Atom(expr[start..i].to_string()));
            }
        }
    }
    Some(toks)
}

fn parse_calc_add_sub(
    toks: &[CalcTok],
    pos: &mut usize,
    current_em: f32,
    root_rem: f32,
    theme: &CssThemeVars,
) -> Option<f32> {
    let mut left = parse_calc_mul_div(toks, pos, current_em, root_rem, theme)?;
    while *pos < toks.len() {
        match toks[*pos] {
            CalcTok::Op('+') => {
                *pos += 1;
                left += parse_calc_mul_div(toks, pos, current_em, root_rem, theme)?;
            }
            CalcTok::Op('-') => {
                *pos += 1;
                left -= parse_calc_mul_div(toks, pos, current_em, root_rem, theme)?;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_calc_mul_div(
    toks: &[CalcTok],
    pos: &mut usize,
    current_em: f32,
    root_rem: f32,
    theme: &CssThemeVars,
) -> Option<f32> {
    let mut left = parse_calc_primary(toks, pos, current_em, root_rem, theme)?;
    while *pos < toks.len() {
        match toks[*pos] {
            CalcTok::Op('*') => {
                *pos += 1;
                left *= parse_calc_primary(toks, pos, current_em, root_rem, theme)?;
            }
            CalcTok::Op('/') => {
                *pos += 1;
                let rhs = parse_calc_primary(toks, pos, current_em, root_rem, theme)?;
                if rhs.abs() < f32::EPSILON {
                    return None;
                }
                left /= rhs;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_calc_primary(
    toks: &[CalcTok],
    pos: &mut usize,
    current_em: f32,
    root_rem: f32,
    theme: &CssThemeVars,
) -> Option<f32> {
    let tok = toks.get(*pos)?;
    match tok {
        CalcTok::LParen => {
            *pos += 1;
            let val = parse_calc_add_sub(toks, pos, current_em, root_rem, theme)?;
            match toks.get(*pos) {
                Some(CalcTok::RParen) => {
                    *pos += 1;
                    Some(val)
                }
                _ => None,
            }
        }
        CalcTok::Atom(s) => {
            *pos += 1;
            parse_length_px(s, current_em, root_rem, theme)
        }
        _ => None,
    }
}

/// Parses a single CSS quoted string literal (`"▸"` -> `Some("▸")`).
pub fn parse_css_string(value: &str) -> Option<String> {
    let t = value.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        Some(t[1..t.len() - 1].to_string())
    } else {
        None
    }
}

/// Evaluates a CSS `content` property value (string literals and `counter(name)` calls).
pub fn parse_content_value(value: &str, counters: &FastHashMap<String, i32>) -> Option<String> {
    let t = value.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("normal") {
        return None;
    }

    let mut out = String::new();
    let bytes = t.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let start = i;
            while i < len && bytes[i] != q {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push_str(&t[start..i]);
            if i < len {
                i += 1;
            }
            continue;
        }

        if t[i..].to_ascii_lowercase().starts_with("counter(") {
            let open = i + "counter".len();
            let close = find_matching_paren(t, open)?;
            let arg = t[open + 1..close].trim();
            let counter_name = arg.split(',').next().unwrap_or(arg).trim();
            let val = counters.get(counter_name).copied().unwrap_or(0);
            out.push_str(&val.to_string());
            i = close + 1;
            continue;
        }

        // Unknown token in content
        return None;
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_complex_selectors_and_pseudo_elements() {
        let css = r#"
/* comment */
@supports selector(::details-content) {
    div[data-sc-content="preamble"] { display: grid; }
}
div[data-sc-content="tags"]:has(> span:nth-child(4)) {
    display: block;
    margin-bottom: 0.15em;
}
ol[data-sc-content="glosses"] > li > div:is(:lang(ja), :lang(zh)) {
    font-size: 1.2em;
}
details[data-sc-content="details-entry-examples"] > summary::before {
    content: "▸";
    color: var(--link-color, #1a73e8);
}
summary[data-sc-content="summary-entry"] ~ div {
    margin: 0.5em 0;
}
"#;
        let sheet = parse_stylesheet(css);
        assert_eq!(sheet.rules.len(), 4);

        let r0 = &sheet.rules[0];
        assert_eq!(r0.selectors.len(), 1);
        assert!(matches!(
            r0.selectors[0].parts[0].0.pseudos[0],
            PseudoClass::Has(_)
        ));

        let r1 = &sheet.rules[1];
        assert_eq!(r1.selectors[0].parts.len(), 3);
        assert_eq!(r1.selectors[0].parts[0].1, Some(Combinator::Child));
        assert_eq!(r1.selectors[0].parts[1].1, Some(Combinator::Child));
        assert!(matches!(
            r1.selectors[0].parts[2].0.pseudos[0],
            PseudoClass::Is(_)
        ));

        let r2 = &sheet.rules[2];
        assert_eq!(r2.selectors[0].pseudo_element, Some(PseudoElement::Before));

        let r3 = &sheet.rules[3];
        assert_eq!(r3.selectors[0].parts[0].1, Some(Combinator::GeneralSibling));
    }

    #[test]
    fn parses_colors_vars_calc_and_content() {
        let theme = CssThemeVars::default();
        let fg = theme.foreground;

        assert!(parse_color("rgba(91, 192, 222, 0.25)", &theme, fg).is_some());
        assert!(parse_color("color-mix(in srgb, var(--text-color, #333) 5%, transparent)", &theme, fg).is_some());
        assert!(parse_color("var(--link-color, #1a73e8)", &theme, fg).is_some());

        let px_val = parse_length_px("calc(3em / var(--font-size-no-units, 14))", 14.0, 14.0, &theme)
            .expect("calc should resolve");
        assert!((px_val - 3.0).abs() < 0.01);

        let mut counters = FastHashMap::new();
        counters.insert("gloss".to_string(), 3);
        assert_eq!(
            parse_content_value("counter(gloss) \".\"", &counters).as_deref(),
            Some("3.")
        );
    }
}
