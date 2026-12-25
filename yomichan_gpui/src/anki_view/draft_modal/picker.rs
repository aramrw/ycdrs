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
use crate::service::{lookup_text, parse_outcome_doms};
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
        let Some((draft_id, entry)) = self.modal.as_ref().and_then(|m| {
            if m.is_deleted || m.viewing_revision_id.is_some() {
                return None;
            }
            let entry = m.term_picker.as_ref()?.entries.get(idx)?.clone();
            Some((m.draft_id, entry))
        }) else {
            return;
        };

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
    use super::entry_first_gloss_snippet;
    use crate::drafts::synthetic_entry_from_term_reading;
    use yomichan_importer::structured_content::TermGlossaryContentGroup;
    use yomichan_rs::{TermDefinition, TermDictionaryEntry};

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
}
