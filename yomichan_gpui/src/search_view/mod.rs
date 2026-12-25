mod header;
mod mining;
mod segments;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, AsyncApp, Context, Entity, EventEmitter, IntoElement, ParentElement, Render,
    Styled, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme,
        input::{Input, InputEvent, InputState},
        notification::Notification,
        v_flex,
    },
    px,
};
use rapidhash::HashSetExt as _;
use yomichan_rs::SearchSegment;

use crate::FastHashSet;

use crate::anki_cache::{SharedAnkiTermCache, SharedSessionMinedTerms};
use crate::drafts::PendingNotesDb;
use crate::lookup_view::{LookupResultsEvent, LookupResultsView};
use crate::service::{LookupOutcome, SharedYomichan, lookup_text};
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

use header::render_header;
use segments::render_segments_bar;

/// Events emitted by [`SearchView`] to the host shell.
#[derive(Clone, Debug)]
pub enum SearchViewEvent {
    DraftsChanged,
    ProfileChanged,
}

/// Monokakido-inspired standalone dictionary search & sentence reader view.
pub struct SearchView {
    ycd: SharedYomichan,
    drafts_db: Option<PendingNotesDb>,
    ui_settings: Option<SharedUiSettings>,
    input_state: Entity<InputState>,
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
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SearchViewEvent> for SearchView {}

impl SearchView {
    pub fn new(ycd: SharedYomichan, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input_state = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search word or paste sentence…")
        });
        let stylesheets = ycd.load_compiled_stylesheets();
        let results_view =
            cx.new(|cx| LookupResultsView::new_with_stylesheets(stylesheets, window, cx));

        let input_sub = cx.subscribe_in(&input_state, window, |this, _, ev, _window, cx| {
            match ev {
                InputEvent::Change => {
                    let query = this.input_state.read(cx).value().to_string();
                    this.queue_search(query, false, cx);
                }
                InputEvent::PressEnter { .. } => {
                    let query = this.input_state.read(cx).value().to_string();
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
            _subscriptions: vec![input_sub, results_sub],
        };
        view.sync_metadata(cx);
        view
    }

    /// Attaches a [`PendingNotesDb`] for saving drafts offline or when queued by default.
    pub fn with_drafts(mut self, drafts_db: PendingNotesDb, cx: &mut Context<Self>) -> Self {
        self.drafts_db = Some(drafts_db);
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
        let stylesheets = self.ycd.load_compiled_stylesheets();
        self.results_view
            .update(cx, |v, cx| v.set_stylesheets(stylesheets, cx));
    }

    /// Attaches persisted [`SharedUiSettings`] so the Save/Anki button reflects user preference.
    pub fn with_ui_settings(
        mut self,
        ui_settings: SharedUiSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue_default = ui_settings.queue_notes_by_default();
        self.ui_settings = Some(ui_settings);
        self.results_view
            .update(cx, |v, cx| v.set_queue_notes_by_default(queue_default, cx));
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
        self.results_view
            .update(cx, |v, cx| v.set_queue_notes_by_default(queue_default, cx));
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
        if let Some(outcome) = self.results_view.read(cx).current().cloned() {
            self.check_anki_existence_for_outcome(&outcome, cx);
        }
    }

    fn switch_profile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn active_definition_hint(&self) -> Option<String> {
        let idx = self.active_segment_idx?;
        let seg = self.segments.get(idx)?;
        let entry = seg.entries.first()?;
        crate::ui_actions::format_definition_hint(entry)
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

    fn queue_search(&mut self, query: String, immediate: bool, cx: &mut Context<Self>) {
        self.search_task.take();
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;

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
        self.active_segment_idx = Some(idx);
        let sentence = self.input_state.read(cx).value().to_string();
        let outcome = LookupOutcome {
            query: seg.text.clone(),
            matched_text: seg.text.clone(),
            matched_byte_len: seg.text.len(),
            entries: seg.entries.clone(),
            segments: self.segments.clone(),
            parsed_doms: None,
        };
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
        let header = render_header(self, cx);
        let search_bar = Input::new(&self.input_state).cleanable(true);

        let mut root = v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header)
            .child(search_bar);

        if self.segments.len() > 1 {
            root = root.child(render_segments_bar(self, cx));
        }

        root.child(
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(self.results_view.clone()),
        )
    }
}
