use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, ClickEvent, Context,
    Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Pixels, Point, Render, SharedString, Size, StatefulInteractiveElement as _,
    Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowId, WindowKind,
    WindowOptions,
    assets::IconName,
    component::{
        ActiveTheme, Colorize as _, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use rapidhash::HashSetExt as _;
use yomichan_ipc::{
    PopupAnchor, SLOT_POPUP_HEADER, UiActionContext, compute_popup_origin,
    compute_popup_origin_below,
};
use yomichan_rs::TermDictionaryEntry;
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::FastHashSet;

use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::{PendingNotesDb, SharedLastMinedTarget};
use crate::lookup_view::{LookupResultsEvent, LookupResultsView, MineMode, session_mined_accent_color};
use crate::service::{LookupOutcome, SharedYomichan, lookup_text};
use crate::ui_actions::{SharedUiActionRegistry, format_definition_hint, resolve_icon_name};
use crate::ui_config::SharedUiSettings;

/// Default floating dictionary popup width in logical pixels.
pub const DEFAULT_POPUP_WIDTH: f32 = 680.0;
/// Default floating dictionary popup height in logical pixels.
pub const DEFAULT_POPUP_HEIGHT: f32 = 380.0;

/// Optional callback invoked when a user clicks an Anki mine button inside [`DictionaryPopupView`].
pub type MineEntryInterceptor = Rc<
    dyn Fn(usize, TermDictionaryEntry, Option<String>, MineMode, &mut Window, &mut App),
>;

/// Host integration hooks for [`DictionaryPopupView`] and [`PopupController`].
#[derive(Clone, Default)]
pub struct PopupCallbacks {
    /// When set, renders an `"Open App"` button in the popup header and invokes this
    /// callback with the currently displayed query.
    pub on_open_search: Option<Rc<dyn Fn(String, &mut App)>>,
    /// Invoked on the UI thread after a note is saved into [`PendingNotesDb`] from the popup.
    pub on_drafts_changed: Option<Rc<dyn Fn(&mut App)>>,
    /// Optional custom mining interceptor (e.g. to attach media clips or open a trim modal).
    /// When `None`, the popup mines directly using [`SharedYomichan`], [`PendingNotesDb`],
    /// and [`SharedUiSettings`].
    pub on_mine_entry: Option<MineEntryInterceptor>,
    /// Optional callback invoked (deferred on `App`) when the popup is dismissed via Escape.
    pub on_dismiss: Option<Rc<dyn Fn(&mut App)>>,
}

/// Reusable floating GPUI dictionary popup window view.
///
/// Renders [`LookupResultsView`] with hover/click auto-pinning, recursive cross-reference lookups,
/// Anki existing-card indicators, and configurable mining/open-app callbacks.
pub struct DictionaryPopupView {
    ycd: SharedYomichan,
    drafts: PendingNotesDb,
    ui_settings: SharedUiSettings,
    callbacks: PopupCallbacks,
    results_view: Entity<LookupResultsView>,
    focus_handle: FocusHandle,
    pinned: bool,
    anki_check_gen: u64,
    feedback_banner: Option<(String, bool, u32)>,
    feedback_gen: u64,
    active_flag: Option<Arc<AtomicBool>>,
    _sub: gpui_kit::Subscription,
}

impl DictionaryPopupView {
    pub fn new(
        ycd: SharedYomichan,
        drafts: PendingNotesDb,
        ui_settings: SharedUiSettings,
        callbacks: PopupCallbacks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue_default = ui_settings.queue_notes_by_default();
        let stylesheets = ycd.load_compiled_stylesheets();
        let results_view = cx.new(|cx| {
            let mut v = LookupResultsView::new_with_stylesheets(stylesheets, window, cx);
            v.set_queue_notes_by_default(queue_default, cx);
            v
        });

        let sub = cx.subscribe_in(&results_view, window, |this, _, ev, window, cx| match ev {
            LookupResultsEvent::RecursiveLookup(query) => {
                let ycd = this.ycd.clone();
                let q = query.clone();
                cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
                    let mut cx = cx.clone();
                    async move {
                        if let Ok(outcome) = cx
                            .background_executor()
                            .spawn(async move { lookup_text(&ycd, &q) })
                            .await
                        {
                            let _ = this.update(&mut cx, |this, cx| {
                                this.check_anki_for_outcome(&outcome, cx);
                                let active_profile = this.ycd.active_profile_name();
                                let drafted = this.drafts.drafted_terms_for_profile(&active_profile);
                                let cached_anki = cx
                                    .try_global::<SharedAnkiTermCache>()
                                    .map(|c| c.terms_for_active_profile(&this.ycd));
                                let session_mined = cx
                                    .try_global::<SharedSessionMinedTerms>()
                                    .map(|s| s.snapshot_for_profile(&active_profile));
                                this.results_view.update(cx, |v, cx| {
                                    v.push_recursive_result(outcome, cx);
                                    v.set_drafted_terms(drafted, cx);
                                    if let Some(anki_terms) = cached_anki {
                                        v.set_existing_anki_terms(anki_terms, cx);
                                    }
                                    if let Some(session) = session_mined {
                                        v.set_session_mined(session, cx);
                                    }
                                });
                            });
                        }
                    }
                })
                .detach();
            }
            LookupResultsEvent::MineEntry {
                entry_idx,
                entry,
                sentence,
                mode,
            } => {
                if let Some(interceptor) = this.callbacks.on_mine_entry.clone() {
                    interceptor(
                        *entry_idx,
                        entry.clone(),
                        sentence.clone(),
                        *mode,
                        window,
                        cx,
                    );
                    return;
                }

                let ycd = this.ycd.clone();
                let drafts = this.drafts.clone();
                let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
                let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
                let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
                let cache_scope = active_anki_cache_scope(&this.ycd);
                let profile = this.ycd.active_profile_name();
                let on_drafts_changed = this.callbacks.on_drafts_changed.clone();
                let queue_default = this.ui_settings.queue_notes_by_default();
                let entry = entry.clone();
                let sentence = sentence.clone();
                let mode = *mode;
                let idx = *entry_idx;
                let primary_term = entry
                    .headwords
                    .first()
                    .map(|hw| hw.term.clone())
                    .unwrap_or_default();
                let primary_reading = entry
                    .headwords
                    .first()
                    .map(|hw| hw.reading.clone())
                    .unwrap_or_default();

                cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
                    let mut cx = cx.clone();
                    async move {
                        let primary_for_bg = primary_term.clone();
                        let primary_reading_bg = primary_reading.clone();
                        let profile_for_bg = profile.clone();
                        let anki_cache_bg = anki_cache.clone();
                        let session_mined_bg = session_mined.clone();
                        let scope_bg = cache_scope.clone();

                        let (ok_kind, status, added_to_anki, drafted, session_count) = cx
                            .background_executor()
                            .spawn(async move {
                                let (ok_kind, status, added_to_anki, drafted) = match mode {
                                    MineMode::SaveDraft => match drafts.insert_entry(
                                        &entry,
                                        sentence.as_deref(),
                                        None,
                                        None,
                                        &profile_for_bg,
                                    ) {
                                        Ok(id) => {
                                            if let Some(ref tracker) = last_mined {
                                                tracker.set_draft(id, &profile_for_bg);
                                            }
                                            (
                                                Some(SessionMineKind::DraftSave),
                                                "Saved".to_string(),
                                                false,
                                                true,
                                            )
                                        }
                                        Err(derr) => {
                                            (None, format!("Draft err: {derr}"), false, false)
                                        }
                                    },
                                    MineMode::AddDuplicateToAnki => {
                                        let term_audio = crate::term_audio::fetch_for_anki_note(
                                            &ycd,
                                            &primary_for_bg,
                                            &primary_reading_bg,
                                        );
                                        let opts = NoteBuildOptions {
                                            sentence,
                                            term_audio,
                                            allow_duplicates: true,
                                            ..Default::default()
                                        };
                                        let anki = ycd.0.read().anki().clone();
                                        match anki
                                            .build_note(&entry, &opts)
                                            .and_then(|n| anki.add_notes(&[n]))
                                        {
                                            Ok(ids) => {
                                                if let (Some(tracker), Some(nid)) = (
                                                    last_mined.as_ref(),
                                                    ids.first().copied().flatten(),
                                                ) {
                                                    tracker.set_anki_note(nid as i64);
                                                }
                                                (
                                                    Some(SessionMineKind::AnkiDuplicate),
                                                    "Added".to_string(),
                                                    true,
                                                    false,
                                                )
                                            }
                                            Err(err) => {
                                                (None, format!("Err: {err}"), false, false)
                                            }
                                        }
                                    }
                                    MineMode::Default => {
                                        if queue_default {
                                            match drafts.insert_entry(
                                                &entry,
                                                sentence.as_deref(),
                                                None,
                                                None,
                                                &profile_for_bg,
                                            ) {
                                                Ok(id) => {
                                                    if let Some(ref tracker) = last_mined {
                                                        tracker.set_draft(id, &profile_for_bg);
                                                    }
                                                    (
                                                        Some(SessionMineKind::DraftSave),
                                                        "Saved".to_string(),
                                                        false,
                                                        true,
                                                    )
                                                }
                                                Err(derr) => (
                                                    None,
                                                    format!("Draft err: {derr}"),
                                                    false,
                                                    false,
                                                ),
                                            }
                                        } else {
                                            let term_audio = crate::term_audio::fetch_for_anki_note(
                                                &ycd,
                                                &primary_for_bg,
                                                &primary_reading_bg,
                                            );
                                            let opts = NoteBuildOptions {
                                                sentence: sentence.clone(),
                                                term_audio,
                                                ..Default::default()
                                            };
                                            let anki = ycd.0.read().anki().clone();
                                            match anki
                                                .build_note(&entry, &opts)
                                                .and_then(|n| anki.add_notes(&[n]))
                                            {
                                                Ok(ids) => {
                                                    if let Some(nid) = ids.first().copied().flatten()
                                                    {
                                                        if let Some(ref tracker) = last_mined {
                                                            tracker.set_anki_note(nid as i64);
                                                        }
                                                        (
                                                            Some(SessionMineKind::AnkiAdd),
                                                            "Added".to_string(),
                                                            true,
                                                            false,
                                                        )
                                                    } else {
                                                        (
                                                            None,
                                                            "Duplicate".to_string(),
                                                            false,
                                                            false,
                                                        )
                                                    }
                                                }
                                                Err(err) => match drafts.insert_entry(
                                                    &entry,
                                                    sentence.as_deref(),
                                                    None,
                                                    None,
                                                    &profile_for_bg,
                                                ) {
                                                    Ok(id) => {
                                                        if let Some(ref tracker) = last_mined {
                                                            tracker.set_draft(id, &profile_for_bg);
                                                        }
                                                        (
                                                            Some(SessionMineKind::DraftSave),
                                                            "Drafted".to_string(),
                                                            false,
                                                            true,
                                                        )
                                                    }
                                                    Err(derr) => (
                                                        None,
                                                        format!("Err: {err} / {derr}"),
                                                        false,
                                                        false,
                                                    ),
                                                },
                                            }
                                        }
                                    }
                                };

                                let session_count = if let Some(kind) = ok_kind {
                                    if added_to_anki {
                                        if let (Some(cache), Some(scope)) =
                                            (&anki_cache_bg, &scope_bg)
                                        {
                                            cache.insert_term(scope, &primary_for_bg);
                                        }
                                    }
                                    session_mined_bg
                                        .as_ref()
                                        .map(|s| s.record(&profile_for_bg, &primary_for_bg, kind))
                                        .unwrap_or(1)
                                } else {
                                    0
                                };

                                (ok_kind, status, added_to_anki, drafted, session_count)
                            })
                            .await;

                        if drafted {
                            if let Some(cb) = on_drafts_changed {
                                let _ = cx.update(|cx| cb(cx));
                            }
                        }

                        let _ = this.update(&mut cx, |this, cx| {
                            let active_profile = this.ycd.active_profile_name();
                            let drafted_terms =
                                this.drafts.drafted_terms_for_profile(&active_profile);
                            let updated_anki = if added_to_anki {
                                match (&anki_cache, &cache_scope) {
                                    (Some(cache), Some(scope)) => Some(cache.terms_for_scope(scope)),
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            let session_snapshot = session_mined
                                .as_ref()
                                .map(|s| s.snapshot_for_profile(&active_profile));

                            this.results_view.update(cx, |v, cx| {
                                v.set_drafted_terms(drafted_terms, cx);
                                if let Some(terms) = updated_anki {
                                    v.set_existing_anki_terms(terms, cx);
                                } else if added_to_anki {
                                    v.mark_term_in_anki(primary_term.clone(), cx);
                                }
                                if let Some(snapshot) = session_snapshot {
                                    v.set_session_mined(snapshot, cx);
                                }

                                if let Some(kind) = ok_kind {
                                    v.clear_anki_status(idx, cx);
                                    let verb = match kind {
                                        SessionMineKind::AnkiDuplicate => "Duplicated",
                                        SessionMineKind::AnkiAdd => "Added",
                                        SessionMineKind::DraftSave => "Saved",
                                    };
                                    v.flash_mine_feedback(
                                        idx,
                                        format!("{verb} ×{session_count}"),
                                        cx,
                                    );
                                } else {
                                    v.set_anki_status(idx, status.clone(), cx);
                                }
                            });

                            if let Some(kind) = ok_kind {
                                let verb = match kind {
                                    SessionMineKind::AnkiDuplicate => "Duplicated",
                                    SessionMineKind::AnkiAdd => "Added",
                                    SessionMineKind::DraftSave => "Saved",
                                };
                                let banner = if primary_term.trim().is_empty() {
                                    format!("{verb} ×{session_count}")
                                } else {
                                    format!("{verb} 「{primary_term}」 ×{session_count}")
                                };
                                this.show_feedback_banner(banner, false, session_count, cx);
                            } else {
                                this.show_feedback_banner(status, true, 0, cx);
                            }
                        });
                    }
                })
                .detach();
            }
            LookupResultsEvent::OpenInAnki { term } => {
                let ycd = this.ycd.clone();
                let term = term.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = ycd.0.read().anki().gui_browse_term(&term);
                    })
                    .detach();
            }
        });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if let Some(flag) = &this.active_flag {
                flag.store(active, Ordering::Relaxed);
            }
            if active && window.focused(cx).is_none() {
                window.focus(&this.focus_handle, cx);
            }
        })
        .detach();

        Self {
            ycd,
            drafts,
            ui_settings,
            callbacks,
            results_view,
            focus_handle,
            pinned: false,
            anki_check_gen: 0,
            feedback_banner: None,
            feedback_gen: 0,
            active_flag: None,
            _sub: sub,
        }
    }

    fn show_feedback_banner(
        &mut self,
        text: String,
        is_error: bool,
        session_count: u32,
        cx: &mut Context<Self>,
    ) {
        self.feedback_banner = Some((text, is_error, session_count));
        self.feedback_gen = self.feedback_gen.wrapping_add(1);
        let gen = self.feedback_gen;
        cx.notify();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(1800))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.feedback_gen == gen && this.feedback_banner.is_some() {
                        this.feedback_banner = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn set_result(
        &mut self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.pinned = false;
        self.feedback_banner = None;
        self.feedback_gen = self.feedback_gen.wrapping_add(1);
        self.check_anki_for_outcome(&outcome, cx);
        let active_profile = self.ycd.active_profile_name();
        let drafted = self.drafts.drafted_terms_for_profile(&active_profile);
        let cached_anki = cx
            .try_global::<SharedAnkiTermCache>()
            .map(|c| c.terms_for_active_profile(&self.ycd));
        let session_mined = cx
            .try_global::<SharedSessionMinedTerms>()
            .map(|s| s.snapshot_for_profile(&active_profile));
        let queue_default = self.ui_settings.queue_notes_by_default();
        self.results_view.update(cx, |v, cx| {
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_root_result(outcome, sentence, cx);
            v.set_drafted_terms(drafted, cx);
            if let Some(anki_terms) = cached_anki {
                v.set_existing_anki_terms(anki_terms, cx);
            }
            if let Some(session) = session_mined {
                v.set_session_mined(session, cx);
            }
        });
        cx.notify();
    }

    pub fn set_anki_status(&self, entry_idx: usize, status: String, cx: &mut App) {
        self.results_view.update(cx, |v, cx| {
            v.set_anki_status(entry_idx, status, cx);
        });
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub fn set_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        if self.pinned != pinned {
            self.pinned = pinned;
            cx.notify();
        }
    }

    pub fn set_active_flag(&mut self, flag: Arc<AtomicBool>) {
        self.active_flag = Some(flag);
    }

    pub fn current_snapshot(&self, cx: &App) -> Option<(LookupOutcome, Option<String>, bool)> {
        let rv = self.results_view.read(cx);
        let outcome = rv.current()?.clone();
        let sentence = rv.current_sentence().map(ToOwned::to_owned);
        Some((outcome, sentence, self.pinned))
    }

    pub fn current_query(&self, cx: &App) -> Option<String> {
        self.results_view
            .read(cx)
            .current()
            .and_then(|o| {
                if !o.matched_text.is_empty() {
                    Some(o.matched_text.clone())
                } else if !o.query.is_empty() {
                    Some(o.query.clone())
                } else {
                    None
                }
            })
    }

    pub fn results_view(&self) -> &Entity<LookupResultsView> {
        &self.results_view
    }

    fn check_anki_for_outcome(&mut self, outcome: &LookupOutcome, cx: &mut Context<Self>) {
        let mut terms = Vec::new();
        let mut seen = FastHashSet::new();
        for entry in &outcome.entries {
            for hw in &entry.headwords {
                if !hw.term.is_empty() && seen.insert(hw.term.clone()) {
                    terms.push(hw.term.clone());
                }
            }
        }
        if terms.is_empty() {
            return;
        }

        self.anki_check_gen = self.anki_check_gen.wrapping_add(1);
        let gen = self.anki_check_gen;
        let anki = self.ycd.0.read().anki().clone();
        let scope = active_anki_cache_scope(&self.ycd);
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let updated: Option<Arc<FastHashSet<String>>> = cx
                    .background_executor()
                    .spawn(async move {
                        let Ok(found_std) = anki.find_existing_terms(&terms) else {
                            return None;
                        };
                        let found: FastHashSet<String> = found_std.into_iter().collect();
                        if let (Some(cache), Some(scope)) = (&anki_cache, &scope) {
                            cache.reconcile_checked_terms(scope, &terms, &found);
                            Some(cache.terms_for_scope(scope))
                        } else {
                            Some(Arc::new(found))
                        }
                    })
                    .await;

                let Some(found) = updated else {
                    return;
                };

                let _ = this.update(&mut cx, |this, cx| {
                    if this.anki_check_gen != gen {
                        return;
                    }
                    this.results_view
                        .update(cx, |v, cx| v.set_existing_anki_terms(found, cx));
                });
            }
        })
        .detach();
    }

    fn render_header(&self, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().foreground;
        let active_profile = self.ycd.active_profile_name();
        let open_query = self.current_query(cx).unwrap_or_default();

        let mut header_left = h_flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("yomichan_rs"),
            )
            .child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(active_profile)),
            );

        if self.pinned {
            header_left = header_left.child(Tag::secondary().small().child("Pinned"));
        }

        if let Some((ref msg, is_error, count)) = self.feedback_banner {
            if is_error {
                header_left =
                    header_left.child(Tag::danger().small().child(SharedString::from(msg.clone())));
            } else {
                let base = session_mined_accent_color(count.max(1), cx.theme().mode.is_dark());
                let transparent = cx.theme().transparent;
                header_left = header_left.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(base.mix_oklab(transparent, 0.45))
                        .bg(base.mix_oklab(transparent, 0.2))
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(base)
                        .child(SharedString::from(msg.clone())),
                );
            }
        }

        let mut actions = h_flex().items_center().gap_1();
        if let Some(reg) = cx.try_global::<SharedUiActionRegistry>() {
            let slot_actions = reg.list(Some(SLOT_POPUP_HEADER));
            if !slot_actions.is_empty() {
                let rv = self.results_view.read(cx);
                let sentence = rv
                    .current_sentence()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| open_query.clone());
                let target = (!open_query.is_empty()).then(|| open_query.clone());
                let definition_hint = rv
                    .current()
                    .and_then(|o| o.entries.first())
                    .and_then(format_definition_hint);
                let source_lang = self.ycd.0.read().language().ok();
                let profile = self.ycd.active_profile_name();

                for (idx, action) in slot_actions.into_iter().enumerate() {
                    let icon =
                        resolve_icon_name(action.icon.as_deref()).unwrap_or(IconName::Sparkles);
                    let mut btn = Button::new(("ext-popup-slot-action", idx))
                        .outline()
                        .xsmall();
                    if action.icon.is_some() || action.label.is_none() {
                        btn = btn.icon(Icon::new(icon));
                    }
                    if let Some(label) = action.label.as_deref().filter(|s| !s.is_empty()) {
                        btn = btn.label(label.to_string());
                    }
                    if let Some(tip) = action.tooltip.as_deref().filter(|s| !s.is_empty()) {
                        btn = btn.tooltip(tip.to_string());
                    }
                    let reg_click = reg.clone();
                    let action_id = action.id.clone();
                    let text = sentence.clone();
                    let tgt = target.clone();
                    let lang = source_lang.clone();
                    let prof = profile.clone();
                    let hint = definition_hint.clone();
                    actions = actions.child(btn.on_click(move |ev: &ClickEvent, window, cx| {
                        let wb = window.window_bounds().get_bounds();
                        let pos = ev.position();
                        let screen_x = f32::from(wb.origin.x + pos.x);
                        let screen_y = f32::from(wb.origin.y + pos.y);
                        let anchor = PopupAnchor {
                            x: screen_x,
                            top_y: screen_y - 12.0,
                            bottom_y: screen_y + 12.0,
                        };
                        let ctx = UiActionContext {
                            action_id: action_id.clone(),
                            slot: SLOT_POPUP_HEADER.to_string(),
                            text: text.clone(),
                            target: tgt.clone(),
                            source_lang: lang.clone(),
                            profile: Some(prof.clone()),
                            definition_hint: hint.clone(),
                            anchor: Some(anchor),
                            auto_pin: false,
                        };
                        let reg_bg = reg_click.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let _ = reg_bg.invoke(ctx);
                            })
                            .detach();
                    }));
                }
            }
        }
        if let Some(on_open_search) = self.callbacks.on_open_search.clone() {
            actions = actions.child(
                Button::new("ext-popup-open-app")
                    .outline()
                    .xsmall()
                    .icon(Icon::new(IconName::ExternalLink))
                    .label("Open App")
                    .on_click(move |_, _, cx| {
                        on_open_search(open_query.clone(), cx);
                    }),
            );
        }
        actions = actions.child(
            Button::new("ext-popup-close")
                .xsmall()
                .ghost()
                .label("✕")
                .on_click(|_, window, _| window.remove_window()),
        );

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(header_left)
            .child(actions)
            .into_any_element()
    }
}

impl Render for DictionaryPopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let border = cx.theme().border;
        let header = self.render_header(cx);

        v_flex()
            .id("ext-popup-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape")
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    window.remove_window();
                    if let Some(on_dismiss) = this.callbacks.on_dismiss.clone() {
                        gpui_kit::App::defer(cx, move |cx| on_dismiss(cx));
                    }
                }
            }))
            .size_full()
            .min_h(px(0.0))
            .p_3()
            .gap_2()
            .rounded_xl()
            .bg(bg)
            .border_1()
            .border_color(border)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered && !this.pinned {
                    this.pinned = true;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if !this.pinned {
                        this.pinned = true;
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(self.results_view.clone()),
            )
    }
}

/// Computes GPUI window bounds for a floating popup of `(popup_w, popup_h)` anchored to
/// `anchor` on the matching display (falling back to the primary display).
pub fn popup_bounds_for_anchor(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, false, cx)
}

/// Same as [`popup_bounds_for_anchor`], except it prefers placing the popup directly below
/// `anchor.bottom_y` (ideal for dropdown popups opened from a top header toolbar).
pub fn popup_bounds_for_anchor_below(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, true, cx)
}

fn popup_bounds_for_anchor_with_preference(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    prefer_below: bool,
    cx: &App,
) -> Bounds<Pixels> {
    let display = anchor
        .and_then(|a| {
            cx.displays().into_iter().find(|d| {
                let b = d.bounds();
                let dx = f32::from(b.origin.x);
                let dy = f32::from(b.origin.y);
                let dw = f32::from(b.size.width);
                let dh = f32::from(b.size.height);
                a.x >= dx && a.x <= dx + dw && a.top_y >= dy && a.top_y <= dy + dh
            })
        })
        .or_else(|| cx.primary_display());

    match display {
        Some(display) => {
            let b = display.bounds();
            let (x, y) = if prefer_below {
                compute_popup_origin_below(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            } else {
                compute_popup_origin(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            };
            Bounds {
                origin: Point::new(px(x), px(y)),
                size: Size::new(px(popup_w), px(popup_h)),
            }
        }
        None => Bounds::centered(None, gpui_kit::size(px(popup_w), px(popup_h)), cx),
    }
}

#[derive(Clone)]
struct SuspendedPopup {
    ycd: SharedYomichan,
    drafts: PendingNotesDb,
    ui_settings: SharedUiSettings,
    callbacks: PopupCallbacks,
    outcome: LookupOutcome,
    sentence: Option<String>,
    pinned: bool,
    bounds: WindowBounds,
}

/// Shared handle managing the lifecycle and positioning of a single floating
/// [`DictionaryPopupView`] window.
#[derive(Clone, Default)]
pub struct PopupController {
    slot: Rc<RefCell<Option<(AnyWindowHandle, Entity<DictionaryPopupView>)>>>,
    suspended: Rc<RefCell<Option<SuspendedPopup>>>,
    active_flag: Arc<AtomicBool>,
}

impl PopupController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.slot.borrow().is_some()
    }

    pub fn active_flag(&self) -> Arc<AtomicBool> {
        self.active_flag.clone()
    }

    pub fn on_window_closed(&self, closed_id: WindowId) {
        if let Ok(mut guard) = self.slot.try_borrow_mut() {
            if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                *guard = None;
                self.active_flag.store(false, Ordering::Relaxed);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_or_update(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        cx: &mut App,
    ) {
        *self.suspended.borrow_mut() = None;
        let bounds =
            popup_bounds_for_anchor(anchor, DEFAULT_POPUP_WIDTH, DEFAULT_POPUP_HEIGHT, cx);
        let existing = self.slot.borrow().clone();
        if let Some((handle, view)) = existing {
            let mut needs_reposition = false;
            let o = outcome.clone();
            let s = sentence.clone();
            let updated = handle.update(cx, |_, window, cx| {
                if anchor.is_some() {
                    let cur = window.window_bounds().get_bounds().origin;
                    let dx = (f32::from(cur.x) - f32::from(bounds.origin.x)).abs();
                    let dy = (f32::from(cur.y) - f32::from(bounds.origin.y)).abs();
                    if dx > 48.0 || dy > 48.0 {
                        needs_reposition = true;
                    }
                }
                if !needs_reposition {
                    view.update(cx, |v, cx| v.set_result(o, s, cx));
                    window.refresh();
                }
            });
            if updated.is_ok() && !needs_reposition {
                return;
            }
            let prev = self.slot.borrow_mut().take();
            if let Some((prev_handle, _)) = prev {
                let _ = prev_handle.update(cx, |_, window, _| window.remove_window());
            }
        }

        self.open_window_at(
            ycd,
            drafts,
            ui_settings,
            callbacks,
            outcome,
            sentence,
            false,
            WindowBounds::Windowed(bounds),
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_window_at(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        pinned: bool,
        window_bounds: WindowBounds,
        cx: &mut App,
    ) {
        let opts = WindowOptions {
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            window_background: WindowBackgroundAppearance::Opaque,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            window_bounds: Some(window_bounds),
            ..Default::default()
        };

        let ycd_p = ycd.clone();
        let drafts_p = drafts.clone();
        let ui_p = ui_settings.clone();
        let callbacks_p = callbacks.clone();
        let flag = self.active_flag.clone();
        if let Ok((handle, view)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                let mut v =
                    DictionaryPopupView::new(ycd_p, drafts_p, ui_p, callbacks_p, window, cx);
                v.set_active_flag(flag);
                v.set_result(outcome, sentence, cx);
                v.set_pinned(pinned, cx);
                v
            })
        }) {
            *self.slot.borrow_mut() = Some((handle, view));
        }
    }

    pub fn hide(&self, force: bool, cx: &mut App) {
        if !force {
            let is_pinned = self
                .slot
                .borrow()
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).is_pinned());
            if is_pinned {
                return;
            }
        }
        *self.suspended.borrow_mut() = None;
        self.active_flag.store(false, Ordering::Relaxed);
        let popup = self.slot.borrow_mut().take();
        if let Some((handle, _)) = popup {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }

    /// Temporarily hides the floating popup while preserving its state and bounds,
    /// unless the user is currently interacting with it.
    pub fn suspend(&self, cx: &mut App) {
        if self.active_flag.load(Ordering::Relaxed) {
            return;
        }
        let existing = self.slot.borrow().clone();
        let Some((handle, view)) = existing else {
            return;
        };

        let mut should_suspend = false;
        let mut captured: Option<SuspendedPopup> = None;
        let _ = handle.update(cx, |_, window, cx| {
            if window.is_window_active() {
                self.active_flag.store(true, Ordering::Relaxed);
                return;
            }
            should_suspend = true;
            let bounds = window.window_bounds();
            let view_ref = view.read(cx);
            if let Some((outcome, sentence, pinned)) = view_ref.current_snapshot(cx) {
                captured = Some(SuspendedPopup {
                    ycd: view_ref.ycd.clone(),
                    drafts: view_ref.drafts.clone(),
                    ui_settings: view_ref.ui_settings.clone(),
                    callbacks: view_ref.callbacks.clone(),
                    outcome,
                    sentence,
                    pinned,
                    bounds,
                });
            }
            window.remove_window();
        });

        if should_suspend {
            self.slot.borrow_mut().take();
            self.active_flag.store(false, Ordering::Relaxed);
            *self.suspended.borrow_mut() = captured;
        }
    }

    /// Restores a previously suspended floating popup at its saved bounds and state.
    pub fn restore(&self, cx: &mut App) {
        let Some(saved) = self.suspended.borrow_mut().take() else {
            return;
        };
        if self.slot.borrow().is_some() {
            return;
        }
        self.open_window_at(
            &saved.ycd,
            &saved.drafts,
            &saved.ui_settings,
            &saved.callbacks,
            saved.outcome,
            saved.sentence,
            saved.pinned,
            saved.bounds,
            cx,
        );
    }

    pub fn set_anki_status(&self, entry_idx: usize, status: String, cx: &mut App) {
        let existing = self.slot.borrow().clone();
        if let Some((handle, view)) = existing {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.set_anki_status(entry_idx, status, cx));
                window.refresh();
            });
        }
    }

    pub fn current_query(&self, cx: &App) -> Option<String> {
        self.slot
            .borrow()
            .as_ref()
            .and_then(|(_, view)| view.read(cx).current_query(cx))
    }
}
