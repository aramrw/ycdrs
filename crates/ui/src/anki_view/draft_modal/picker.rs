use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AsyncApp, Context, WeakEntity, Window,
    component::notification::Notification,
};
use rapidhash::HashSetExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;
use crate::css::DomNode;
use crate::service::{SharedYomichan, lookup_at_byte_offset, lookup_text, parse_outcome_doms};
use crate::toast::push_toast;

use super::super::{AnkiView, AnkiViewEvent};

/// State for the inline dictionary definition picker shown when changing a saved note's word.
pub(crate) struct TermLookupPickerState {
    pub query: String,
    pub loading: bool,
    pub entries: Vec<TermDictionaryEntry>,
    pub parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
    pub expanded_entries: FastHashSet<usize>,
}

fn entries_share_headword(a: &TermDictionaryEntry, b: &TermDictionaryEntry) -> bool {
    let (Some(ha), Some(hb)) = (a.headwords.first(), b.headwords.first()) else {
        return false;
    };
    let ta = ha.term.trim().to_lowercase();
    let tb = hb.term.trim().to_lowercase();
    if ta.is_empty() || ta != tb {
        return false;
    }
    let ra = ha.reading.trim().to_lowercase();
    let rb = hb.reading.trim().to_lowercase();
    ra.is_empty() || rb.is_empty() || ra == rb
}

fn sentence_lookup_offsets(sentence: &str) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut prev_boundary = true;
    for (byte_idx, ch) in sentence.char_indices() {
        if offsets.len() >= 64 {
            break;
        }
        let is_cjk = ch as u32 >= 0x3000;
        let is_boundary = ch.is_whitespace() || ch.is_ascii_punctuation();
        if is_cjk || (!is_boundary && prev_boundary) {
            offsets.push(byte_idx);
        }
        prev_boundary = is_boundary || is_cjk;
    }
    offsets
}

fn find_case_insensitive_byte_ranges(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    let needle_trimmed = needle.trim();
    if needle_trimmed.is_empty() {
        return Vec::new();
    }
    let needle_lower = needle_trimmed.to_lowercase();
    let mut ranges = Vec::new();
    // Map lowercase byte scan only when char lengths match cleanly; fallback to char-aligned scan.
    let hay_lower = haystack.to_lowercase();
    if hay_lower.len() == haystack.len() {
        let mut from = 0usize;
        while let Some(pos) = hay_lower[from..].find(&needle_lower) {
            let start = from + pos;
            let end = start + needle_lower.len();
            if haystack.is_char_boundary(start) && haystack.is_char_boundary(end) {
                ranges.push((start, end));
            }
            from = start + needle_lower.len().max(1);
        }
    } else {
        let needle_chars: Vec<char> = needle_lower.chars().collect();
        let hay_chars: Vec<(usize, char)> = haystack
            .char_indices()
            .map(|(i, c)| (i, c.to_lowercase().next().unwrap_or(c)))
            .collect();
        if needle_chars.len() <= hay_chars.len() {
            for w_start in 0..=(hay_chars.len() - needle_chars.len()) {
                let matched = needle_chars
                    .iter()
                    .enumerate()
                    .all(|(k, &nc)| hay_chars[w_start + k].1 == nc);
                if matched {
                    let start = hay_chars[w_start].0;
                    let end = hay_chars
                        .get(w_start + needle_chars.len())
                        .map(|&(i, _)| i)
                        .unwrap_or(haystack.len());
                    ranges.push((start, end));
                }
            }
        }
    }
    ranges
}

fn score_deinflection_match(
    start_byte: usize,
    matched_text: &str,
    matched_byte_len: usize,
    prev_term: &str,
    prev_ranges: &[(usize, usize)],
) -> (u8, usize) {
    let norm_prev = prev_term.trim().to_lowercase();
    let norm_match = matched_text.trim().to_lowercase();
    let end_byte = start_byte + matched_byte_len;

    let tier = if !norm_prev.is_empty() && norm_match == norm_prev {
        0
    } else if prev_ranges.iter().any(|&(ps, _)| start_byte == ps) {
        1
    } else if prev_ranges
        .iter()
        .any(|&(ps, pe)| start_byte < pe && end_byte > ps)
    {
        2
    } else {
        3
    };
    (tier, matched_byte_len)
}

#[cfg(test)]
fn select_best_deinflection_candidate<'a>(
    candidates: &[(usize, &'a str, usize, &'a str)],
    prev_term: &str,
    sentence: &str,
) -> Option<usize> {
    let prev_ranges = find_case_insensitive_byte_ranges(sentence, prev_term);
    candidates
        .iter()
        .enumerate()
        .min_by_key(|(_, (start, matched, len, _))| {
            score_deinflection_match(*start, matched, *len, prev_term, &prev_ranges)
        })
        .map(|(idx, _)| idx)
}

fn copy_deinflections_from(dst: &mut TermDictionaryEntry, src: &TermDictionaryEntry) {
    dst.inflection_rule_chain_candidates = src.inflection_rule_chain_candidates.clone();
    if dst.text_processor_rule_chain_candidates.is_empty()
        && !src.text_processor_rule_chain_candidates.is_empty()
    {
        dst.text_processor_rule_chain_candidates = src.text_processor_rule_chain_candidates.clone();
    }
}

/// Preserves or re-derives deinflection chains when replacing a draft note's dictionary entry
/// (for example, switching `"suelta"` noun to dictionary-form `"soltar"` while the sentence is
/// still `"no me suelta"`).
pub(crate) fn recover_entry_deinflections(
    ycd: &SharedYomichan,
    entry: &mut TermDictionaryEntry,
    sentence: Option<&str>,
    prev_term: Option<&str>,
    prev_entry: Option<&TermDictionaryEntry>,
) {
    if !entry.inflection_rule_chain_candidates.is_empty() {
        return;
    }

    let prev_term_trimmed = prev_term.map(str::trim).unwrap_or("");
    let entry_term = entry
        .headwords
        .first()
        .map(|hw| hw.term.trim())
        .unwrap_or("");

    // Priority 1: Direct lookup of the previous inflected form (e.g. "suelta" -> "soltar")
    // avoids greedy multi-word clitic matches like "me suelta" -> reflexive/pronominal.
    if !prev_term_trimmed.is_empty()
        && prev_term_trimmed.to_lowercase() != entry_term.to_lowercase()
    {
        if let Ok(outcome) = lookup_text(ycd, prev_term_trimmed) {
            if let Some(cand) = outcome.entries.iter().find(|cand| {
                entries_share_headword(cand, entry)
                    && !cand.inflection_rule_chain_candidates.is_empty()
            }) {
                copy_deinflections_from(entry, cand);
                return;
            }
        }
    }

    // Priority 2: Scan sentence positions, preferring matches aligned with prev_term and the
    // shortest span (avoiding greedy clitic swallowing when a shorter inflected form matches).
    if let Some(sent) = sentence.map(str::trim).filter(|s| !s.is_empty()) {
        let prev_ranges = find_case_insensitive_byte_ranges(sent, prev_term_trimmed);
        let mut seen_spans = FastHashSet::new();
        let mut best: Option<((u8, usize), TermDictionaryEntry)> = None;

        for offset in sentence_lookup_offsets(sent) {
            let Ok(Some((start_byte, outcome))) = lookup_at_byte_offset(ycd, sent, offset) else {
                continue;
            };
            if outcome.matched_byte_len == 0
                || !seen_spans.insert((start_byte, outcome.matched_byte_len))
            {
                continue;
            }
            let Some(cand) = outcome.entries.iter().find(|cand| {
                entries_share_headword(cand, entry)
                    && !cand.inflection_rule_chain_candidates.is_empty()
            }) else {
                continue;
            };
            let score = score_deinflection_match(
                start_byte,
                &outcome.matched_text,
                outcome.matched_byte_len,
                prev_term_trimmed,
                &prev_ranges,
            );
            if best.as_ref().is_none_or(|(best_score, _)| score < *best_score) {
                best = Some((score, cand.clone()));
            }
        }

        if let Some((_, cand)) = best {
            copy_deinflections_from(entry, &cand);
            return;
        }
    }

    // Priority 3: Fallback to the previous entry's deinflections only when headword matches.
    if let Some(prev) = prev_entry {
        if entries_share_headword(prev, entry)
            && !prev.inflection_rule_chain_candidates.is_empty()
        {
            copy_deinflections_from(entry, prev);
        }
    }
}

/// Extracts the first non-empty gloss line for compact folded candidate previews.
pub(crate) fn entry_first_gloss_snippet(entry: &TermDictionaryEntry) -> String {
    entry
        .definitions
        .iter()
        .flat_map(|def| def.plain_text_entries().into_iter())
        .flat_map(|cs| {
            cs.to_string()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .next()
        .unwrap_or_default()
}

impl AnkiView {
    pub(crate) fn clear_modal_term_picker(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.term_picker_task.take();
        modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
        if modal.term_picker.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn start_modal_term_lookup(&mut self, query: String, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            self.clear_modal_term_picker(cx);
            return;
        }

        let (draft_id, gen) = {
            let Some(modal) = self.modal.as_mut() else {
                return;
            };
            if modal.is_deleted || modal.viewing_revision_id.is_some() {
                return;
            }
            modal.term_picker_task.take();
            modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
            modal.term_picker = Some(TermLookupPickerState {
                query: trimmed.clone(),
                loading: true,
                entries: Vec::new(),
                parsed_doms: None,
                expanded_entries: FastHashSet::new(),
            });
            (modal.draft_id, modal.term_picker_gen)
        };
        let ycd = self.ycd.clone();
        cx.notify();

        let task = cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let query_bg = trimmed.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { lookup_text(&ycd, &query_bg) })
                    .await;

                let _ = this.update(&mut cx, |this, cx| {
                    let Some(modal) = this.modal.as_mut() else {
                        return;
                    };
                    if modal.draft_id != draft_id || modal.term_picker_gen != gen {
                        return;
                    }
                    let (entries, parsed_doms) = match res {
                        Ok(outcome) => (outcome.entries, outcome.parsed_doms),
                        Err(err) => {
                            tracing::debug!("Modal term lookup failed for '{trimmed}': {err}");
                            (Vec::new(), None)
                        }
                    };
                    let mut candidate_terms: Vec<String> = entries
                        .iter()
                        .filter_map(|e| e.headwords.first())
                        .map(|hw| hw.term.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    candidate_terms.push(trimmed.clone());

                    let mut expanded_entries = FastHashSet::new();
                    if !entries.is_empty() {
                        expanded_entries.insert(0);
                    }
                    modal.term_picker = Some(TermLookupPickerState {
                        query: trimmed,
                        loading: false,
                        entries,
                        parsed_doms,
                        expanded_entries,
                    });
                    modal.term_picker_task = None;
                    cx.notify();

                    this.check_candidate_terms_in_anki(candidate_terms, cx);
                });
            }
        });

        if let Some(modal) = self.modal.as_mut() {
            if modal.draft_id == draft_id && modal.term_picker_gen == gen {
                modal.term_picker_task = Some(task);
            }
        }
    }

    pub(crate) fn toggle_modal_picker_entry(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(picker) = self.modal.as_mut().and_then(|m| m.term_picker.as_mut()) else {
            return;
        };
        if !picker.expanded_entries.insert(idx) {
            picker.expanded_entries.remove(&idx);
        }
        cx.notify();
    }

    pub(crate) fn apply_modal_picker_entry(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((draft_id, mut entry, sentence, prev_term, prev_entry)) =
            self.modal.as_ref().and_then(|m| {
                if m.is_deleted || m.viewing_revision_id.is_some() {
                    return None;
                }
                let entry = m.term_picker.as_ref()?.entries.get(idx)?.clone();
                let sentence = m.sentence_input.read(cx).value().to_string();
                let sentence = (!sentence.trim().is_empty()).then_some(sentence);
                Some((
                    m.draft_id,
                    entry,
                    sentence,
                    m.last_known_term.clone(),
                    m.parsed_entry.clone(),
                ))
            })
        else {
            return;
        };

        recover_entry_deinflections(
            &self.ycd,
            &mut entry,
            sentence.as_deref(),
            Some(&prev_term),
            prev_entry.as_ref(),
        );

        match self.drafts_db.update_entry_with_history(draft_id, &entry, true) {
            Ok(Some(updated)) => {
                self.reload_drafts();
                let new_term = updated.term.clone();
                let preferred_url = crate::term_audio::get_preferred_url(
                    &self.ycd,
                    &updated.term,
                    &updated.reading,
                );
                if let Some(modal) = self.modal.as_mut() {
                    modal.suppress_autosave = true;
                    modal.term_picker_task.take();
                    modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
                    modal.term_picker = None;
                    modal.expanded_details.clear();
                    let parsed_doms = parse_outcome_doms(std::slice::from_ref(&entry));
                    modal.parsed_entry = Some(entry);
                    modal.parsed_doms = Some(parsed_doms);
                    modal.last_known_term = new_term.clone();
                    modal.revisions = self.drafts_db.list_revisions(draft_id).unwrap_or_default();
                    modal.session_snapshot_taken = false;
                    modal.overwrite_target = None;
                    modal.reset_term_audio(preferred_url);
                    let term_search = modal.term_search.clone();
                    term_search.update(cx, |st, cx| {
                        st.set_value(new_term.clone(), true, window, cx)
                    });
                    if let Some(modal) = self.modal.as_mut() {
                        modal.suppress_autosave = false;
                    }
                }
                self.check_single_draft_duplicate(new_term, cx);
                cx.emit(AnkiViewEvent::DraftsChanged);
                cx.notify();
            }
            Ok(None) => {
                push_toast(
                    window,
                    cx,
                    Notification::warning("Saved note is no longer available."),
                );
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to update definition: {err}")),
                );
            }
        }
    }

    pub(crate) fn revert_modal_term_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.term_picker_task.take();
        modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
        modal.term_picker = None;
        let saved_term = modal.last_known_term.clone();
        modal.suppress_autosave = true;
        let term_search = modal.term_search.clone();
        term_search.update(cx, |st, cx| st.set_value(saved_term, true, window, cx));
        if let Some(modal) = self.modal.as_mut() {
            modal.suppress_autosave = false;
        }
        cx.notify();
    }

    pub(crate) fn commit_modal_custom_term(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let custom_term = {
            let Some(modal) = self.modal.as_ref() else {
                return;
            };
            modal.term_search.read(cx).value(cx).trim().to_string()
        };
        if custom_term.is_empty() {
            self.revert_modal_term_picker(window, cx);
            return;
        }
        if let Some(modal) = self.modal.as_mut() {
            modal.term_picker_task.take();
            modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
            modal.term_picker = None;
            modal.reset_term_audio(None);
        }
        self.auto_save_modal(cx);
        self.check_single_draft_duplicate(custom_term, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        entry_first_gloss_snippet, recover_entry_deinflections, select_best_deinflection_candidate,
        sentence_lookup_offsets,
    };
    use crate::drafts::synthetic_entry_from_term_reading;
    use crate::service::SharedYomichan;
    use yomichanrs_importer::structured_content::TermGlossaryContentGroup;
    use yomichan_rs::{TermDefinition, TermDictionaryEntry};

    fn entry_with_rule(term: &str, rule_name: &str) -> TermDictionaryEntry {
        let mut entry = synthetic_entry_from_term_reading(term, term);
        entry.inflection_rule_chain_candidates = serde_json::from_value(serde_json::json!([{
            "source": "dictionary",
            "inflection_rules": [{ "name": rule_name, "description": null }]
        }]))
        .expect("construct inflection_rule_chain_candidates");
        entry
    }

    #[test]
    fn extracts_first_non_empty_gloss_line() {
        let empty = synthetic_entry_from_term_reading("Tag", "tag");
        assert_eq!(entry_first_gloss_snippet(&empty), "");

        let mut entry: TermDictionaryEntry = synthetic_entry_from_term_reading("Tag", "tag");
        entry.definitions.push(TermDefinition {
            id: "def-0".to_string(),
            index: 0,
            headword_indices: vec![0],
            dictionary: "wty-de-en".to_string(),
            dictionary_index: 0,
            dictionary_alias: "wty-de-en".to_string(),
            score: 0,
            frequency_order: 0,
            sequences: Vec::new(),
            is_primary: true,
            tags: Vec::new(),
            entries: vec![TermGlossaryContentGroup {
                html: "<p>\n  day  </p><p>period of 24 hours</p>".into(),
            }],
        });
        assert_eq!(entry_first_gloss_snippet(&entry), "day  period of 24 hours");
    }

    #[test]
    fn collects_word_and_cjk_lookup_offsets() {
        assert_eq!(sentence_lookup_offsets("no me suelta"), vec![0, 3, 6]);
        assert_eq!(sentence_lookup_offsets("今日は"), vec![0, 3, 6]);
    }

    #[test]
    fn prefers_exact_prev_term_and_shortest_span_over_greedy_clitic_match() {
        let sentence = "no me suelta";
        // Candidate 0: greedy "me suelta" (len 9)
        // Candidate 1: exact "suelta" (len 6)
        let candidates = vec![
            (3, "me suelta", 9, "reflexive → pronominal → present indicative"),
            (6, "suelta", 6, "present indicative"),
        ];
        assert_eq!(
            select_best_deinflection_candidate(&candidates, "suelta", sentence),
            Some(1)
        );
        // Even with no prev_term, shortest span beats greedy longer span.
        assert_eq!(
            select_best_deinflection_candidate(&candidates, "", sentence),
            Some(1)
        );
    }

    #[test]
    fn recover_entry_deinflections_preserves_existing_and_falls_back_on_same_headword() {
        let tmp_db = std::env::temp_dir().join(format!(
            "yomichan_picker_deinflect_{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp_db);
        let ycd = SharedYomichan::open(&tmp_db).expect("open temp ycd");

        // Already populated -> left untouched.
        let mut already = entry_with_rule("soltar", "imperative");
        let prev_other = entry_with_rule("soltar", "present indicative");
        recover_entry_deinflections(&ycd, &mut already, None, Some("suelta"), Some(&prev_other));
        assert_eq!(
            already.inflection_rule_chain_candidates[0].inflection_rules[0].name,
            "imperative"
        );

        // Empty + matching headword fallback -> copies from prev_entry.
        let mut bare_same = synthetic_entry_from_term_reading("soltar", "soltar");
        recover_entry_deinflections(&ycd, &mut bare_same, None, Some("soltar"), Some(&prev_other));
        assert_eq!(
            bare_same.inflection_rule_chain_candidates[0].inflection_rules[0].name,
            "present indicative"
        );

        // Empty + different headword fallback -> does NOT copy unrelated word's deinflections.
        let mut different = synthetic_entry_from_term_reading("solver", "solver");
        recover_entry_deinflections(&ycd, &mut different, None, Some("soltar"), Some(&prev_other));
        assert!(different.inflection_rule_chain_candidates.is_empty());

        let _ = std::fs::remove_file(&tmp_db);
    }
}
