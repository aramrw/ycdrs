use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwapOption;
#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::RwLock;
use yomichan_rs::{
    DEFAULT_MAX_HOVER_SCAN_CHARS, SearchSegment, TermDictionaryEntry, Yomichan,
};

use crate::dom::{DomNode, parse_html};

/// Maximum number of characters sliced from the hovered cursor position for scanning.
const MAX_SCAN_CHARS: usize = DEFAULT_MAX_HOVER_SCAN_CHARS;

static NEXT_STYLES_VERSION: AtomicU64 = AtomicU64::new(1);

struct CachedRawStyles {
    version: u64,
    raw: Arc<HashMap<String, String>>,
}

/// Thread-safe handle to a [`Yomichan`] engine instance.
///
/// Implements `gpui_kit::Global` when the `gpui` feature is enabled.
#[derive(Clone)]
pub struct SharedYomichan(
    pub Arc<RwLock<Yomichan>>,
    Arc<ArcSwapOption<CachedRawStyles>>,
    Arc<AtomicU64>,
);

#[cfg(feature = "gpui")]
impl Global for SharedYomichan {}

impl SharedYomichan {
    /// Opens or initializes a `.ycd` database at `path`.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let ycd = Yomichan::new(path)?;
        Ok(Self::from_yomichan(ycd))
    }

    /// Wraps an existing [`Yomichan`] instance.
    pub fn from_yomichan(ycd: Yomichan) -> Self {
        Self(
            Arc::new(RwLock::new(ycd)),
            Arc::new(ArcSwapOption::empty()),
            Arc::new(AtomicU64::new(
                NEXT_STYLES_VERSION.fetch_add(1, Ordering::AcqRel),
            )),
        )
    }

    /// Runs a read-only closure against the underlying [`Yomichan`] engine.
    pub fn with_engine<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Yomichan) -> R,
    {
        let guard = self.0.read();
        f(&guard)
    }

    /// Runs a mutable closure against the underlying [`Yomichan`] engine.
    pub fn with_engine_mut<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut Yomichan) -> R,
    {
        let mut guard = self.0.write();
        f(&mut guard)
    }

    /// Imports dictionary `.zip` files with progress reporting and invalidates cached stylesheets.
    pub fn import_dictionaries_with_progress<P, F>(
        &self,
        zip_paths: &[P],
        on_progress: F,
    ) -> Result<(), yomichan_rs::YomichanError>
    where
        P: AsRef<Path> + Send + Sync,
        F: Fn(yomichan_rs::dictionary_importer::ImportProgress) + Send + Sync,
    {
        let res = self
            .0
            .read()
            .import_dictionaries_with_progress(zip_paths, on_progress);
        if res.is_ok() {
            self.invalidate_stylesheets();
        }
        res
    }

    /// Removes a dictionary by name and invalidates cached stylesheets.
    pub fn remove_dictionary(&self, name: &str) -> Result<(), yomichan_rs::YomichanError> {
        let res = self.0.read().remove_dictionary(name);
        if res.is_ok() {
            self.invalidate_stylesheets();
        }
        res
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

    /// Returns the monotonic version counter for cached dictionary stylesheets.
    pub fn styles_version(&self) -> u64 {
        self.2.load(Ordering::Acquire)
    }

    /// Loads every dictionary's raw `styles.css` along with its cache version counter.
    pub fn raw_dictionary_styles(&self) -> (u64, Arc<HashMap<String, String>>) {
        if let Some(cached) = self.1.load_full() {
            return (cached.version, Arc::clone(&cached.raw));
        }
        let version = self.2.load(Ordering::Acquire);
        let raw = Arc::new(self.0.read().dictionary_styles().unwrap_or_default());
        let cached = Arc::new(CachedRawStyles {
            version,
            raw: Arc::clone(&raw),
        });
        self.1.store(Some(cached));
        (version, raw)
    }

    /// Loads every dictionary's raw `styles.css` from the database,
    /// returning a cached lock-free snapshot until [`Self::invalidate_stylesheets`] is called.
    pub fn load_raw_stylesheets(&self) -> Arc<HashMap<String, String>> {
        self.raw_dictionary_styles().1
    }

    /// Invalidates cached dictionary stylesheets (call after importing or removing dictionaries).
    pub fn invalidate_stylesheets(&self) {
        let next = NEXT_STYLES_VERSION.fetch_add(1, Ordering::AcqRel);
        self.2.store(next, Ordering::Release);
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
pub fn parse_outcome_doms(entries: &[TermDictionaryEntry]) -> Arc<Vec<Vec<Vec<Vec<DomNode>>>>> {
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
pub fn slice_from_byte_offset(text: &str, byte_offset: usize) -> Option<(usize, &str)> {
    yomichan_rs::slice_from_byte_offset(text, byte_offset, MAX_SCAN_CHARS)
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

/// Snaps a mid-word UTF-8 byte offset back to the start of the word for non-CJK
/// spaced-script words while preserving exact character offsets for CJK scripts.
pub fn snap_byte_offset_to_word_start(text: &str, byte_offset: usize) -> usize {
    yomichan_rs::snap_byte_offset_to_word_start(text, byte_offset)
}

/// Looks up the term starting at `byte_offset` inside `text`.
pub fn lookup_at_byte_offset(
    ycd: &SharedYomichan,
    text: &str,
    byte_offset: usize,
) -> anyhow::Result<Option<(usize, LookupOutcome)>> {
    let guard = ycd.0.read();
    let Some(res) = guard.search_at_offset(text, byte_offset)? else {
        return Ok(None);
    };

    let (matched_text, matched_byte_len, entries) = match res.segment {
        Some(seg) if !seg.entries.is_empty() => {
            let len = seg.text.len();
            (seg.text, len, seg.entries)
        }
        _ => (String::new(), 0, Vec::new()),
    };

    let parsed_doms = (!entries.is_empty()).then(|| parse_outcome_doms(&entries));

    Ok(Some((
        res.start_byte,
        LookupOutcome {
            query: res.query,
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
        assert_eq!(snap_byte_offset_to_word_start(de, 1), 0);
        assert_eq!(snap_byte_offset_to_word_start(de, 2), 0);
        let b_idx = de.find("bewältigen").unwrap();
        let l_idx = de.find("ltigen").unwrap();
        assert_eq!(snap_byte_offset_to_word_start(de, l_idx), b_idx);

        let ja = "食べる";
        assert_eq!(snap_byte_offset_to_word_start(ja, 3), 3);
    }
}
