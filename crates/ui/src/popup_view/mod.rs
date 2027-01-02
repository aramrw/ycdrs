mod controller;
mod mining;

pub use controller::{PopupController, popup_bounds_for_anchor, popup_bounds_for_anchor_below};

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, ClickEvent, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ModifiersChangedEvent, MouseButton,
    ParentElement, Pixels, Point, Render, SharedString, Size, StatefulInteractiveElement as _,
    Styled, Task, Window,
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
use ycdrs_ipc::{
    PopupAnchor, SLOT_POPUP_HEADER, SelectedEntrySnapshot, SelectedEntrySource, UiActionContext,
};
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;

use crate::anki_cache::{
    SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::PendingNotesDb;
use crate::hover_popup::{
    HoverPopupOverlay, HoverScanConfig, HoverScanTracker, ScanAction, lookup_hover_hit,
};
use crate::lookup_view::{LookupResultsEvent, LookupResultsView, MineMode, session_mined_accent_color};
use crate::scan_text::ScanHoverHit;
use crate::service::{LookupOutcome, SharedYomichan, lookup_text};
use crate::ui_actions::{SharedUiActionRegistry, format_definition_hint, resolve_icon_name};
use crate::ui_config::{ResolvedPopupSurface, SharedUiSettings};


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
    pub(super) ycd: SharedYomichan,
    pub(super) drafts: PendingNotesDb,
    pub(super) ui_settings: SharedUiSettings,
    pub(super) callbacks: PopupCallbacks,
    pub(super) results_view: Entity<LookupResultsView>,
    hover_overlay: Entity<HoverPopupOverlay>,
    child_popup: PopupController,
    child_tracker: HoverScanTracker,
    child_scan_gen: u64,
    child_scan_task: Option<Task<()>>,
    nesting_depth: usize,
    focus_handle: FocusHandle,
    pinned: bool,
    anki_check_gen: u64,
    feedback_banner: Option<(String, bool, u32)>,
    feedback_gen: u64,
    dwell_task: Option<Task<()>>,
    dwell_gen: u64,
    active_flag: Option<Arc<AtomicBool>>,
    active_count: Arc<AtomicUsize>,
    is_active_local: bool,
    _sub: gpui_kit::Subscription,
}

impl Drop for DictionaryPopupView {
    fn drop(&mut self) {
        if self.is_active_local {
            self.is_active_local = false;
            let prev = self
                .active_count
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |c| {
                    Some(c.saturating_sub(1))
                })
                .unwrap_or(0);
            if prev <= 1 {
                if let Some(flag) = &self.active_flag {
                    flag.store(false, Ordering::Relaxed);
                }
            }
        }
    }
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
        let hover_enabled = ui_settings.hover_popups_enabled() && ui_settings.hover_max_depth() > 0;
        let stylesheets = crate::css::load_compiled_stylesheets(&ycd);
        let results_view = cx.new(|cx| {
            let mut v = LookupResultsView::new_with_stylesheets(stylesheets, window, cx);
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(hover_enabled, cx);
            v
        });

        let results_weak_for_hl = results_view.downgrade();
        let ycd_ov = ycd.clone();
        let drafts_ov = drafts.clone();
        let ui_ov = ui_settings.clone();
        let callbacks_ov = callbacks.clone();
        let hover_overlay = cx.new(|cx| {
            HoverPopupOverlay::new(ycd_ov, Some(drafts_ov), Some(ui_ov), callbacks_ov, cx)
                .with_root_highlight_callback(move |hl, cx| {
                    let _ = results_weak_for_hl.update(cx, |v, cx| v.set_scan_highlight(hl, cx));
                })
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
                this.mine_entry(*entry_idx, entry.clone(), sentence.clone(), *mode, cx);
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
            LookupResultsEvent::HoverScan(hit) => {
                this.handle_hover_scan(hit.clone(), window, cx);
            }
        });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.update_local_active(active);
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
            hover_overlay,
            child_popup: PopupController::new(),
            child_tracker: HoverScanTracker::new(),
            child_scan_gen: 0,
            child_scan_task: None,
            nesting_depth: 0,
            focus_handle,
            pinned: false,
            anki_check_gen: 0,
            feedback_banner: None,
            feedback_gen: 0,
            dwell_task: None,
            dwell_gen: 0,
            active_flag: None,
            active_count: Arc::new(AtomicUsize::new(0)),
            is_active_local: false,
            _sub: sub,
        }
    }

    fn update_local_active(&mut self, active: bool) {
        if self.is_active_local == active {
            return;
        }
        self.is_active_local = active;
        let next_count = if active {
            self.active_count.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.active_count
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |c| {
                    Some(c.saturating_sub(1))
                })
                .unwrap_or(0)
                .saturating_sub(1)
        };
        if let Some(flag) = &self.active_flag {
            flag.store(next_count > 0, Ordering::Relaxed);
        }
    }

    pub(super) fn active_count_handle(&self) -> Arc<AtomicUsize> {
        self.active_count.clone()
    }

    pub fn nesting_depth(&self) -> usize {
        self.nesting_depth
    }

    pub fn set_nesting_depth(&mut self, depth: usize, cx: &mut Context<Self>) {
        self.nesting_depth = depth;
        let can_scan = self.ui_settings.hover_popups_enabled()
            && depth < usize::from(self.ui_settings.hover_max_depth());
        self.results_view
            .update(cx, |v, cx| v.set_hover_scan_enabled(can_scan, cx));
    }

    pub fn hide_children(&mut self, cx: &mut Context<Self>) {
        self.child_scan_task.take();
        self.child_scan_gen = self.child_scan_gen.wrapping_add(1);
        self.child_tracker.reset_dispatched();
        self.hover_overlay.update(cx, |o, cx| o.dismiss_all(cx));
        self.child_popup.hide(true, cx);
        self.results_view
            .update(cx, |v, cx| v.set_scan_highlight(None, cx));
    }

    fn handle_hover_scan(
        &mut self,
        hit: Option<ScanHoverHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = HoverScanConfig::from_settings(Some(&self.ui_settings));
        let max_depth = usize::from(self.ui_settings.hover_max_depth());
        if !cfg.enabled || self.nesting_depth >= max_depth {
            self.child_tracker.on_hover_hit(None, &cfg);
            return;
        }
        match self.ui_settings.hover_popup_mode().resolve_for_popup() {
            ResolvedPopupSurface::InWindow => {
                self.hover_overlay.update(cx, |o, cx| {
                    o.handle_hover_hit(0, hit, window, cx);
                });
            }
            ResolvedPopupSurface::FloatingWindow => {
                if let ScanAction::Lookup(h) = self.child_tracker.on_hover_hit(hit, &cfg) {
                    self.spawn_floating_child_lookup(h, cfg.debounce_ms, window, cx);
                }
            }
        }
    }

    fn spawn_floating_child_lookup(
        &mut self,
        hit: ScanHoverHit,
        debounce_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.child_scan_task.take();
        self.child_scan_gen = self.child_scan_gen.wrapping_add(1);
        let gen = self.child_scan_gen;
        let ycd = self.ycd.clone();

        self.child_scan_task = Some(cx.spawn_in(window, async move |this, cx| {
            if debounce_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(debounce_ms))
                    .await;
            }
            let hit_for_bg = hit.clone();
            let result = cx
                .background_executor()
                .spawn(async move { lookup_hover_hit(&ycd, &hit_for_bg) })
                .await;
            let Some((highlight, outcome, sentence)) = result else {
                return;
            };

            let _ = this.update_in(cx, |this, _window, cx| {
                if this.child_scan_gen != gen {
                    return;
                }
                if this.nesting_depth >= usize::from(this.ui_settings.hover_max_depth()) {
                    return;
                }
                this.results_view
                    .update(cx, |v, cx| v.set_scan_highlight(Some(highlight), cx));
                let mut child_callbacks = this.callbacks.clone();
                let parent_weak = cx.entity().downgrade();
                child_callbacks.on_dismiss = Some(Rc::new(move |cx| {
                    let _ = parent_weak.update(cx, |parent, cx| {
                        parent.child_tracker.reset_dispatched();
                        parent
                            .results_view
                            .update(cx, |v, cx| v.set_scan_highlight(None, cx));
                    });
                }));
                this.child_popup.show_or_update_below(
                    &this.ycd,
                    &this.drafts,
                    &this.ui_settings,
                    &child_callbacks,
                    outcome,
                    Some(sentence),
                    Some(hit.screen_anchor),
                    this.nesting_depth + 1,
                    cx,
                );
            });
        }));
    }

    pub(super) fn show_feedback_banner(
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
        self.hide_children(cx);
        self.pinned = false;
        self.feedback_banner = None;
        self.feedback_gen = self.feedback_gen.wrapping_add(1);
        self.schedule_popup_dwell(&outcome, cx);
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
        let can_scan = self.ui_settings.hover_popups_enabled()
            && self.nesting_depth < usize::from(self.ui_settings.hover_max_depth());
        self.results_view.update(cx, |v, cx| {
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(can_scan, cx);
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
        self.active_flag = Some(flag.clone());
        self.child_popup = PopupController::new_child(flag, self.active_count.clone());
    }

    pub(super) fn set_active_tracking(
        &mut self,
        flag: Arc<AtomicBool>,
        count: Arc<AtomicUsize>,
    ) {
        self.active_flag = Some(flag.clone());
        self.active_count = count.clone();
        self.child_popup = PopupController::new_child(flag, count);
    }

    pub fn current_snapshot(&self, cx: &App) -> Option<(LookupOutcome, Option<String>, bool)> {
        let rv = self.results_view.read(cx);
        let outcome = rv.current()?.clone();
        let sentence = rv.current_sentence().map(ToOwned::to_owned);
        Some((outcome, sentence, self.pinned))
    }

    pub fn selected_index(&self, cx: &App) -> usize {
        self.results_view.read(cx).selected_index()
    }

    pub fn select_entry(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.results_view.update(cx, |v, cx| v.select_entry(idx, cx));
    }

    pub fn selected_entry_snapshot(&self, cx: &App) -> Option<SelectedEntrySnapshot> {
        let (entry_idx, entry, query, matched_text, sentence) =
            self.results_view.read(cx).selected_entry_snapshot()?;
        Some(SelectedEntrySnapshot {
            source: SelectedEntrySource::Popup,
            entry_idx,
            entry,
            query,
            matched_text,
            sentence,
        })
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

    fn schedule_popup_dwell(&mut self, outcome: &LookupOutcome, cx: &mut Context<Self>) {
        self.dwell_task.take();
        self.dwell_gen = self.dwell_gen.wrapping_add(1);
        if outcome.entries.is_empty() {
            return;
        }
        let gen = self.dwell_gen;
        let outcome_bg = outcome.clone();
        self.dwell_task = Some(cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.dwell_gen != gen {
                        return;
                    }
                    let profile = this.ycd.active_profile_name();
                    if let Some(hist) = cx.try_global::<crate::history::SharedRecentLookups>() {
                        hist.record_outcome(&profile, &outcome_bg);
                    }
                    if this.ui_settings.stats().is_lookup_tracking_active() {
                        if let Some(stats) = cx.try_global::<crate::stats::SharedStats>() {
                            let primary_term = outcome_bg
                                .entries
                                .first()
                                .and_then(|e| e.headwords.first())
                                .map(|hw| hw.term.trim())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| outcome_bg.matched_text.trim());
                            let anki_meta = cx
                                .try_global::<SharedAnkiTermCache>()
                                .and_then(|c| c.term_meta_for_active_profile(&this.ycd, primary_term));
                            let in_drafts = this
                                .drafts
                                .drafted_terms_for_profile(&profile)
                                .contains(&primary_term.to_lowercase());
                            let lang = this.ycd.0.read().language().unwrap_or_default();
                            if let Some(ev) = crate::stats::lookup_event_from_outcome(
                                &outcome_bg,
                                &profile,
                                &lang,
                                crate::stats::LookupSource::Popup,
                                anki_meta,
                                in_drafts,
                            ) {
                                stats.record_lookup(ev);
                            }
                        }
                    }
                });
            }
        }));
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
                let target = rv
                    .selected_entry()
                    .and_then(|e| e.headwords.first())
                    .map(|hw| hw.term.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!open_query.is_empty()).then(|| open_query.clone()));
                let definition_hint = rv
                    .selected_entry()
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
                            surrounding_context: None,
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
                .on_click(cx.listener(|this, _, window, cx| {
                    this.hide_children(cx);
                    window.remove_window();
                })),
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
            .relative()
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                let cfg = HoverScanConfig::from_settings(Some(&this.ui_settings));
                let max_depth = usize::from(this.ui_settings.hover_max_depth());
                if !cfg.enabled || this.nesting_depth >= max_depth {
                    return;
                }
                match this.ui_settings.hover_popup_mode().resolve_for_popup() {
                    ResolvedPopupSurface::InWindow => {
                        this.hover_overlay.update(cx, |o, cx| {
                            o.handle_modifiers_changed(ev.modifiers, window, cx);
                        });
                    }
                    ResolvedPopupSurface::FloatingWindow => {
                        if let ScanAction::Lookup(h) =
                            this.child_tracker.on_modifiers_changed(ev.modifiers, &cfg)
                        {
                            this.spawn_floating_child_lookup(h, 0, window, cx);
                        }
                    }
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if !ev.keystroke.modifiers.platform && !ev.keystroke.modifiers.control {
                    if key.eq_ignore_ascii_case("down") {
                        cx.stop_propagation();
                        this.results_view
                            .update(cx, |v, cx| v.select_delta(1, cx));
                        return;
                    } else if key.eq_ignore_ascii_case("up") {
                        cx.stop_propagation();
                        this.results_view
                            .update(cx, |v, cx| v.select_delta(-1, cx));
                        return;
                    }
                }
                if key.eq_ignore_ascii_case("escape")
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    let popped_overlay = this.hover_overlay.update(cx, |o, cx| o.pop_top(cx));
                    if popped_overlay {
                        return;
                    }
                    if this.child_popup.is_open() {
                        this.child_popup.hide(true, cx);
                        this.child_tracker.reset_dispatched();
                        this.results_view
                            .update(cx, |v, cx| v.set_scan_highlight(None, cx));
                        return;
                    }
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
                    this.hide_children(cx);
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
            .child(self.hover_overlay.clone())
    }
}
