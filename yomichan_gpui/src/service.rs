use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use arc_swap::ArcSwapOption;
use gpui_kit::Global;
use parking_lot::RwLock;
use rapidhash::HashMapExt as _;
use yomichan_rs::settings::core::SearchResolution;
use yomichan_rs::{SearchSegment, TermDictionaryEntry, Yomichan};

use crate::FastHashMap;
use crate::css::{DomNode, Stylesheet, parse_html, parse_stylesheet};

/// Maximum number of characters sliced from the hovered cursor position for scanning.
const MAX_SCAN_CHARS: usize = 48;

/// Compiled dictionary stylesheet map keyed by dictionary title.
pub type StylesheetMap = FastHashMap<String, Arc<Stylesheet>>;

struct CachedStylesheets {
    compiled: Arc<StylesheetMap>,
    raw: Arc<HashMap<String, String>>,
}

/// Thread-safe handle to a [`Yomichan`] engine instance registered as a GPUI global.
#[derive(Clone)]
pub struct SharedYomichan(
    pub Arc<RwLock<Yomichan>>,
    Arc<ArcSwapOption<CachedStylesheets>>,
);

impl Global for SharedYomichan {}

impl SharedYomichan {
    /// Opens or initializes a `.ycd` database at `path`.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let ycd = Yomichan::new(path)?;
        Ok(Self(
            Arc::new(RwLock::new(ycd)),
            Arc::new(ArcSwapOption::empty()),
        ))
    }

    /// Wraps an existing [`Yomichan`] instance.
    pub fn from_yomichan(ycd: Yomichan) -> Self {
        Self(
            Arc::new(RwLock::new(ycd)),
            Arc::new(ArcSwapOption::empty()),
        )
    }

    /// Returns the name of the currently active profile (falling back to `"Default"`).
    pub fn active_profile_name(&self) -> String {
        let guard = self.0.read();
        let opts_ptr = guard.options();
        let opts = opts_ptr.read();
        opts.profiles
            .get_index(opts.current_profile)
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| crate::drafts::DEFAULT_PROFILE.to_string())
    }

    fn load_stylesheets_cache(&self) -> Arc<CachedStylesheets> {
        if let Some(cached) = self.1.load_full() {
            return cached;
        }
        let raw_styles = self.0.read().dictionary_styles().unwrap_or_default();
        let mut compiled = StylesheetMap::with_capacity(raw_styles.len());
        for (title, raw_css) in &raw_styles {
            compiled.insert(title.clone(), Arc::new(parse_stylesheet(raw_css)));
        }
        let cached = Arc::new(CachedStylesheets {
            compiled: Arc::new(compiled),
            raw: Arc::new(raw_styles),
        });
        self.1.store(Some(Arc::clone(&cached)));
        cached
    }

    /// Loads and compiles every dictionary's `styles.css` from the database into [`Stylesheet`]s,
    /// returning a cached lock-free snapshot until [`Self::invalidate_stylesheets`] is called.
    pub fn load_compiled_stylesheets(&self) -> Arc<StylesheetMap> {
        Arc::clone(&self.load_stylesheets_cache().compiled)
    }

    /// Loads every dictionary's raw `styles.css` from the database,
    /// returning a cached lock-free snapshot until [`Self::invalidate_stylesheets`] is called.
    pub fn load_raw_stylesheets(&self) -> Arc<HashMap<String, String>> {
        Arc::clone(&self.load_stylesheets_cache().raw)
    }

    /// Invalidates the compiled stylesheet cache (call after importing or removing dictionaries).
    pub fn invalidate_stylesheets(&self) {
        self.1.store(None);
    }
}

/// Normalized result of a dictionary lookup for UI consumption.
#[derive(Clone, Debug, Default)]
pub struct LookupOutcome {
    pub query: String,
    pub matched_text: String,
    pub matched_byte_len: usize,
    pub entries: Vec<TermDictionaryEntry>,
    pub segments: Vec<SearchSegment>,
    /// Pre-parsed glossary DOM trees indexed as `[entry_idx][def_idx][group_idx]`.
    pub parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
}

/// Pre-parses glossary HTML fragments for a slice of [`TermDictionaryEntry`] items.
pub fn parse_outcome_doms(
    entries: &[TermDictionaryEntry],
) -> Arc<Vec<Vec<Vec<Vec<DomNode>>>>> {
    let parsed = entries
        .iter()
        .map(|entry| {
            entry
                .definitions
                .iter()
                .map(|def| {
                    def.entries
                        .iter()
                        .map(|group| {
                            let raw = group.as_html();
                            if raw.trim().is_empty() {
                                Vec::new()
                            } else {
                                parse_html(raw)
                            }
                        })
                        .collect()
                })
                .collect()
        })
        .collect();
    Arc::new(parsed)
}

impl LookupOutcome {
    /// Returns `true` if no dictionary entries were found.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Safely slices `text` starting from the UTF-8 character that contains `byte_offset`,
/// capped to [`MAX_SCAN_CHARS`] characters for low-latency lookup.
///
/// Returns `(char_start_byte_offset, slice)` or `None` if `text` is empty or `byte_offset`
/// is out of bounds.
pub fn slice_from_byte_offset(text: &str, byte_offset: usize) -> Option<(usize, &str)> {
    if text.is_empty() || byte_offset >= text.len() {
        return None;
    }

    let mut char_start = 0;
    for (idx, _) in text.char_indices() {
        if idx <= byte_offset {
            char_start = idx;
        } else {
            break;
        }
    }

    let rest = &text[char_start..];
    let end = rest
        .char_indices()
        .nth(MAX_SCAN_CHARS)
        .map(|(idx, _)| idx)
        .unwrap_or(rest.len());

    Some((char_start, &rest[..end]))
}

/// Performs a full `yomichan_rs` structured search on `text`, returning both the
/// segmented sentence and the primary entries for the first matched segment.
pub fn lookup_text(ycd: &SharedYomichan, text: &str) -> anyhow::Result<LookupOutcome> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(LookupOutcome::default());
    }

    let result = ycd.0.read().search(trimmed)?;
    let (matched_text, matched_byte_len, entries) = match result.segments.first() {
        Some(seg) if !seg.entries.is_empty() => {
            (seg.text.clone(), seg.text.len(), seg.entries.clone())
        }
        _ => (String::new(), 0, Vec::new()),
    };

    let parsed_doms = (!entries.is_empty()).then(|| parse_outcome_doms(&entries));

    Ok(LookupOutcome {
        query: trimmed.to_string(),
        matched_text,
        matched_byte_len,
        entries,
        segments: result.segments,
        parsed_doms,
    })
}

fn is_cjk_or_kana(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}' // Hiragana & Katakana
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}' // CJK Ext A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified
            | '\u{AC00}'..='\u{D7AF}' // Hangul
            | '\u{F900}'..='\u{FAFF}' // CJK Compatibility
            | '\u{FF65}'..='\u{FF9F}' // Halfwidth Katakana
    )
}

/// Snaps a mid-word UTF-8 byte offset back to the start of the word for non-CJK
/// spaced-script words (e.g., hovering `'i'` in `"Die"` snaps to `'D'`), while preserving
/// exact character offsets for Japanese/Chinese/Korean scripts.
pub fn snap_byte_offset_to_word_start(text: &str, byte_offset: usize) -> usize {
    if text.is_empty() || byte_offset >= text.len() {
        return byte_offset;
    }

    let mut char_start = 0usize;
    for (idx, _) in text.char_indices() {
        if idx <= byte_offset {
            char_start = idx;
        } else {
            break;
        }
    }

    let Some(ch) = text[char_start..].chars().next() else {
        return char_start;
    };
    if !ch.is_alphanumeric() || is_cjk_or_kana(ch) {
        return char_start;
    }

    let mut word_start = char_start;
    for (idx, prev) in text[..char_start].char_indices().rev() {
        if prev.is_alphanumeric() && !is_cjk_or_kana(prev) {
            word_start = idx;
        } else {
            break;
        }
    }
    word_start
}

/// Looks up the term starting at `byte_offset` inside `text`.
///
/// For spaced languages (`SearchResolution::Word`), mid-word hover offsets are snapped back
/// to the beginning of the hovered word automatically.
/// Returns `Ok(Some((start_byte, outcome)))` when the character at `byte_offset` is valid
/// and non-whitespace, or `Ok(None)` when `byte_offset` is out of range / on whitespace.
pub fn lookup_at_byte_offset(
    ycd: &SharedYomichan,
    text: &str,
    byte_offset: usize,
) -> anyhow::Result<Option<(usize, LookupOutcome)>> {
    let guard = ycd.0.read();
    let resolution = guard
        .with_profile(|p| p.options().translation.search_resolution)
        .unwrap_or(SearchResolution::Letter);
    let effective_offset = if resolution == SearchResolution::Word {
        snap_byte_offset_to_word_start(text, byte_offset)
    } else {
        byte_offset
    };

    let Some((char_start, slice)) = slice_from_byte_offset(text, effective_offset) else {
        return Ok(None);
    };

    if slice
        .chars()
        .next()
        .is_none_or(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Ok(None);
    }

    let (matched_text, matched_byte_len, entries) = match guard.search_first(slice)? {
        Some(seg) if !seg.entries.is_empty() => {
            let len = seg.text.len();
            (seg.text, len, seg.entries)
        }
        _ => (String::new(), 0, Vec::new()),
    };

    let parsed_doms = (!entries.is_empty()).then(|| parse_outcome_doms(&entries));

    Ok(Some((
        char_start,
        LookupOutcome {
            query: slice.to_string(),
            matched_text,
            matched_byte_len,
            entries,
            segments: Vec::new(),
            parsed_doms,
        },
    )))
}

#[cfg(test)]
mod tests {
    use super::{slice_from_byte_offset, snap_byte_offset_to_word_start};

    #[test]
    fn slice_snaps_mid_utf8_char_and_bounds() {
        let s = "日本語テスト";
        // "日" is bytes 0..3, "本" is bytes 3..6, "語" is bytes 6..9.
        assert_eq!(slice_from_byte_offset(s, 0), Some((0, "日本語テスト")));
        assert_eq!(slice_from_byte_offset(s, 1), Some((0, "日本語テスト")));
        assert_eq!(slice_from_byte_offset(s, 4), Some((3, "本語テスト")));
        assert_eq!(slice_from_byte_offset(s, 6), Some((6, "語テスト")));
        assert_eq!(slice_from_byte_offset(s, s.len()), None);
        assert_eq!(slice_from_byte_offset("", 0), None);
    }

    #[test]
    fn slice_caps_length_to_max_chars() {
        let long = "あ".repeat(100);
        let (start, slice) = slice_from_byte_offset(&long, 0).expect("valid slice");
        assert_eq!(start, 0);
        assert_eq!(slice.chars().count(), 48);
    }

    #[test]
    fn snaps_latin_mid_word_hover_to_word_start_only() {
        let de = "Die erste Ebene zu bewältigen.";
        // Hovering 'i' (1) or 'e' (2) inside "Die" snaps back to 'D' (0).
        assert_eq!(snap_byte_offset_to_word_start(de, 1), 0);
        assert_eq!(snap_byte_offset_to_word_start(de, 2), 0);
        // Hovering inside "bewältigen" (starts at byte 19) snaps back to 19 even on multi-byte 'ä'.
        let b_idx = de.find("bewältigen").unwrap();
        let l_idx = de.find("ltigen").unwrap();
        assert_eq!(snap_byte_offset_to_word_start(de, l_idx), b_idx);

        // Japanese characters stay at their own character start.
        let ja = "食べる";
        assert_eq!(snap_byte_offset_to_word_start(ja, 3), 3);
    }
}
