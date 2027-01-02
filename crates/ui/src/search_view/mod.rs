mod header;
mod home;
mod mining;
mod segments;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, AsyncApp, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    KeyDownEvent, ModifiersChangedEvent, MouseButton, ParentElement, Render, Styled,
    Subscription, Task, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        notification::Notification,
        v_flex,
    },
    div, px,
};
use rapidhash::HashSetExt as _;
use yomichan_rs::SearchSegment;

use crate::FastHashSet;

use crate::anki_cache::{SharedAnkiTermCache, SharedSessionMinedTerms};
use crate::drafts::PendingNotesDb;
use crate::history::SharedRecentLookups;
use crate::stats::{HeatmapMetric, LookupSource, SharedStats, lookup_event_from_outcome};
use crate::hover_popup::{
    HoverPopupOverlay, HoverScanConfig, HoverScanTracker, ScanAction, lookup_hover_hit,
};
use crate::lookup_view::{LookupResultsEvent, LookupResultsView};
use crate::popup_view::{PopupCallbacks, PopupController};
use crate::scan_text::ScanHoverHit;
use crate::service::{LookupOutcome, SharedYomichan, lookup_text};
use crate::toast::push_toast;
use crate::ui_config::{ResolvedPopupSurface, SharedUiSettings};

use header::render_header;
pub(crate) use home::heatmap_color;
use home::render_home_dashboard;
use segments::render_segments_bar;

/// Events emitted by [`SearchView`] to the host shell.
#[derive(Clone, Debug)]
pub enum SearchViewEvent {
    DraftsChanged,
    ProfileChanged,
    OpenStats,
    OpenStatsDay(String),
}

/// Monokakido-inspired standalone dictionary search & sentence reader view.
pub struct SearchView {
    ycd: SharedYomichan,
    drafts_db: Option<PendingNotesDb>,
    ui_settings: Option<SharedUiSettings>,
    input_state: Entity<TextareaState>,
    results_view: Entity<LookupResultsView>,
    segments: Vec<SearchSegment>,
    active_segment_idx: Option<usize>,
    lang_label: String,
    profile_names: Vec<String>,
    active_profile: String,
    enabled_dict_count: usize,
    total_dict_count: usize,
    search_gen: u64,
    anki_check_gen: u64,
    search_task: Option<Task<()>>,
    lookup_settle_task: Option<Task<()>>,
    pub(super) pending_lookup_source: LookupSource,
    pub(super) heatmap_metric: HeatmapMetric,
    pub(super) stats_loading_profile: Option<String>,
    pub(super) stats_last_revision: u64,
    hover_popups_override: Option<bool>,
    hover_overlay: Entity<HoverPopupOverlay>,
    floating_popup: PopupController,
    floating_tracker: HoverScanTracker,
    floating_scan_gen: u64,
    floating_scan_task: Option<Task<()>>,
    pub(super) clipboard_preview: Option<(String, i64)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SearchViewEvent> for SearchView {}

impl SearchView {
    pub fn new(ycd: SharedYomichan, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(1, 5)
                .submit_on_enter(true)
                .placeholder("Search word or paste sentence…")
        });
        let stylesheets = crate::css::load_compiled_stylesheets(&ycd);
        let results_view = cx.new(|cx| {
            let mut v = LookupResultsView::new_with_stylesheets(stylesheets, window, cx);
            v.set_hover_scan_enabled(true, cx);
            v
        });

        let search_weak_open = cx.entity().downgrade();
        let search_weak_drafts = cx.entity().downgrade();
        let results_weak_hl = results_view.downgrade();
        let popup_callbacks = PopupCallbacks {
            on_open_search: Some(Rc::new(move |query, cx| {
                let _ = search_weak_open.update(cx, |this, cx| {
                    this.dismiss_hover_popups(cx);
                    this.queue_search(query, true, cx);
                });
            })),
            on_drafts_changed: Some(Rc::new(move |cx| {
                let _ = search_weak_drafts.update(cx, |this, cx| {
                    this.sync_drafts_and_recheck(cx);
                    cx.emit(SearchViewEvent::DraftsChanged);
                });
            })),
            on_mine_entry: None,
            on_dismiss: None,
        };
        let ycd_ov = ycd.clone();
        let hover_overlay = cx.new(|cx| {
            HoverPopupOverlay::new(ycd_ov, None, None, popup_callbacks, cx)
                .with_root_highlight_callback(move |hl, cx| {
                    let _ = results_weak_hl.update(cx, |v, cx| v.set_scan_highlight(hl, cx));
                })
        });

        let input_sub = cx.subscribe_in(&input_state, window, |this, _, ev, window, cx| {
            match ev {
                InputEvent::Change => {
                    let query = this.input_state.read(cx).value().to_string();
                    this.queue_search(query, false, cx);
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    let query = this.input_state.read(cx).value().to_string();
                    if query.trim().is_empty() {
                        if let Some((clip, _)) = this.clipboard_preview.clone() {
                            this.search_immediately(clip, window, cx);
                            return;
                        }
                    }
                    this.queue_search(query, true, cx);
                }
                _ => {}
            }
        });

        let results_sub = cx.subscribe_in(&results_view, window, |this, _, ev, window, cx| match ev {
            LookupResultsEvent::RecursiveLookup(query) => {
                this.run_recursive_lookup(query.clone(), cx);
            }
            LookupResultsEvent::MineEntry {
                entry_idx,
                entry,
                sentence,
                mode,
            } => {
                this.mine_entry(*entry_idx, entry.clone(), sentence.clone(), *mode, window, cx);
            }
            LookupResultsEvent::OpenInAnki { term } => {
                this.open_in_anki(term.clone(), window, cx);
            }
            LookupResultsEvent::HoverScan(hit) => {
                this.handle_hover_scan(hit.clone(), window, cx);
            }
        });

        let mut view = Self {
            ycd,
            drafts_db: None,
            ui_settings: None,
            input_state,
            results_view,
            segments: Vec::new(),
            active_segment_idx: None,
            lang_label: "ja".to_string(),
            profile_names: Vec::new(),
            active_profile: "Default".to_string(),
            enabled_dict_count: 0,
            total_dict_count: 0,
            search_gen: 0,
            anki_check_gen: 0,
            search_task: None,
            lookup_settle_task: None,
            pending_lookup_source: LookupSource::Search,
            heatmap_metric: HeatmapMetric::Activity,
            stats_loading_profile: None,
            stats_last_revision: u64::MAX,
            hover_popups_override: None,
            hover_overlay,
            floating_popup: PopupController::new(),
            floating_tracker: HoverScanTracker::new(),
            floating_scan_gen: 0,
            floating_scan_task: None,
            clipboard_preview: None,
            _subscriptions: vec![input_sub, results_sub],
        };
        view.sync_metadata(cx);
        view
    }

    /// Explicitly enables or disables Yomitan-style hover popups inside this `SearchView`,
    /// overriding `UiSettings::hover_popups_enabled`.
    pub fn with_hover_popups(mut self, enabled: bool, cx: &mut Context<Self>) -> Self {
        self.hover_popups_override = Some(enabled);
        self.results_view
            .update(cx, |v, cx| v.set_hover_scan_enabled(enabled, cx));
        if !enabled {
            self.dismiss_hover_popups(cx);
        }
        self
    }

    fn effective_hover_popups_enabled(&self, cx: &gpui_kit::App) -> bool {
        self.hover_popups_override.unwrap_or_else(|| {
            self.ui_settings
                .as_ref()
                .or_else(|| cx.try_global::<SharedUiSettings>())
                .map(SharedUiSettings::hover_popups_enabled)
                .unwrap_or(true)
        })
    }

    fn effective_hover_mode(&self, cx: &gpui_kit::App) -> ResolvedPopupSurface {
        self.ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .map(|s| s.hover_popup_mode().resolve_for_search())
            .unwrap_or(ResolvedPopupSurface::InWindow)
    }

    fn effective_scan_config(&self, cx: &gpui_kit::App) -> HoverScanConfig {
        let mut cfg = HoverScanConfig::from_settings(
            self.ui_settings
                .as_ref()
                .or_else(|| cx.try_global::<SharedUiSettings>()),
        );
        cfg.enabled = self.effective_hover_popups_enabled(cx);
        cfg
    }

    fn dismiss_hover_popups(&mut self, cx: &mut Context<Self>) {
        self.floating_scan_task.take();
        self.floating_scan_gen = self.floating_scan_gen.wrapping_add(1);
        self.floating_tracker.reset_dispatched();
        self.hover_overlay.update(cx, |o, cx| o.dismiss_all(cx));
        self.floating_popup.hide(true, cx);
        self.results_view
            .update(cx, |v, cx| v.set_scan_highlight(None, cx));
    }

    fn handle_hover_scan(
        &mut self,
        hit: Option<ScanHoverHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = self.effective_scan_config(cx);
        if !cfg.enabled {
            self.floating_tracker.on_hover_hit(None, &cfg);
            return;
        }
        let use_floating = self.effective_hover_mode(cx) == ResolvedPopupSurface::FloatingWindow
            && self
                .drafts_db
                .as_ref()
                .or_else(|| cx.try_global::<PendingNotesDb>())
                .is_some()
            && self
                .ui_settings
                .as_ref()
                .or_else(|| cx.try_global::<SharedUiSettings>())
                .is_some();

        if use_floating {
            if let ScanAction::Lookup(h) = self.floating_tracker.on_hover_hit(hit, &cfg) {
                self.spawn_floating_lookup(h, cfg.debounce_ms, window, cx);
            }
        } else {
            self.hover_overlay.update(cx, |o, cx| {
                o.handle_hover_hit(0, hit, window, cx);
            });
        }
    }

    fn spawn_floating_lookup(
        &mut self,
        hit: ScanHoverHit,
        debounce_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.floating_scan_task.take();
        self.floating_scan_gen = self.floating_scan_gen.wrapping_add(1);
        let gen = self.floating_scan_gen;
        let ycd = self.ycd.clone();

        self.floating_scan_task = Some(cx.spawn_in(window, async move |this, cx| {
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
                if this.floating_scan_gen != gen {
                    return;
                }
                let Some(drafts) = this
                    .drafts_db
                    .clone()
                    .or_else(|| cx.try_global::<PendingNotesDb>().cloned())
                else {
                    return;
                };
                let Some(ui_settings) = this
                    .ui_settings
                    .clone()
                    .or_else(|| cx.try_global::<SharedUiSettings>().cloned())
                else {
                    return;
                };
                this.results_view
                    .update(cx, |v, cx| v.set_scan_highlight(Some(highlight), cx));
                let search_weak_open = cx.entity().downgrade();
                let search_weak_drafts = cx.entity().downgrade();
                let search_weak_dismiss = cx.entity().downgrade();
                let callbacks = PopupCallbacks {
                    on_open_search: Some(Rc::new(move |query, cx| {
                        let _ = search_weak_open.update(cx, |this, cx| {
                            this.dismiss_hover_popups(cx);
                            this.queue_search(query, true, cx);
                        });
                    })),
                    on_drafts_changed: Some(Rc::new(move |cx| {
                        let _ = search_weak_drafts.update(cx, |this, cx| {
                            this.sync_drafts_and_recheck(cx);
                            cx.emit(SearchViewEvent::DraftsChanged);
                        });
                    })),
                    on_mine_entry: None,
                    on_dismiss: Some(Rc::new(move |cx| {
                        let _ = search_weak_dismiss.update(cx, |this, cx| {
                            this.floating_tracker.reset_dispatched();
                            this.results_view
                                .update(cx, |v, cx| v.set_scan_highlight(None, cx));
                        });
                    })),
                };
                this.floating_popup.show_or_update_below(
                    &this.ycd,
                    &drafts,
                    &ui_settings,
                    &callbacks,
                    outcome,
                    Some(sentence),
                    Some(hit.screen_anchor),
                    1,
                    cx,
                );
            });
        }));
    }

    /// Attaches a [`PendingNotesDb`] for saving drafts offline or when queued by default.
    pub fn with_drafts(mut self, drafts_db: PendingNotesDb, cx: &mut Context<Self>) -> Self {
        self.drafts_db = Some(drafts_db.clone());
        self.hover_overlay
            .update(cx, |o, _| o.set_drafts(Some(drafts_db)));
        let drafted = self.drafted_terms_for_active_profile();
        self.results_view
            .update(cx, |v, cx| v.set_drafted_terms(drafted, cx));
        self
    }

    pub(super) fn drafted_terms_for_active_profile(&self) -> Arc<FastHashSet<String>> {
        let profile = self.ycd.active_profile_name();
        self.drafts_db
            .as_ref()
            .map(|db| db.drafted_terms_for_profile(&profile))
            .unwrap_or_else(|| Arc::new(FastHashSet::new()))
    }

    pub(crate) fn sync_results_view_caches(&self, cx: &mut Context<Self>) {
        let active_profile = self.ycd.active_profile_name();
        let drafted = self.drafted_terms_for_active_profile();
        let cached_anki = cx
            .try_global::<SharedAnkiTermCache>()
            .map(|c| c.terms_for_active_profile(&self.ycd));
        let session_mined = cx
            .try_global::<SharedSessionMinedTerms>()
            .map(|s| s.snapshot_for_profile(&active_profile));
        self.results_view.update(cx, |v, cx| {
            v.set_drafted_terms(drafted, cx);
            if let Some(anki_terms) = cached_anki {
                v.set_existing_anki_terms(anki_terms, cx);
            }
            if let Some(session) = session_mined {
                v.set_session_mined(session, cx);
            }
        });
    }

    /// Syncs the compiled stylesheet cache into the results view (e.g. after dictionary changes).
    pub fn refresh_stylesheets(&mut self, cx: &mut Context<Self>) {
        let stylesheets = crate::css::load_compiled_stylesheets(&self.ycd);
        self.results_view
            .update(cx, |v, cx| v.set_stylesheets(stylesheets, cx));
        self.hover_overlay.update(cx, |o, cx| o.sync_caches(cx));
    }

    /// Attaches persisted [`SharedUiSettings`] so the Save/Anki button reflects user preference.
    pub fn with_ui_settings(
        mut self,
        ui_settings: SharedUiSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue_default = ui_settings.queue_notes_by_default();
        self.ui_settings = Some(ui_settings.clone());
        self.hover_overlay
            .update(cx, |o, _| o.set_ui_settings(Some(ui_settings)));
        let hover_enabled = self.effective_hover_popups_enabled(cx);
        self.results_view.update(cx, |v, cx| {
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(hover_enabled, cx);
        });
        self
    }

    /// Re-reads active language, profile list, enabled/total dictionary counts, and UI preferences.
    pub fn sync_metadata(&mut self, cx: &mut Context<Self>) {
        let (lang, profiles, active_profile, enabled_count, total_count) = {
            let guard = self.ycd.0.read();
            let lang = guard.language().unwrap_or_else(|_| "ja".to_string());
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            let profiles: Vec<String> = opts.profiles.keys().cloned().collect();
            let active_profile = opts
                .profiles
                .get_index(opts.current_profile)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| "Default".to_string());
            drop(opts);

            let summaries = guard.dictionary_summaries().unwrap_or_default();
            let total_count = summaries.len();
            let enabled_count = guard
                .with_profile(|p| {
                    summaries
                        .iter()
                        .filter(|s| {
                            p.dictionaries()
                                .get(&s.title)
                                .map(|d| d.enabled)
                                .unwrap_or(false)
                        })
                        .count()
                })
                .unwrap_or(0);
            (lang, profiles, active_profile, enabled_count, total_count)
        };
        let queue_default = self
            .ui_settings
            .as_ref()
            .map(SharedUiSettings::queue_notes_by_default)
            .unwrap_or(true);

        let mut changed = false;
        if self.lang_label != lang {
            self.lang_label = lang;
            changed = true;
        }
        if self.profile_names != profiles {
            self.profile_names = profiles;
            changed = true;
        }
        if self.active_profile != active_profile {
            self.active_profile = active_profile;
            changed = true;
        }
        if self.enabled_dict_count != enabled_count {
            self.enabled_dict_count = enabled_count;
            changed = true;
        }
        if self.total_dict_count != total_count {
            self.total_dict_count = total_count;
            changed = true;
        }
        let hover_enabled = self.effective_hover_popups_enabled(cx);
        self.results_view.update(cx, |v, cx| {
            v.set_queue_notes_by_default(queue_default, cx);
            v.set_hover_scan_enabled(hover_enabled, cx);
        });
        if !hover_enabled {
            self.dismiss_hover_popups(cx);
        } else {
            self.hover_overlay.update(cx, |o, cx| o.sync_caches(cx));
        }
        if changed {
            cx.notify();
        }
    }

    /// Re-runs the current search query if the search bar is non-empty (e.g. after switching profiles).
    pub fn rerun_current_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input_state.read(cx).value().to_string();
        if !query.trim().is_empty() {
            self.queue_search(query, true, cx);
        }
    }

    /// Syncs drafted terms from SQLite and re-checks Anki existence for the active results.
    pub fn sync_drafts_and_recheck(&mut self, cx: &mut Context<Self>) {
        self.sync_results_view_caches(cx);
        self.hover_overlay.update(cx, |o, cx| o.sync_caches(cx));
        if let Some(outcome) = self.results_view.read(cx).current().cloned() {
            self.check_anki_existence_for_outcome(&outcome, cx);
        }
    }

    /// Focuses the search input field (`⌘K`).
    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input_state
            .update(cx, |state, cx| state.focus(window, cx));
    }

    /// Cycles to the next configured profile and syncs all views.
    pub fn cycle_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_names.len() <= 1 {
            return;
        }
        let next_idx = self
            .profile_names
            .iter()
            .position(|n| n == &self.active_profile)
            .map(|i| (i + 1) % self.profile_names.len())
            .unwrap_or(0);
        let next_name = self.profile_names[next_idx].clone();
        self.switch_profile(&next_name, window, cx);
    }

    fn sync_clipboard(&mut self, cx: &gpui_kit::App) {
        let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.clipboard_preview = None;
            return;
        };
        let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let len = normalized.chars().count();
        if len == 0 || len > 160 {
            self.clipboard_preview = None;
            return;
        }
        if self
            .clipboard_preview
            .as_ref()
            .is_some_and(|(cur, _)| cur == &normalized)
        {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.clipboard_preview = Some((normalized, now));
    }

    pub(crate) fn switch_profile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_hover_popups(cx);
        {
            let guard = self.ycd.0.read();
            {
                let opts_ptr = guard.options();
                let mut opts = opts_ptr.write();
                if let Some(idx) = opts.profiles.get_index_of(name) {
                    opts.current_profile = idx;
                }
            }
            let _ = guard.save_settings();
        }
        self.sync_metadata(cx);
        push_toast(
            window,
            cx,
            Notification::success(format!("Switched to profile '{name}'.")),
        );
        cx.emit(SearchViewEvent::ProfileChanged);
        cx.notify();
    }

    pub(super) fn current_query_text(&self, cx: &gpui_kit::App) -> String {
        self.input_state.read(cx).value().to_string()
    }

    pub(super) fn active_segment_text(&self) -> Option<String> {
        self.active_segment_idx
            .and_then(|idx| self.segments.get(idx))
            .map(|seg| seg.text.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub(super) fn active_definition_hint(&self, cx: &gpui_kit::App) -> Option<String> {
        if let Some(entry) = self.results_view.read(cx).selected_entry() {
            return crate::ui_actions::format_definition_hint(entry);
        }
        let idx = self.active_segment_idx?;
        let seg = self.segments.get(idx)?;
        let entry = seg.entries.first()?;
        crate::ui_actions::format_definition_hint(entry)
    }

    /// Returns the currently selected dictionary entry snapshot in Search, if any.
    pub fn selected_entry_snapshot(
        &self,
        cx: &gpui_kit::App,
    ) -> Option<ycdrs_ipc::SelectedEntrySnapshot> {
        let (entry_idx, entry, query, matched_text, ctx_sentence) =
            self.results_view.read(cx).selected_entry_snapshot()?;
        let sentence = ctx_sentence.or_else(|| {
            let trimmed_query = self.input_state.read(cx).value().trim().to_string();
            (!trimmed_query.is_empty()
                && (trimmed_query.contains(char::is_whitespace)
                    || trimmed_query != matched_text.trim()))
            .then_some(trimmed_query)
        });
        Some(ycdrs_ipc::SelectedEntrySnapshot {
            source: ycdrs_ipc::SelectedEntrySource::Search,
            entry_idx,
            entry,
            query,
            matched_text,
            sentence,
        })
    }

    pub fn search_immediately(
        &mut self,
        query: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = query.into();
        self.input_state
            .update(cx, |state, cx| state.set_value(query.clone(), window, cx));
        self.queue_search(query, true, cx);
    }

    fn record_intentional_lookup(
        &self,
        outcome: &LookupOutcome,
        source: LookupSource,
        cx: &mut Context<Self>,
    ) {
        if outcome.entries.is_empty() {
            return;
        }
        if let Some(hist) = cx.try_global::<SharedRecentLookups>() {
            hist.record_outcome(&self.active_profile, outcome);
        }
        let track_lookups = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .is_none_or(|s| s.stats().is_lookup_tracking_active());
        if !track_lookups {
            return;
        }
        let Some(stats) = cx.try_global::<SharedStats>() else {
            return;
        };
        let primary_term = outcome
            .entries
            .first()
            .and_then(|e| e.headwords.first())
            .map(|hw| hw.term.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if !outcome.matched_text.trim().is_empty() {
                    outcome.matched_text.trim()
                } else {
                    outcome.query.trim()
                }
            });
        let anki_meta = cx
            .try_global::<SharedAnkiTermCache>()
            .and_then(|c| c.term_meta_for_active_profile(&self.ycd, primary_term));
        let in_drafts = self
            .drafts_db
            .as_ref()
            .or_else(|| cx.try_global::<PendingNotesDb>())
            .is_some_and(|db| {
                db.drafted_terms_for_profile(&self.active_profile)
                    .contains(&primary_term.to_lowercase())
            });
        if let Some(ev) = lookup_event_from_outcome(
            outcome,
            &self.active_profile,
            &self.lang_label,
            source,
            anki_meta,
            in_drafts,
        ) {
            stats.record_lookup(ev);
        }
    }

    pub(super) fn trigger_home_stats_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            return;
        };
        let profile = self.active_profile.clone();
        self.stats_loading_profile = Some(profile.clone());
        let anki_terms = cx
            .try_global::<SharedAnkiTermCache>()
            .map(|c| c.terms_for_active_profile(&self.ycd))
            .unwrap_or_else(|| std::sync::Arc::new(FastHashSet::new()));
        let drafted_terms = self.drafted_terms_for_active_profile();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let stats_bg = stats.clone();
                let _ = cx
                    .background_executor()
                    .spawn(async move {
                        stats_bg.refresh_home_summary_blocking(&profile, anki_terms, drafted_terms)
                    })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    this.stats_loading_profile = None;
                    this.stats_last_revision = stats.revision();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn ensure_home_stats_fresh(&mut self, cx: &mut Context<Self>) {
        let stats_cfg = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .map(SharedUiSettings::stats)
            .unwrap_or_default();
        if !stats_cfg.enabled || !stats_cfg.show_home_stats {
            return;
        }
        let Some((has_cached, current_rev)) = cx
            .try_global::<SharedStats>()
            .map(|s| (s.cached_home_summary(&self.active_profile).is_some(), s.revision()))
        else {
            return;
        };
        let needs_refresh = !has_cached || self.stats_last_revision != current_rev;
        if needs_refresh && self.stats_loading_profile.as_deref() != Some(self.active_profile.as_str()) {
            self.trigger_home_stats_refresh(cx);
        }
    }

    fn queue_search(&mut self, query: String, immediate: bool, cx: &mut Context<Self>) {
        self.dismiss_hover_popups(cx);
        self.search_task.take();
        self.lookup_settle_task.take();
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        let pending_source = std::mem::replace(&mut self.pending_lookup_source, LookupSource::Search);

        if query.trim().is_empty() {
            self.segments.clear();
            self.active_segment_idx = None;
            self.results_view.update(cx, |v, cx| v.clear(cx));
            cx.notify();
            return;
        }

        let ycd = self.ycd.clone();
        self.search_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                if !immediate {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                }

                let query_for_bg = query.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { lookup_text(&ycd, &query_for_bg) })
                    .await;

                let _ = this.update(&mut cx, |this, cx| {
                    if this.search_gen != gen {
                        return;
                    }
                    if let Ok(outcome) = res {
                        this.segments = outcome.segments.clone();
                        this.active_segment_idx = this
                            .segments
                            .iter()
                            .position(|seg| !seg.entries.is_empty());

                        let mut focused = this.focused_outcome(&query);
                        if this.active_segment_idx == Some(0) {
                            focused.parsed_doms = outcome.parsed_doms;
                        }
                        let matched_segments = this
                            .segments
                            .iter()
                            .filter(|seg| !seg.entries.is_empty())
                            .count();
                        // Single-word input auto-logs once typing settles (700ms);
                        // multi-word/sentence pastes never auto-log word #1.
                        if matched_segments == 1 && !focused.entries.is_empty() {
                            let focused_for_settle = focused.clone();
                            this.lookup_settle_task = Some(cx.spawn(
                                move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                                    let mut cx = cx.clone();
                                    async move {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(700))
                                            .await;
                                        let _ = this.update(&mut cx, |this, cx| {
                                            if this.search_gen == gen {
                                                this.record_intentional_lookup(
                                                    &focused_for_settle,
                                                    pending_source,
                                                    cx,
                                                );
                                            }
                                        });
                                    }
                                },
                            ));
                        }
                        this.check_anki_existence_for_outcome(&focused, cx);
                        this.results_view.update(cx, |v, cx| {
                            v.set_root_result(focused, Some(query), cx);
                        });
                        this.sync_results_view_caches(cx);
                        cx.notify();
                    }
                });
            }
        }));
    }

    fn focused_outcome(&self, full_query: &str) -> LookupOutcome {
        if let Some(idx) = self.active_segment_idx {
            if let Some(seg) = self.segments.get(idx) {
                return LookupOutcome {
                    query: seg.text.clone(),
                    matched_text: seg.text.clone(),
                    matched_byte_len: seg.text.len(),
                    entries: seg.entries.clone(),
                    segments: self.segments.clone(),
                    parsed_doms: None,
                };
            }
        }
        LookupOutcome {
            query: full_query.to_string(),
            matched_text: String::new(),
            matched_byte_len: 0,
            entries: Vec::new(),
            segments: self.segments.clone(),
            parsed_doms: None,
        }
    }

    fn select_segment(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(seg) = self.segments.get(idx) else {
            return;
        };
        if seg.entries.is_empty() {
            return;
        }
        let seg_text = seg.text.clone();
        let seg_entries = seg.entries.clone();
        self.lookup_settle_task.take();
        self.dismiss_hover_popups(cx);
        self.active_segment_idx = Some(idx);
        let sentence = self.input_state.read(cx).value().to_string();
        let outcome = LookupOutcome {
            query: seg_text.clone(),
            matched_text: seg_text.clone(),
            matched_byte_len: seg_text.len(),
            entries: seg_entries,
            segments: self.segments.clone(),
            parsed_doms: None,
        };
        self.record_intentional_lookup(&outcome, LookupSource::Search, cx);
        self.check_anki_existence_for_outcome(&outcome, cx);
        self.results_view.update(cx, |v, cx| {
            v.set_root_result(outcome, Some(sentence), cx);
        });
        self.sync_results_view_caches(cx);
        cx.notify();
    }

    fn run_recursive_lookup(&mut self, query: String, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move { lookup_text(&ycd, &query) })
                    .await;
                if let Ok(outcome) = res {
                    let _ = this.update(&mut cx, |this, cx| {
                        this.record_intentional_lookup(&outcome, LookupSource::Search, cx);
                        this.check_anki_existence_for_outcome(&outcome, cx);
                        this.results_view
                            .update(cx, |v, cx| v.push_recursive_result(outcome, cx));
                        this.sync_results_view_caches(cx);
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for SearchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let has_query = !self.input_state.read(cx).value().trim().is_empty();
        if !has_query {
            self.sync_clipboard(cx);
            if self.segments.is_empty() {
                self.ensure_home_stats_fresh(cx);
            }
        }
        let header = render_header(self, cx);
        let mut search_bar = h_flex()
            .w_full()
            .items_start()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Textarea::new(&self.input_state)),
            );
        if has_query {
            search_bar = search_bar.child(
                Button::new("search-clear-input")
                    .xsmall()
                    .ghost()
                    .mt_0p5()
                    .icon(Icon::new(IconName::Close))
                    .tooltip("Clear search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.input_state
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.queue_search(String::new(), true, cx);
                    })),
            );
        }

        let mut root = v_flex()
            .id("search-view-root")
            .relative()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                let cfg = this.effective_scan_config(cx);
                if !cfg.enabled {
                    return;
                }
                let use_floating =
                    this.effective_hover_mode(cx) == ResolvedPopupSurface::FloatingWindow
                        && this
                            .drafts_db
                            .as_ref()
                            .or_else(|| cx.try_global::<PendingNotesDb>())
                            .is_some()
                        && this
                            .ui_settings
                            .as_ref()
                            .or_else(|| cx.try_global::<SharedUiSettings>())
                            .is_some();
                if use_floating {
                    if let ScanAction::Lookup(h) =
                        this.floating_tracker.on_modifiers_changed(ev.modifiers, &cfg)
                    {
                        this.spawn_floating_lookup(h, 0, window, cx);
                    }
                } else {
                    this.hover_overlay.update(cx, |o, cx| {
                        o.handle_modifiers_changed(ev.modifiers, window, cx);
                    });
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.control
                    && key.eq_ignore_ascii_case("h")
                {
                    if let Some(hist) = cx.try_global::<SharedRecentLookups>() {
                        hist.clear_profile(&this.active_profile);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                {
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
                    let popped = this.hover_overlay.update(cx, |o, cx| o.pop_top(cx));
                    if popped {
                        cx.stop_propagation();
                        return;
                    }
                    if this.floating_popup.is_open() {
                        this.floating_popup.hide(true, cx);
                        this.floating_tracker.reset_dispatched();
                        this.results_view
                            .update(cx, |v, cx| v.set_scan_highlight(None, cx));
                        cx.stop_propagation();
                        return;
                    }
                    if !this.input_state.read(cx).value().is_empty() {
                        this.input_state
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.queue_search(String::new(), true, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let overlay_open = this.hover_overlay.read(cx).is_open();
                    if overlay_open {
                        this.hover_overlay.update(cx, |o, cx| o.dismiss_above(0, cx));
                    }
                    if this.floating_popup.is_open() {
                        this.floating_popup.hide(false, cx);
                        if !this.floating_popup.is_open() {
                            this.floating_tracker.reset_dispatched();
                            this.results_view
                                .update(cx, |v, cx| v.set_scan_highlight(None, cx));
                        }
                    }
                }),
            )
            .child(header)
            .child(search_bar);

        if self.segments.len() > 1 {
            root = root.child(render_segments_bar(self, cx));
        }

        let main_content = if !has_query && self.segments.is_empty() {
            render_home_dashboard(self, cx)
        } else {
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(self.results_view.clone())
                .into_any_element()
        };

        root.child(main_content)
            .child(self.hover_overlay.clone())
    }
}
