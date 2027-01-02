use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Bounds, Context, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId, Modifiers,
    MouseButton, ParentElement, Pixels, Point, Render, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window,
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
use ycdrs_ipc::PopupAnchor;
use yomichan_rs::TermDictionaryEntry;
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::FastHashSet;
use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::{PendingNotesDb, SharedLastMinedTarget};
use crate::lookup_view::{LookupResultsEvent, LookupResultsView, MineMode, session_mined_accent_color};
use crate::popup_view::PopupCallbacks;
use crate::scan_text::{ActiveScanHighlight, ScanHoverHit};
use crate::service::{LookupOutcome, SharedYomichan, lookup_text};
use crate::ui_config::SharedUiSettings;

use super::scanner::{HoverScanConfig, HoverScanTracker, ScanAction, lookup_hover_hit};

/// Computes the bounds for an in-window Yomitan-style hover popup positioned near `anchor`
/// within a viewport of size `(viewport_w, viewport_h)`.
///
/// Prefers placing the popup directly below `anchor.bottom_y`, flipping above `anchor.top_y`
/// when space below is insufficient and more room exists above.
pub fn compute_in_window_popup_rect(
    anchor: PopupAnchor,
    viewport_w: f32,
    viewport_h: f32,
    _depth: usize,
) -> Bounds<Pixels> {
    let margin = 12.0;
    let gap = 6.0;

    let max_w = (viewport_w - margin * 2.0).max(160.0);
    let max_h = (viewport_h - margin * 2.0).max(120.0);
    let width = max_w.clamp(280.0_f32.min(max_w), 560.0);
    let height = max_h.clamp(200.0_f32.min(max_h), 340.0);

    let min_x = margin;
    let max_x = (viewport_w - width - margin).max(min_x);
    let x = (anchor.x - 36.0).clamp(min_x, max_x);

    let space_below = viewport_h - anchor.bottom_y - margin;
    let space_above = anchor.top_y - margin;
    let min_y = margin;
    let max_y = (viewport_h - height - margin).max(min_y);

    let y = if space_below >= height + gap || space_below >= space_above {
        (anchor.bottom_y + gap).clamp(min_y, max_y)
    } else {
        (anchor.top_y - height - gap).clamp(min_y, max_y)
    };

    Bounds {
        origin: Point::new(px(x), px(y)),
        size: Size::new(px(width), px(height)),
    }
}

struct BoundsProbe {
    bounds_cell: Rc<Cell<Bounds<Pixels>>>,
}

impl Element for BoundsProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = gpui_kit::Style::default();
        style.size.width = gpui_kit::relative(1.0).into();
        style.size.height = gpui_kit::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        self.bounds_cell.set(bounds);
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

struct OverlayPopupFrame {
    depth: usize,
    results_view: Entity<LookupResultsView>,
    anchor: PopupAnchor,
    tracker: HoverScanTracker,
    anki_check_gen: u64,
    feedback_banner: Option<(String, bool, u32)>,
    feedback_gen: u64,
    _sub: Subscription,
}

/// Reusable in-window Yomitan-style nested hover popup stack.
///
/// Embed inside any `.relative()` container by rendering `self.hover_overlay.clone()` as the
/// last child so popups layer smoothly over the host content without stealing focus or
/// creating OS windows.
pub struct HoverPopupOverlay {
    ycd: SharedYomichan,
    drafts: Option<PendingNotesDb>,
    ui_settings: Option<SharedUiSettings>,
    callbacks: PopupCallbacks,
    frames: Vec<OverlayPopupFrame>,
    root_tracker: HoverScanTracker,
    scan_gen: u64,
    scan_task: Option<Task<()>>,
    dwell_gen: u64,
    dwell_task: Option<Task<()>>,
    container_bounds: Rc<Cell<Bounds<Pixels>>>,
    on_root_highlight: Option<Rc<dyn Fn(Option<ActiveScanHighlight>, &mut App)>>,
}

impl HoverPopupOverlay {
    pub fn new(
        ycd: SharedYomichan,
        drafts: Option<PendingNotesDb>,
        ui_settings: Option<SharedUiSettings>,
        callbacks: PopupCallbacks,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            ycd,
            drafts,
            ui_settings,
            callbacks,
            frames: Vec::new(),
            root_tracker: HoverScanTracker::new(),
            scan_gen: 0,
            scan_task: None,
            dwell_gen: 0,
            dwell_task: None,
            container_bounds: Rc::new(Cell::new(Bounds::default())),
            on_root_highlight: None,
        }
    }

    pub fn with_root_highlight_callback(
        mut self,
        cb: impl Fn(Option<ActiveScanHighlight>, &mut App) + 'static,
    ) -> Self {
        self.on_root_highlight = Some(Rc::new(cb));
        self
    }

    pub fn set_drafts(&mut self, drafts: Option<PendingNotesDb>) {
        self.drafts = drafts;
    }

    fn schedule_hover_dwell(&mut self, outcome: &LookupOutcome, cx: &mut Context<Self>) {
        self.dwell_task.take();
        self.dwell_gen = self.dwell_gen.wrapping_add(1);
        if outcome.entries.is_empty() {
            return;
        }
        let gen = self.dwell_gen;
        let outcome_bg = outcome.clone();
        self.dwell_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.dwell_gen != gen || this.frames.is_empty() {
                        return;
                    }
                    let profile = this.ycd.active_profile_name();
                    if let Some(hist) = cx.try_global::<crate::history::SharedRecentLookups>() {
                        hist.record_outcome(&profile, &outcome_bg);
                    }
                    let track_lookups = this
                        .ui_settings
                        .as_ref()
                        .or_else(|| cx.try_global::<SharedUiSettings>())
                        .is_none_or(|s| s.stats().is_lookup_tracking_active());
                    if track_lookups {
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
                                .effective_drafts(cx)
                                .is_some_and(|db| {
                                    db.drafted_terms_for_profile(&profile)
                                        .contains(&primary_term.to_lowercase())
                                });
                            let lang = this.ycd.0.read().language().unwrap_or_default();
                            if let Some(ev) = crate::stats::lookup_event_from_outcome(
                                &outcome_bg,
                                &profile,
                                &lang,
                                crate::stats::LookupSource::Hover,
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

    pub fn set_ui_settings(&mut self, ui_settings: Option<SharedUiSettings>) {
        self.ui_settings = ui_settings;
    }

    pub fn is_open(&self) -> bool {
        !self.frames.is_empty()
    }

    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    fn effective_max_depth(&self, cx: &App) -> usize {
        self.ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .map(|s| usize::from(s.hover_max_depth()))
            .unwrap_or(4)
    }

    fn effective_scan_config(&self, cx: &App) -> HoverScanConfig {
        let settings = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>());
        HoverScanConfig::from_settings(settings)
    }

    fn effective_drafts(&self, cx: &App) -> Option<PendingNotesDb> {
        self.drafts
            .clone()
            .or_else(|| cx.try_global::<PendingNotesDb>().cloned())
    }

    fn queue_notes_default(&self, cx: &App) -> bool {
        self.ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .map(SharedUiSettings::queue_notes_by_default)
            .unwrap_or(true)
    }

    fn set_parent_highlight(
        &self,
        parent_depth: usize,
        highlight: Option<ActiveScanHighlight>,
        cx: &mut Context<Self>,
    ) {
        if parent_depth == 0 {
            if let Some(cb) = &self.on_root_highlight {
                cb(highlight, cx);
            }
        } else if let Some(parent_frame) = self.frames.get(parent_depth - 1) {
            parent_frame
                .results_view
                .update(cx, |v, cx| v.set_scan_highlight(highlight, cx));
        }
    }

    fn tracker_mut(&mut self, depth: usize) -> Option<&mut HoverScanTracker> {
        if depth == 0 {
            Some(&mut self.root_tracker)
        } else {
            self.frames.get_mut(depth - 1).map(|f| &mut f.tracker)
        }
    }

    fn sync_frame_caches(&self, frame: &OverlayPopupFrame, cx: &mut Context<Self>) {
        let active_profile = self.ycd.active_profile_name();
        let drafted = self
            .effective_drafts(cx)
            .map(|db| db.drafted_terms_for_profile(&active_profile))
            .unwrap_or_else(|| Arc::new(FastHashSet::new()));
        let cached_anki = cx
            .try_global::<SharedAnkiTermCache>()
            .map(|c| c.terms_for_active_profile(&self.ycd));
        let session_mined = cx
            .try_global::<SharedSessionMinedTerms>()
            .map(|s| s.snapshot_for_profile(&active_profile));
        let queue_default = self.queue_notes_default(cx);
        let max_depth = self.effective_max_depth(cx);
        let can_nest = frame.depth < max_depth;
        frame.results_view.update(cx, |v, cx| {
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(can_nest, cx);
            v.set_drafted_terms(drafted, cx);
            if let Some(anki_terms) = cached_anki {
                v.set_existing_anki_terms(anki_terms, cx);
            }
            if let Some(session) = session_mined {
                v.set_session_mined(session, cx);
            }
        });
    }

    /// Syncs stylesheets, draft state, Anki cache, and hover-nesting depth on all open frames.
    pub fn sync_caches(&mut self, cx: &mut Context<Self>) {
        let stylesheets = crate::css::load_compiled_stylesheets(&self.ycd);
        for frame in &self.frames {
            let ss = Arc::clone(&stylesheets);
            frame
                .results_view
                .update(cx, |v, cx| v.set_stylesheets(ss, cx));
            self.sync_frame_caches(frame, cx);
        }
    }

    /// Handles a character hover event from `source_depth` (`0` = host view, `1..` = popup frame).
    pub fn handle_hover_hit(
        &mut self,
        source_depth: usize,
        hit: Option<ScanHoverHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = self.effective_scan_config(cx);
        let max_depth = self.effective_max_depth(cx);
        if source_depth >= max_depth {
            if let Some(tracker) = self.tracker_mut(source_depth) {
                tracker.on_hover_hit(None, &cfg);
            }
            return;
        }
        let action = match self.tracker_mut(source_depth) {
            Some(tracker) => tracker.on_hover_hit(hit, &cfg),
            None => return,
        };
        if let ScanAction::Lookup(hit) = action {
            self.spawn_lookup_for_hit(source_depth, hit, cfg.debounce_ms, window, cx);
        }
    }

    /// Handles a modifier key change on the host window so pressing the trigger key while the
    /// cursor is stationary over a word opens the popup immediately.
    pub fn handle_modifiers_changed(
        &mut self,
        mods: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = self.effective_scan_config(cx);
        let max_depth = self.effective_max_depth(cx);

        // Prefer the deepest level currently holding a stationary pointer hit.
        let mut target: Option<(usize, ScanHoverHit)> = None;
        for idx in (0..self.frames.len()).rev() {
            let depth = self.frames[idx].depth;
            if depth < max_depth && self.frames[idx].tracker.has_pointer_hit() {
                if let ScanAction::Lookup(hit) = self.frames[idx].tracker.on_modifiers_changed(mods, &cfg) {
                    target = Some((depth, hit));
                }
                break;
            }
        }
        if target.is_none() && max_depth > 0 {
            if let ScanAction::Lookup(hit) = self.root_tracker.on_modifiers_changed(mods, &cfg) {
                target = Some((0, hit));
            }
        }

        if let Some((source_depth, hit)) = target {
            self.spawn_lookup_for_hit(source_depth, hit, 0, window, cx);
        }
    }

    fn spawn_lookup_for_hit(
        &mut self,
        source_depth: usize,
        hit: ScanHoverHit,
        debounce_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scan_task.take();
        self.scan_gen = self.scan_gen.wrapping_add(1);
        let gen = self.scan_gen;
        let ycd = self.ycd.clone();
        let target_depth = source_depth + 1;

        self.scan_task = Some(cx.spawn_in(window, async move |this, cx| {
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
            let _ = this.update_in(cx, |this, window, cx| {
                if this.scan_gen != gen {
                    return;
                }
                if target_depth > this.effective_max_depth(cx) {
                    return;
                }
                this.show_at_depth(
                    target_depth,
                    highlight,
                    outcome,
                    Some(sentence),
                    hit.window_anchor,
                    window,
                    cx,
                );
            });
        }));
    }

    /// Opens or updates a popup frame at `depth` (`>= 1`), closing any deeper frames.
    #[allow(clippy::too_many_arguments)]
    pub fn show_at_depth(
        &mut self,
        depth: usize,
        highlight: ActiveScanHighlight,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: PopupAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if depth == 0 {
            return;
        }
        let max_depth = self.effective_max_depth(cx);
        if depth > max_depth {
            return;
        }

        // Truncate any frames strictly deeper than `depth`.
        if self.frames.len() > depth {
            self.frames.truncate(depth);
        }

        // Highlight the matched word on the parent level.
        self.set_parent_highlight(depth - 1, Some(highlight), cx);

        if let Some(existing) = self.frames.get_mut(depth - 1) {
            existing.anchor = anchor;
            existing.feedback_banner = None;
            existing.feedback_gen = existing.feedback_gen.wrapping_add(1);
            existing.tracker.clear();
            let rv = existing.results_view.clone();
            rv.update(cx, |v, cx| {
                v.set_root_result(outcome.clone(), sentence, cx);
                v.set_hover_scan_enabled(depth < max_depth, cx);
            });
            let _ = existing;
            self.sync_frame_caches(&self.frames[depth - 1], cx);
            self.schedule_hover_dwell(&outcome, cx);
            self.check_anki_for_frame(depth, &outcome, cx);
            cx.notify();
            return;
        }

        let stylesheets = crate::css::load_compiled_stylesheets(&self.ycd);
        let queue_default = self.queue_notes_default(cx);
        let can_nest = depth < max_depth;
        let results_view = cx.new(|cx| {
            let mut v = LookupResultsView::new_with_stylesheets(stylesheets, window, cx);
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(can_nest, cx);
            v.set_root_result(outcome.clone(), sentence, cx);
            v
        });

        let sub = cx.subscribe_in(&results_view, window, move |this, _, ev, window, cx| match ev {
            LookupResultsEvent::RecursiveLookup(query) => {
                this.run_recursive_lookup(depth, query.clone(), cx);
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
                this.mine_entry(depth, *entry_idx, entry.clone(), sentence.clone(), *mode, cx);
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
                this.handle_hover_hit(depth, hit.clone(), window, cx);
            }
        });

        let frame = OverlayPopupFrame {
            depth,
            results_view,
            anchor,
            tracker: HoverScanTracker::new(),
            anki_check_gen: 0,
            feedback_banner: None,
            feedback_gen: 0,
            _sub: sub,
        };
        self.sync_frame_caches(&frame, cx);
        self.frames.push(frame);
        self.schedule_hover_dwell(&outcome, cx);
        self.check_anki_for_frame(depth, &outcome, cx);
        cx.notify();
    }

    /// Closes the topmost popup frame, clearing its parent highlight. Returns `true` if closed.
    pub fn pop_top(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(removed) = self.frames.pop() else {
            return false;
        };
        self.scan_task.take();
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.dwell_task.take();
        self.dwell_gen = self.dwell_gen.wrapping_add(1);
        let parent_depth = removed.depth - 1;
        self.set_parent_highlight(parent_depth, None, cx);
        if let Some(tracker) = self.tracker_mut(parent_depth) {
            tracker.reset_dispatched();
        }
        if let Some(on_dismiss) = self.callbacks.on_dismiss.clone() {
            if self.frames.is_empty() {
                gpui_kit::App::defer(cx, move |cx| on_dismiss(cx));
            }
        }
        cx.notify();
        true
    }

    /// Dismisses all popup frames strictly deeper than `keep_depth`.
    pub fn dismiss_above(&mut self, keep_depth: usize, cx: &mut Context<Self>) {
        if self.frames.len() <= keep_depth {
            return;
        }
        self.scan_task.take();
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.frames.truncate(keep_depth);
        self.set_parent_highlight(keep_depth, None, cx);
        if let Some(tracker) = self.tracker_mut(keep_depth) {
            tracker.reset_dispatched();
        }
        if keep_depth == 0 {
            if let Some(on_dismiss) = self.callbacks.on_dismiss.clone() {
                gpui_kit::App::defer(cx, move |cx| on_dismiss(cx));
            }
        }
        cx.notify();
    }

    /// Dismisses every open popup frame and clears all scan state.
    pub fn dismiss_all(&mut self, cx: &mut Context<Self>) {
        let had_frames = !self.frames.is_empty();
        self.scan_task.take();
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.dwell_task.take();
        self.dwell_gen = self.dwell_gen.wrapping_add(1);
        self.frames.clear();
        self.root_tracker.clear();
        self.set_parent_highlight(0, None, cx);
        if had_frames {
            cx.notify();
        }
    }

    fn run_recursive_lookup(&mut self, depth: usize, query: String, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let Ok(outcome) = cx
                    .background_executor()
                    .spawn(async move { lookup_text(&ycd, &query) })
                    .await
                else {
                    return;
                };
                let _ = this.update(&mut cx, |this, cx| {
                    let Some(frame) = this.frames.get(depth - 1) else {
                        return;
                    };
                    frame.results_view.update(cx, |v, cx| {
                        v.push_recursive_result(outcome.clone(), cx);
                    });
                    this.sync_frame_caches(frame, cx);
                    this.check_anki_for_frame(depth, &outcome, cx);
                });
            }
        })
        .detach();
    }

    fn check_anki_for_frame(
        &mut self,
        depth: usize,
        outcome: &LookupOutcome,
        cx: &mut Context<Self>,
    ) {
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
        let Some(frame) = self.frames.get_mut(depth - 1) else {
            return;
        };
        frame.anki_check_gen = frame.anki_check_gen.wrapping_add(1);
        let gen = frame.anki_check_gen;
        let anki = self.ycd.0.read().anki().clone();
        let scope = active_anki_cache_scope(&self.ycd);
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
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
                    let Some(frame) = this.frames.get(depth - 1) else {
                        return;
                    };
                    if frame.anki_check_gen != gen {
                        return;
                    }
                    frame
                        .results_view
                        .update(cx, |v, cx| v.set_existing_anki_terms(found, cx));
                });
            }
        })
        .detach();
    }

    fn show_feedback_banner(
        &mut self,
        depth: usize,
        text: String,
        is_error: bool,
        session_count: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(frame) = self.frames.get_mut(depth - 1) else {
            return;
        };
        frame.feedback_banner = Some((text, is_error, session_count));
        frame.feedback_gen = frame.feedback_gen.wrapping_add(1);
        let gen = frame.feedback_gen;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(1800))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if let Some(frame) = this.frames.get_mut(depth - 1) {
                        if frame.feedback_gen == gen && frame.feedback_banner.is_some() {
                            frame.feedback_banner = None;
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn mine_entry(
        &mut self,
        depth: usize,
        entry_idx: usize,
        entry: TermDictionaryEntry,
        sentence: Option<String>,
        mode: MineMode,
        cx: &mut Context<Self>,
    ) {
        let ycd = self.ycd.clone();
        let drafts = self.effective_drafts(cx);
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let stats = cx.try_global::<crate::stats::SharedStats>().cloned();
        let track_mining = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .is_none_or(|s| s.stats().is_mining_tracking_active());
        let cache_scope = active_anki_cache_scope(&self.ycd);
        let deck_name = cache_scope
            .as_ref()
            .map(|s| s.deck.clone())
            .unwrap_or_default();
        let freq_rank = crate::stats::best_freq_rank_from_entry(&entry);
        let profile = self.ycd.active_profile_name();
        let on_drafts_changed = self.callbacks.on_drafts_changed.clone();
        let queue_default = self.queue_notes_default(cx);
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

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let primary_for_bg = primary_term.clone();
                let primary_reading_bg = primary_reading.clone();
                let profile_for_bg = profile.clone();
                let anki_cache_bg = anki_cache.clone();
                let session_mined_bg = session_mined.clone();
                let stats_bg = stats.clone();
                let deck_bg = deck_name.clone();
                let scope_bg = cache_scope.clone();

                let (ok_kind, status, added_to_anki, drafted, session_count) = cx
                    .background_executor()
                    .spawn(async move {
                        let (ok_kind, status, added_to_anki, drafted) =
                            execute_mine_op(
                                &ycd,
                                drafts.as_ref(),
                                last_mined.as_ref(),
                                &entry,
                                sentence,
                                mode,
                                queue_default,
                                &profile_for_bg,
                                &primary_for_bg,
                                &primary_reading_bg,
                            );

                        let session_count = if let Some(kind) = ok_kind {
                            if added_to_anki {
                                if let (Some(cache), Some(scope)) =
                                    (&anki_cache_bg, &scope_bg)
                                {
                                    cache.insert_term(scope, &primary_for_bg);
                                }
                            }
                            if track_mining {
                                if let Some(stats) = &stats_bg {
                                    let action = match kind {
                                        SessionMineKind::AnkiAdd => crate::stats::MineAction::AnkiAdd,
                                        SessionMineKind::AnkiDuplicate => {
                                            crate::stats::MineAction::AnkiDuplicate
                                        }
                                        SessionMineKind::DraftSave => {
                                            crate::stats::MineAction::DraftCreate
                                        }
                                    };
                                    stats.record_mine(crate::stats::MineEventInput {
                                        ts: crate::stats::unix_now_secs(),
                                        profile: profile_for_bg.clone(),
                                        term: primary_for_bg.clone(),
                                        reading: primary_reading_bg.clone(),
                                        action,
                                        source: crate::stats::LookupSource::Hover,
                                        deck: deck_bg.clone(),
                                        freq_rank,
                                    });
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
                    let drafted_terms = this
                        .effective_drafts(cx)
                        .map(|db| db.drafted_terms_for_profile(&active_profile))
                        .unwrap_or_else(|| Arc::new(FastHashSet::new()));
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

                    if let Some(frame) = this.frames.get(depth - 1) {
                        frame.results_view.update(cx, |v, cx| {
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
                                v.clear_anki_status(entry_idx, cx);
                                let verb = match kind {
                                    SessionMineKind::AnkiDuplicate => "Duplicated",
                                    SessionMineKind::AnkiAdd => "Added",
                                    SessionMineKind::DraftSave => "Saved",
                                };
                                v.flash_mine_feedback(
                                    entry_idx,
                                    format!("{verb} ×{session_count}"),
                                    cx,
                                );
                            } else {
                                v.set_anki_status(entry_idx, status.clone(), cx);
                            }
                        });
                    }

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
                        this.show_feedback_banner(depth, banner, false, session_count, cx);
                    } else {
                        this.show_feedback_banner(depth, status, true, 0, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Renders all open overlay popup cards positioned relative to this overlay's container.
    pub fn render_overlays(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.frames.is_empty() {
            return Vec::new();
        }
        let cb = self.container_bounds.get();
        let (origin_x, origin_y, viewport_w, viewport_h) =
            if f32::from(cb.size.width) > 1.0 && f32::from(cb.size.height) > 1.0 {
                (
                    f32::from(cb.origin.x),
                    f32::from(cb.origin.y),
                    f32::from(cb.size.width),
                    f32::from(cb.size.height),
                )
            } else {
                let vp = window.viewport_size();
                (0.0, 0.0, f32::from(vp.width), f32::from(vp.height))
            };

        let bg = cx.theme().background;
        let border = cx.theme().border;
        let fg = cx.theme().foreground;
        let active_profile = self.ycd.active_profile_name();
        let is_dark = cx.theme().mode.is_dark();
        let transparent = cx.theme().transparent;

        self.frames
            .iter()
            .map(|frame| {
                let local_anchor = PopupAnchor {
                    x: frame.anchor.x - origin_x,
                    top_y: frame.anchor.top_y - origin_y,
                    bottom_y: frame.anchor.bottom_y - origin_y,
                };
                let rect = compute_in_window_popup_rect(
                    local_anchor,
                    viewport_w,
                    viewport_h,
                    frame.depth,
                );
                let depth = frame.depth;
                let query_for_open = frame
                    .results_view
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
                    .unwrap_or_default();

                let mut header_left = h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(SharedString::from(format!("#{depth}"))),
                    )
                    .child(
                        Tag::secondary()
                            .small()
                            .child(SharedString::from(active_profile.clone())),
                    );

                if let Some((ref msg, is_error, count)) = frame.feedback_banner {
                    if is_error {
                        header_left = header_left
                            .child(Tag::danger().small().child(SharedString::from(msg.clone())));
                    } else {
                        let base = session_mined_accent_color(count.max(1), is_dark);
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
                if let Some(on_open_search) = self.callbacks.on_open_search.clone() {
                    let q = query_for_open.clone();
                    actions = actions.child(
                        Button::new(("hover-popup-open", depth))
                            .outline()
                            .xsmall()
                            .icon(Icon::new(IconName::ExternalLink))
                            .tooltip("Open in Search")
                            .on_click(move |_, _, cx| {
                                on_open_search(q.clone(), cx);
                            }),
                    );
                }
                actions = actions.child(
                    Button::new(("hover-popup-close", depth))
                        .xsmall()
                        .ghost()
                        .label("✕")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_above(depth - 1, cx);
                        })),
                );

                let header = h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(header_left)
                    .child(actions);

                v_flex()
                    .id(ElementId::Name(format!("hover-popup-frame-{depth}").into()))
                    .occlude()
                    .absolute()
                    .left(rect.origin.x)
                    .top(rect.origin.y)
                    .w(rect.size.width)
                    .h(rect.size.height)
                    .p_2p5()
                    .gap_2()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .shadow_lg()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.dismiss_above(depth, cx);
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(header)
                    .child(
                        v_flex()
                            .w_full()
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(frame.results_view.clone()),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for HoverPopupOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut layer = div()
            .absolute()
            .inset_0()
            .child(BoundsProbe {
                bounds_cell: self.container_bounds.clone(),
            });
        for card in self.render_overlays(window, cx) {
            layer = layer.child(card);
        }
        layer
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_mine_op(
    ycd: &SharedYomichan,
    drafts: Option<&PendingNotesDb>,
    last_mined: Option<&SharedLastMinedTarget>,
    entry: &TermDictionaryEntry,
    sentence: Option<String>,
    mode: MineMode,
    queue_default: bool,
    profile: &str,
    primary_term: &str,
    primary_reading: &str,
) -> (Option<SessionMineKind>, String, bool, bool) {
    let save_draft = |drafts_opt: Option<&PendingNotesDb>| match drafts_opt {
        Some(db) => match db.insert_entry(entry, sentence.as_deref(), None, None, profile) {
            Ok(id) => {
                crate::term_audio::spawn_prefetch_draft_term_audio(
                    ycd,
                    db,
                    id,
                    primary_term.to_string(),
                    primary_reading.to_string(),
                );
                if let Some(tracker) = last_mined {
                    tracker.set_draft(id, profile);
                }
                (Some(SessionMineKind::DraftSave), "Saved".to_string(), false, true)
            }
            Err(derr) => (None, format!("Draft err: {derr}"), false, false),
        },
        None => (None, "Drafts DB unavailable".to_string(), false, false),
    };

    match mode {
        MineMode::SaveDraft => save_draft(drafts),
        MineMode::AddDuplicateToAnki => {
            let term_audio =
                crate::term_audio::fetch_for_anki_note(ycd, primary_term, primary_reading);
            let opts = NoteBuildOptions {
                sentence,
                term_audio,
                allow_duplicates: true,
                ..Default::default()
            };
            let anki = ycd.0.read().anki().clone();
            match anki.build_note(entry, &opts).and_then(|n| anki.add_notes(&[n])) {
                Ok(ids) => {
                    if let (Some(tracker), Some(nid)) =
                        (last_mined, ids.first().copied().flatten())
                    {
                        tracker.set_anki_note(nid as i64);
                    }
                    (Some(SessionMineKind::AnkiDuplicate), "Added".to_string(), true, false)
                }
                Err(err) => (None, format!("Err: {err}"), false, false),
            }
        }
        MineMode::Default => {
            if queue_default {
                save_draft(drafts)
            } else {
                let term_audio =
                    crate::term_audio::fetch_for_anki_note(ycd, primary_term, primary_reading);
                let opts = NoteBuildOptions {
                    sentence: sentence.clone(),
                    term_audio,
                    ..Default::default()
                };
                let anki = ycd.0.read().anki().clone();
                match anki.build_note(entry, &opts).and_then(|n| anki.add_notes(&[n])) {
                    Ok(ids) => {
                        if let Some(nid) = ids.first().copied().flatten() {
                            if let Some(tracker) = last_mined {
                                tracker.set_anki_note(nid as i64);
                            }
                            (Some(SessionMineKind::AnkiAdd), "Added".to_string(), true, false)
                        } else {
                            (None, "Duplicate".to_string(), false, false)
                        }
                    }
                    Err(err) => {
                        let (kind, status, added, drafted) = save_draft(drafts);
                        if kind.is_some() {
                            (kind, "Drafted".to_string(), added, drafted)
                        } else {
                            (None, format!("Err: {err}"), false, false)
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ycdrs_ipc::PopupAnchor;

    use super::compute_in_window_popup_rect;

    #[test]
    fn popup_rect_prefers_below_and_flips_above_near_bottom() {
        // Near top: opens below.
        let top_anchor = PopupAnchor {
            x: 150.0,
            top_y: 80.0,
            bottom_y: 100.0,
        };
        let r = compute_in_window_popup_rect(top_anchor, 1000.0, 700.0, 1);
        assert!(f32::from(r.origin.y) >= 100.0);
        assert!(f32::from(r.origin.x) >= 12.0);

        // Near bottom: flips above.
        let bottom_anchor = PopupAnchor {
            x: 150.0,
            top_y: 620.0,
            bottom_y: 640.0,
        };
        let r = compute_in_window_popup_rect(bottom_anchor, 1000.0, 700.0, 1);
        assert!(f32::from(r.origin.y + r.size.height) <= 620.0);
    }

    #[test]
    fn popup_rect_clamps_right_edge_and_small_viewports() {
        let right_anchor = PopupAnchor {
            x: 980.0,
            top_y: 80.0,
            bottom_y: 100.0,
        };
        let r = compute_in_window_popup_rect(right_anchor, 1000.0, 700.0, 1);
        assert!(f32::from(r.origin.x + r.size.width) <= 988.0);

        let small = compute_in_window_popup_rect(
            PopupAnchor {
                x: 200.0,
                top_y: 50.0,
                bottom_y: 70.0,
            },
            320.0,
            240.0,
            1,
        );
        assert!(f32::from(small.size.width) <= 296.0);
        assert!(f32::from(small.size.height) <= 216.0);
    }
}
