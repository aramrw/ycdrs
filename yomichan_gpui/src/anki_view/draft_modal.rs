use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Context, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Subscription, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        scroll::ScrollableElement,
        tag::Tag,
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, rgba,
};
use parking_lot::Mutex;
use rapidhash::HashSetExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;
use crate::css::DomNode;
use crate::drafts::{DraftMediaKind, DraftNote, DraftRevision, format_relative_time};
use crate::glossary::{
    OnGlossaryLinkClick, OnToggleDetail, render_glossary_entry, render_styled_glossary_entry,
};
use crate::lookup_view::badges::dictionary_tag;
use crate::service::{StylesheetMap, parse_outcome_doms};
use crate::toast::push_toast;

use gpui_kit::component::notification::Notification;

use super::drafts_tab::render_draft_action_control;
use super::{AnkiView, AnkiViewEvent};

/// State for the interactive Anki Card Mockup modal in [`AnkiView`].
pub(crate) struct DraftModalState {
    pub draft_id: i64,
    pub is_deleted: bool,
    pub term_input: gpui_kit::Entity<InputState>,
    pub sentence_input: gpui_kit::Entity<TextareaState>,
    pub parsed_entry: Option<TermDictionaryEntry>,
    pub parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
    pub stylesheets: Arc<StylesheetMap>,
    pub expanded_details: FastHashSet<String>,
    pub preview_image_path: Option<PathBuf>,
    pub preview_audio_path: Option<PathBuf>,
    pub revisions: Vec<DraftRevision>,
    pub history_open: bool,
    pub viewing_revision_id: Option<i64>,
    pub revision_image_path: Option<PathBuf>,
    pub revision_audio_path: Option<PathBuf>,
    pub session_snapshot_taken: bool,
    pub suppress_autosave: bool,
    pub last_known_term: String,
    pub last_known_sentence: Option<String>,
    pub pending_external_sync: bool,
    pub focus_handle: FocusHandle,
    pub is_playing_audio: bool,
    audio_child: Arc<Mutex<Option<Child>>>,
    _subs: Vec<Subscription>,
}

impl DraftModalState {
    pub(crate) fn stop_audio(&self) {
        let mut guard = self.audio_child.lock();
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for DraftModalState {
    fn drop(&mut self) {
        self.stop_audio();
    }
}

impl AnkiView {
    pub(crate) fn open_draft_modal(
        &mut self,
        id: i64,
        is_deleted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_draft_modal(cx);

        let draft_opt = if is_deleted {
            self.deleted_drafts.iter().find(|d| d.id == id).cloned()
        } else {
            self.drafts.iter().find(|d| d.id == id).cloned()
        };
        let Some(draft) = draft_opt else {
            return;
        };

        let term_val = draft.term.clone();
        let term_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Word…");
            st.set_value(term_val, window, cx);
            st
        });

        let sentence_val = draft.sentence.clone().unwrap_or_default();
        let sentence_input = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(3, 6)
                .placeholder("Sentence…");
            st.set_value(sentence_val, window, cx);
            st
        });

        let subs = if is_deleted {
            Vec::new()
        } else {
            let term_sub = cx.subscribe(&term_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    if this.modal.as_ref().is_some_and(|m| m.suppress_autosave) {
                        return;
                    }
                    let updated_term = state.read(cx).value().to_string();
                    this.auto_save_modal(cx);
                    this.check_single_draft_duplicate(updated_term, cx);
                }
            });
            let sentence_sub = cx.subscribe(&sentence_input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    if this.modal.as_ref().is_some_and(|m| m.suppress_autosave) {
                        return;
                    }
                    this.auto_save_modal(cx);
                }
            });
            vec![term_sub, sentence_sub]
        };

        let parsed_entry = draft
            .serialized_entry_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
        let parsed_doms = parsed_entry
            .as_ref()
            .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
        let stylesheets = self.ycd.load_compiled_stylesheets();
        let preview_image_path = self
            .drafts_db
            .materialize_media_file(id, DraftMediaKind::Image, draft.image_path.as_deref())
            .ok()
            .flatten();
        let preview_audio_path = self
            .drafts_db
            .materialize_media_file(id, DraftMediaKind::Audio, draft.audio_path.as_deref())
            .ok()
            .flatten();
        let revisions = self.drafts_db.list_revisions(id).unwrap_or_default();

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let initial_term = draft.term.clone();
        let initial_sentence = draft.sentence.clone();

        self.modal = Some(DraftModalState {
            draft_id: id,
            is_deleted,
            term_input,
            sentence_input,
            parsed_entry,
            parsed_doms,
            stylesheets,
            expanded_details: FastHashSet::new(),
            preview_image_path,
            preview_audio_path,
            revisions,
            history_open: false,
            viewing_revision_id: None,
            revision_image_path: None,
            revision_audio_path: None,
            session_snapshot_taken: false,
            suppress_autosave: false,
            last_known_term: initial_term.clone(),
            last_known_sentence: initial_sentence,
            pending_external_sync: false,
            focus_handle,
            is_playing_audio: false,
            audio_child: Arc::new(Mutex::new(None)),
            _subs: subs,
        });

        if !is_deleted {
            // Always perform a single-note duplicate check when opening a saved note.
            self.check_single_draft_duplicate(initial_term, cx);
        }
        cx.notify();
    }

    pub(crate) fn sync_open_modal_after_reload(&mut self) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        let draft_opt = if modal.is_deleted {
            self.deleted_drafts.iter().find(|d| d.id == modal.draft_id)
        } else {
            self.drafts.iter().find(|d| d.id == modal.draft_id)
        };
        let Some(draft) = draft_opt else {
            modal.stop_audio();
            modal.is_playing_audio = false;
            self.modal = None;
            return;
        };

        modal.revisions = self.drafts_db.list_revisions(draft.id).unwrap_or_default();
        modal.preview_image_path = self
            .drafts_db
            .materialize_media_file(draft.id, DraftMediaKind::Image, draft.image_path.as_deref())
            .ok()
            .flatten();
        modal.preview_audio_path = self
            .drafts_db
            .materialize_media_file(draft.id, DraftMediaKind::Audio, draft.audio_path.as_deref())
            .ok()
            .flatten();

        if draft.term != modal.last_known_term || draft.sentence != modal.last_known_sentence {
            modal.last_known_term = draft.term.clone();
            modal.last_known_sentence = draft.sentence.clone();
            modal.pending_external_sync = true;
            modal.session_snapshot_taken = false;
        }
        if let Some(rid) = modal.viewing_revision_id {
            if !modal.revisions.iter().any(|r| r.id == rid) {
                modal.viewing_revision_id = None;
                modal.revision_image_path = None;
                modal.revision_audio_path = None;
            }
        }
    }

    pub(crate) fn flush_pending_external_modal_sync(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if !modal.pending_external_sync {
            return;
        }
        modal.pending_external_sync = false;
        modal.suppress_autosave = true;
        let term = modal.last_known_term.clone();
        let sentence = modal.last_known_sentence.clone().unwrap_or_default();
        let term_input = modal.term_input.clone();
        let sentence_input = modal.sentence_input.clone();
        term_input.update(cx, |st, cx| st.set_value(term, window, cx));
        sentence_input.update(cx, |st, cx| st.set_value(sentence, window, cx));
        if let Some(modal) = self.modal.as_mut() {
            modal.suppress_autosave = false;
        }
    }

    pub(crate) fn auto_save_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = &self.modal else {
            return;
        };
        if modal.is_deleted
            || modal.suppress_autosave
            || modal.viewing_revision_id.is_some()
            || modal.pending_external_sync
        {
            return;
        }
        let draft_id = modal.draft_id;
        let record_history = !modal.session_snapshot_taken;
        let new_term = modal.term_input.read(cx).value().to_string();
        let new_sentence_raw = modal.sentence_input.read(cx).value().to_string();
        let new_sentence = (!new_sentence_raw.trim().is_empty())
            .then(|| new_sentence_raw.trim().to_string());

        let Some(draft) = self.drafts.iter_mut().find(|d| d.id == draft_id) else {
            return;
        };
        if draft.term == new_term && draft.sentence == new_sentence {
            return;
        }

        match self.drafts_db.update_term_and_sentence_with_history(
            draft_id,
            &new_term,
            new_sentence.as_deref(),
            record_history,
        ) {
            Ok(changed) => {
                if !changed {
                    return;
                }
            }
            Err(err) => {
                tracing::warn!("Failed to auto-save draft {draft_id}: {err}");
                return;
            }
        }

        draft.term = new_term.clone();
        draft.sentence = new_sentence.clone();
        if let Some(modal) = self.modal.as_mut() {
            modal.last_known_term = new_term;
            modal.last_known_sentence = new_sentence;
            if record_history {
                modal.session_snapshot_taken = true;
                modal.revisions = self.drafts_db.list_revisions(draft_id).unwrap_or_default();
                draft.revision_count = modal.revisions.len();
            }
        }
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn close_draft_modal(&mut self, cx: &mut Context<Self>) {
        if self.modal.is_none() {
            return;
        }
        self.auto_save_modal(cx);
        if let Some(modal) = self.modal.take() {
            modal.stop_audio();
        }
        cx.notify();
    }

    pub(crate) fn toggle_modal_history(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.history_open = !modal.history_open;
        if !modal.history_open && modal.viewing_revision_id.is_some() {
            modal.stop_audio();
            modal.is_playing_audio = false;
            modal.viewing_revision_id = None;
            modal.revision_image_path = None;
            modal.revision_audio_path = None;
        }
        cx.notify();
    }

    pub(crate) fn select_modal_revision(&mut self, rev_id: Option<i64>, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.stop_audio();
        modal.is_playing_audio = false;
        modal.viewing_revision_id = rev_id;

        if let Some(rid) = rev_id {
            if let Some(rev) = modal.revisions.iter().find(|r| r.id == rid) {
                modal.revision_image_path = rev
                    .image_blob_id
                    .and_then(|bid| {
                        self.drafts_db
                            .materialize_blob_file(bid, DraftMediaKind::Image)
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        rev.image_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
                            .map(PathBuf::from)
                    });
                modal.revision_audio_path = rev
                    .audio_blob_id
                    .and_then(|bid| {
                        self.drafts_db
                            .materialize_blob_file(bid, DraftMediaKind::Audio)
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        rev.audio_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
                            .map(PathBuf::from)
                    });
            } else {
                modal.viewing_revision_id = None;
                modal.revision_image_path = None;
                modal.revision_audio_path = None;
            }
        } else {
            modal.revision_image_path = None;
            modal.revision_audio_path = None;
        }
        cx.notify();
    }

    pub(crate) fn restore_modal_revision(
        &mut self,
        rev_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((draft_id, is_deleted)) = self.modal.as_ref().map(|m| (m.draft_id, m.is_deleted))
        else {
            return;
        };
        if is_deleted {
            return;
        }

        if let Some(modal) = self.modal.as_mut() {
            modal.stop_audio();
            modal.is_playing_audio = false;
        }

        match self.drafts_db.restore_revision(draft_id, rev_id) {
            Ok(Some(restored)) => {
                self.reload_drafts();
                let restored_term = restored.term.clone();
                let restored_sentence = restored.sentence.clone().unwrap_or_default();

                if let Some(modal) = self.modal.as_mut() {
                    modal.suppress_autosave = true;
                    modal.pending_external_sync = false;
                    modal.viewing_revision_id = None;
                    modal.revision_image_path = None;
                    modal.revision_audio_path = None;
                    modal.session_snapshot_taken = false;
                    modal.last_known_term = restored_term.clone();
                    modal.last_known_sentence = restored.sentence.clone();
                    modal.revisions = self.drafts_db.list_revisions(draft_id).unwrap_or_default();
                    modal.preview_image_path = self
                        .drafts_db
                        .materialize_media_file(
                            draft_id,
                            DraftMediaKind::Image,
                            restored.image_path.as_deref(),
                        )
                        .ok()
                        .flatten();
                    modal.preview_audio_path = self
                        .drafts_db
                        .materialize_media_file(
                            draft_id,
                            DraftMediaKind::Audio,
                            restored.audio_path.as_deref(),
                        )
                        .ok()
                        .flatten();
                    modal.parsed_entry = restored
                        .serialized_entry_json
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
                    modal.parsed_doms = modal
                        .parsed_entry
                        .as_ref()
                        .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
                    let term_input = modal.term_input.clone();
                    let sentence_input = modal.sentence_input.clone();
                    term_input.update(cx, |st, cx| {
                        st.set_value(restored_term.clone(), window, cx)
                    });
                    sentence_input.update(cx, |st, cx| {
                        st.set_value(restored_sentence, window, cx)
                    });
                    if let Some(modal) = self.modal.as_mut() {
                        modal.suppress_autosave = false;
                    }
                }

                self.check_single_draft_duplicate(restored_term, cx);
                push_toast(
                    window,
                    cx,
                    Notification::success("Restored previous version."),
                );
                cx.emit(AnkiViewEvent::DraftsChanged);
                cx.notify();
            }
            Ok(None) => {
                push_toast(
                    window,
                    cx,
                    Notification::warning("Version is no longer available."),
                );
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to restore version: {err}")),
                );
            }
        }
    }

    pub(crate) fn toggle_modal_audio(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if modal.is_playing_audio {
            modal.stop_audio();
            modal.is_playing_audio = false;
            cx.notify();
            return;
        }

        modal.stop_audio();

        #[cfg(target_os = "macos")]
        let spawn_res = Command::new("afplay")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        #[cfg(not(target_os = "macos"))]
        let spawn_res = Command::new("ffplay")
            .args(["-nodisp", "-autoexit", "-loglevel", "quiet", &path])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        let Ok(child) = spawn_res else {
            return;
        };

        let child_slot = modal.audio_child.clone();
        *child_slot.lock() = Some(child);
        modal.is_playing_audio = true;
        let target_id = modal.draft_id;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    let finished = {
                        let mut guard = child_slot.lock();
                        match guard.as_mut() {
                            Some(child) => match child.try_wait() {
                                Ok(Some(_)) | Err(_) => {
                                    *guard = None;
                                    true
                                }
                                Ok(None) => false,
                            },
                            None => true,
                        }
                    };
                    if finished {
                        let _ = this.update(&mut cx, |this, cx| {
                            if let Some(modal) = this.modal.as_mut() {
                                if modal.draft_id == target_id && modal.is_playing_audio {
                                    modal.is_playing_audio = false;
                                    cx.notify();
                                }
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    pub(crate) fn toggle_modal_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(modal) = self.modal.as_mut() {
            if !modal.expanded_details.insert(key.clone()) {
                modal.expanded_details.remove(&key);
            }
            cx.notify();
        }
    }
}

enum RevisionCompareTarget<'a> {
    Draft(&'a DraftNote),
    Revision(&'a DraftRevision),
}

fn revision_diff_summary(rev: &DraftRevision, newer: RevisionCompareTarget<'_>) -> String {
    let (newer_term, newer_sentence, newer_audio, newer_image, newer_tags) = match newer {
        RevisionCompareTarget::Draft(d) => (
            d.term.as_str(),
            d.sentence.as_deref(),
            (d.audio_blob_id, d.audio_path.as_deref()),
            (d.image_blob_id, d.image_path.as_deref()),
            &d.tags,
        ),
        RevisionCompareTarget::Revision(r) => (
            r.term.as_str(),
            r.sentence.as_deref(),
            (r.audio_blob_id, r.audio_path.as_deref()),
            (r.image_blob_id, r.image_path.as_deref()),
            &r.tags,
        ),
    };

    let mut changed = Vec::new();
    if rev.term != newer_term {
        changed.push("Term");
    }
    if rev.sentence.as_deref() != newer_sentence {
        changed.push("Sentence");
    }
    if (rev.audio_blob_id, rev.audio_path.as_deref()) != newer_audio {
        changed.push("Audio");
    }
    if (rev.image_blob_id, rev.image_path.as_deref()) != newer_image {
        changed.push("Image");
    }
    if &rev.tags != newer_tags {
        changed.push("Tags");
    }
    if changed.is_empty() {
        "Snapshot".to_string()
    } else {
        changed.join(" · ")
    }
}

/// Renders the interactive Anki Card Mockup modal overlay inside [`AnkiView`].
pub fn render_draft_modal(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let Some(modal) = view.modal.as_ref() else {
        return div().into_any_element();
    };
    let draft_opt = if modal.is_deleted {
        view.deleted_drafts.iter().find(|d| d.id == modal.draft_id)
    } else {
        view.drafts.iter().find(|d| d.id == modal.draft_id)
    };
    let Some(draft) = draft_opt else {
        return div().into_any_element();
    };

    let viewing_rev = modal
        .viewing_revision_id
        .and_then(|rid| modal.revisions.iter().find(|r| r.id == rid));
    let read_only = viewing_rev.is_some() || modal.is_deleted;

    let bg = cx.theme().background;
    let secondary = cx.theme().secondary;
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let accent = cx.theme().accent;

    let display_term = match viewing_rev {
        Some(rev) => rev.term.clone(),
        None if modal.is_deleted => draft.term.clone(),
        None => modal.term_input.read(cx).value().to_string(),
    };
    let display_reading = viewing_rev
        .map(|r| r.reading.as_str())
        .unwrap_or(draft.reading.as_str());
    let display_sentence = match viewing_rev {
        Some(rev) => rev.sentence.clone().unwrap_or_default(),
        None if modal.is_deleted => draft.sentence.clone().unwrap_or_default(),
        None => String::new(),
    };
    let display_definition = viewing_rev
        .map(|r| r.definition.as_str())
        .unwrap_or(draft.definition.as_str());
    let display_tags: &[String] = viewing_rev.map(|r| r.tags.as_slice()).unwrap_or(&draft.tags);

    let exists_in_anki = !modal.is_deleted && view.draft_exists_in_anki(&display_term);

    let mut top_left = h_flex().items_center().gap_1p5().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(if modal.is_deleted {
                "Deleted Note"
            } else {
                "Saved Note"
            }),
    );
    if modal.is_deleted {
        top_left = top_left.child(Tag::color(ColorName::Amber).small().child("Recently Deleted"));
    } else if exists_in_anki {
        top_left = top_left.child(Tag::color(ColorName::Green).small().child("In Anki"));
    }

    let mut top_right = h_flex().items_center().gap_1p5();
    if !modal.revisions.is_empty() {
        let mut hist_btn = Button::new("draft-modal-history-btn")
            .xsmall()
            .icon(Icon::new(IconName::Clock))
            .label(format!("History ({})", modal.revisions.len()));
        hist_btn = if modal.history_open {
            hist_btn.primary()
        } else {
            hist_btn.outline()
        };
        top_right = top_right.child(hist_btn.on_click(cx.listener(|this, _, _, cx| {
            this.toggle_modal_history(cx);
        })));
    }
    if modal.is_deleted {
        let id = draft.id;
        top_right = top_right
            .child(
                Button::new("draft-modal-restore-deleted")
                    .primary()
                    .xsmall()
                    .icon(Icon::new(IconName::RotateCcw))
                    .label("Restore Note")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.restore_deleted_draft(id, window, cx);
                    })),
            )
            .child(
                Button::new("draft-modal-perm-delete")
                    .danger()
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Trash))
                    .label("Delete Forever")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.permanently_delete_draft(id, window, cx);
                    })),
            );
    } else {
        top_right = top_right.child(render_draft_action_control(
            draft.id,
            display_term.clone(),
            exists_in_anki,
            "draft-modal-act",
            cx,
        ));
    }
    top_right = top_right.child(
        Button::new("draft-modal-close")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_draft_modal(cx);
            })),
    );

    let top_bar = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(top_left)
        .child(top_right);

    let preview_banner = viewing_rev.map(|rev| {
        let rev_id = rev.id;
        let is_deleted = modal.is_deleted;
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(primary)
            .bg(secondary)
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .child(Icon::new(IconName::Clock).small().text_color(primary))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(SharedString::from(format!(
                                "{} · {}",
                                rev.reason.label(),
                                format_relative_time(rev.created_at)
                            ))),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Button::new("draft-modal-back-current")
                            .outline()
                            .xsmall()
                            .label(if is_deleted {
                                "Back to Deleted"
                            } else {
                                "Back to Current"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_modal_revision(None, cx);
                            })),
                    )
                    .when(!is_deleted, |row| {
                        row.child(
                            Button::new("draft-modal-restore-rev")
                                .primary()
                                .xsmall()
                                .icon(Icon::new(IconName::RotateCcw))
                                .label("Restore this version")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.restore_modal_revision(rev_id, window, cx);
                                })),
                        )
                    }),
            )
    });

    let image_path = if viewing_rev.is_some() {
        modal.revision_image_path.clone()
    } else {
        modal.preview_image_path.clone()
    };
    let audio_path = if viewing_rev.is_some() {
        modal
            .revision_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    } else {
        modal
            .preview_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    };
    let is_playing = modal.is_playing_audio;

    let show_reading = !display_reading.is_empty() && display_reading != display_term;
    let term_width = if image_path.is_some() {
        px(240.0)
    } else {
        px(300.0)
    };
    let word_field = if read_only {
        div()
            .w(term_width)
            .px_3()
            .py_1p5()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .text_xl()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(SharedString::from(if display_term.is_empty() {
                " ".to_string()
            } else {
                display_term.clone()
            }))
            .into_any_element()
    } else {
        div()
            .w(term_width)
            .child(
                Input::new(&modal.term_input)
                    .large()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD),
            )
            .into_any_element()
    };

    let word_card = h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .child(word_field)
        .when(show_reading, |el| {
            el.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(display_reading.to_string())),
            )
        });

    let mut media_sentence_row = h_flex().w_full().items_start().gap_3();

    if let Some(img_path) = image_path.clone() {
        let mut img_box = div()
            .relative()
            .w(px(240.0))
            .h(px(144.0))
            .flex_shrink_0()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(gpui_kit::black())
            .child(
                img(img_path)
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );

        if let Some(audio) = audio_path.clone() {
            img_box = img_box.child(
                div()
                    .id("draft-modal-audio-overlay")
                    .absolute()
                    .top_2()
                    .left_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(rgba(0x0f1117cc))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0f1117f0)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_modal_audio(audio.clone(), cx);
                    }))
                    .child(
                        Icon::new(if is_playing {
                            IconName::Square
                        } else {
                            IconName::Play
                        })
                        .small()
                        .text_color(gpui_kit::rgb(0xfafafa)),
                    ),
            );
        }

        media_sentence_row = media_sentence_row.child(img_box);
    }

    let mut sentence_col = v_flex().flex_1().min_w(px(0.0)).gap_1p5();
    if image_path.is_none() {
        if let Some(audio) = audio_path {
            sentence_col = sentence_col.child(
                h_flex().child(
                    Button::new("draft-modal-audio-btn")
                        .outline()
                        .xsmall()
                        .icon(Icon::new(if is_playing {
                            IconName::Square
                        } else {
                            IconName::Play
                        }))
                        .label(if is_playing { "Stop Audio" } else { "Play Audio" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_modal_audio(audio.clone(), cx);
                        })),
                ),
            );
        }
    }
    sentence_col = sentence_col
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("Sentence"),
        )
        .child(if read_only {
            let is_empty = display_sentence.trim().is_empty();
            div()
                .w_full()
                .min_h(px(76.0))
                .p_2p5()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .text_sm()
                .text_color(if is_empty { muted } else { fg })
                .child(SharedString::from(if is_empty {
                    "No sentence saved.".to_string()
                } else {
                    display_sentence
                }))
                .into_any_element()
        } else {
            Textarea::new(&modal.sentence_input).into_any_element()
        });

    media_sentence_row = media_sentence_row.child(sentence_col);

    let on_link_click: OnGlossaryLinkClick = Arc::new(|_, _, _| {});
    let modal_handle = cx.entity().clone();
    let on_toggle_detail: OnToggleDetail = Arc::new(move |key, _window, cx: &mut App| {
        modal_handle.update(cx, |this, cx| {
            this.toggle_modal_detail(key, cx);
        });
    });

    let mut def_content = v_flex().w_full().gap_2();
    if let Some(entry) = modal.parsed_entry.as_ref().filter(|e| !e.definitions.is_empty()) {
        let parsed_defs = modal
            .parsed_doms
            .as_ref()
            .and_then(|entries| entries.first())
            .map(Vec::as_slice);

        for (def_idx, def) in entry.definitions.iter().enumerate() {
            let dict_name = if def.dictionary_alias.is_empty() {
                &def.dictionary
            } else {
                &def.dictionary_alias
            };
            let dict_stylesheet = modal.stylesheets.get(&def.dictionary).map(Arc::as_ref);
            let parsed_groups = parsed_defs.and_then(|defs| defs.get(def_idx));

            let mut gloss_col = v_flex().w_full().gap_1().pl_2();
            for (g_idx, group) in def.entries.iter().enumerate() {
                let base_id = format!("draft-modal-gloss-{}-{}-{}", draft.id, def_idx, g_idx);
                let gloss_el = match parsed_groups.and_then(|groups| groups.get(g_idx)) {
                    Some(parsed_dom) => render_styled_glossary_entry(
                        base_id,
                        group,
                        parsed_dom,
                        dict_stylesheet,
                        false,
                        &modal.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ),
                    None => render_glossary_entry(
                        base_id,
                        group,
                        false,
                        &modal.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ),
                };
                gloss_col = gloss_col.child(gloss_el);
            }

            def_content = def_content.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(h_flex().items_center().gap_1().child(dictionary_tag(dict_name)))
                    .child(gloss_col),
            );
        }
    } else if !display_definition.trim().is_empty() {
        def_content = def_content.child(
            div()
                .text_sm()
                .text_color(fg)
                .child(SharedString::from(display_definition.to_string())),
        );
    } else {
        def_content = def_content.child(
            div()
                .text_xs()
                .text_color(muted)
                .child("No definition saved."),
        );
    }

    let def_card = div()
        .id("draft-modal-def-scroll")
        .w_full()
        .flex_1()
        .min_h(px(110.0))
        .max_h(px(230.0))
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .overflow_y_scrollbar()
        .child(def_content);

    let tags_content = if display_tags.is_empty() {
        div()
            .text_xs()
            .text_color(muted)
            .child("No tags")
            .into_any_element()
    } else {
        let mut row = h_flex().w_full().flex_wrap().items_center().gap_1p5();
        for tag in display_tags {
            row = row.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(tag.clone())),
            );
        }
        row.into_any_element()
    };

    let tags_section = v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("Tags"),
        )
        .child(tags_content);

    let footer_hint = if viewing_rev.is_some() {
        if modal.is_deleted {
            "Previewing older version — restore note to edit or push"
        } else {
            "Previewing older version — restore to make it current"
        }
    } else if modal.is_deleted {
        "Deleted note — restore to Drafts to edit or push"
    } else {
        "Changes save automatically"
    };

    let main_col = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .gap_3()
        .when_some(preview_banner, |col, banner| col.child(banner))
        .child(word_card)
        .child(media_sentence_row)
        .child(def_card)
        .child(tags_section)
        .child(div().text_xs().text_color(muted).child(footer_hint));

    let history_rail = modal.history_open.then(|| {
        let is_current_active = modal.viewing_revision_id.is_none();
        let current_label = if modal.is_deleted {
            "Deleted version"
        } else {
            "Current version"
        };
        let current_snippet = draft
            .sentence
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(draft.term.as_str())
            .to_string();

        let mut list = v_flex().w_full().gap_1p5();
        list = list.child(
            v_flex()
                .id("draft-modal-rev-current")
                .w_full()
                .p_2()
                .gap_0p5()
                .rounded_md()
                .border_1()
                .border_color(if is_current_active { primary } else { border })
                .bg(if is_current_active { accent } else { secondary })
                .cursor_pointer()
                .hover(|s| s.border_color(primary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.select_modal_revision(None, cx);
                }))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(current_label),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .text_ellipsis()
                        .line_clamp(1)
                        .child(SharedString::from(current_snippet)),
                ),
        );

        for (idx, rev) in modal.revisions.iter().enumerate() {
            let rev_id = rev.id;
            let active = modal.viewing_revision_id == Some(rev_id);
            let newer = if idx == 0 {
                RevisionCompareTarget::Draft(draft)
            } else {
                RevisionCompareTarget::Revision(&modal.revisions[idx - 1])
            };
            let diff_label = revision_diff_summary(rev, newer);
            let snippet = rev
                .sentence
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(rev.term.as_str())
                .to_string();

            list = list.child(
                v_flex()
                    .id(("draft-modal-rev", rev_id as usize))
                    .w_full()
                    .p_2()
                    .gap_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if active { primary } else { border })
                    .bg(if active { accent } else { secondary })
                    .cursor_pointer()
                    .hover(|s| s.border_color(primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_modal_revision(Some(rev_id), cx);
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .text_ellipsis()
                                    .line_clamp(1)
                                    .child(SharedString::from(rev.reason.label())),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(SharedString::from(format_relative_time(rev.created_at))),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(primary)
                            .text_ellipsis()
                            .line_clamp(1)
                            .child(SharedString::from(diff_label)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .text_ellipsis()
                            .line_clamp(1)
                            .child(SharedString::from(snippet)),
                    ),
            );
        }

        v_flex()
            .w(px(236.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            .max_h(px(560.0))
            .pl_3()
            .border_l_1()
            .border_color(border)
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child("Version History"),
            )
            .child(
                div()
                    .id("draft-modal-history-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(list),
            )
    });

    let body = h_flex()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .items_stretch()
        .gap_3()
        .child(main_col)
        .when_some(history_rail, |row, rail| row.child(rail));

    let dialog = v_flex()
        .id("draft-modal-card")
        .w(if modal.history_open { px(900.0) } else { px(660.0) })
        .max_h(px(720.0))
        .rounded_xl()
        .border_1()
        .border_color(border)
        .bg(bg)
        .shadow_lg()
        .p_4()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(top_bar)
        .child(body);

    div()
        .id("draft-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::black().opacity(0.55))
        .track_focus(&modal.focus_handle)
        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            if ev.keystroke.key.eq_ignore_ascii_case("escape")
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                this.close_draft_modal(cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_draft_modal(cx);
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(dialog)
        .into_any_element()
}
