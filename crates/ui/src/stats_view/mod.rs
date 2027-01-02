mod extensions_section;
mod header;
mod overview_tab;
mod settings_tab;

use std::sync::Arc;

use rapidhash::{HashMapExt as _, HashSetExt as _};

use gpui_kit::{
    AsyncApp, Context, EventEmitter, IntoElement, ParentElement, Render, Styled, WeakEntity,
    Window,
    component::{ActiveTheme, notification::Notification, v_flex},
    px,
};

use crate::anki_cache::{SharedAnkiTermCache, active_anki_cache_scope};
use crate::drafts::PendingNotesDb;
use crate::service::SharedYomichan;
use crate::stats::{
    DayInspectorSnapshot, FullStatsSnapshot, HeatmapMetric, SharedStats, StatsRange,
};
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

use header::render_header;
use overview_tab::render_overview_tab;
use settings_tab::render_settings_tab;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatsSubTab {
    Overview,
    Settings,
}

/// Events emitted by [`StatsView`] to the host shell.
#[derive(Clone, Debug)]
pub enum StatsViewEvent {
    OpenSearch(String),
    SettingsChanged,
}

/// Dedicated Statistics page featuring an interactive Overview tab (52-week heatmap,
/// Day Inspector, trend chart, unmined repeats, mature-card lookups, frequency bands,
/// and lookup sources) plus a granular Settings tab to toggle every feature individually
/// or turn everything off at once.
pub struct StatsView {
    pub(super) ycd: SharedYomichan,
    pub(super) drafts_db: PendingNotesDb,
    pub(super) ui_settings: SharedUiSettings,
    pub(super) tab: StatsSubTab,
    pub(super) range: StatsRange,
    pub(super) heatmap_metric: HeatmapMetric,
    pub(super) active_profile: String,
    pub(super) snapshot: Option<FullStatsSnapshot>,
    pub(super) selected_day: Option<String>,
    pub(super) day_inspector: Option<DayInspectorSnapshot>,
    pub(super) loading: bool,
    pub(super) syncing_anki: bool,
    pub(super) confirm_reset: bool,
    pub(super) confirm_delete_extension: Option<String>,
    load_gen: u64,
    day_gen: u64,
}

impl EventEmitter<StatsViewEvent> for StatsView {}

impl StatsView {
    pub fn new(
        ycd: SharedYomichan,
        drafts_db: PendingNotesDb,
        ui_settings: SharedUiSettings,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let active_profile = ycd.active_profile_name();
        let mut view = Self {
            ycd,
            drafts_db,
            ui_settings,
            tab: StatsSubTab::Overview,
            range: StatsRange::Days30,
            heatmap_metric: HeatmapMetric::Activity,
            active_profile,
            snapshot: None,
            selected_day: None,
            day_inspector: None,
            loading: false,
            syncing_anki: false,
            confirm_reset: false,
            confirm_delete_extension: None,
            load_gen: 0,
            day_gen: 0,
        };
        view.reload(cx);
        view
    }

    pub fn sync_profile(&mut self, cx: &mut Context<Self>) {
        let next = self.ycd.active_profile_name();
        if next != self.active_profile {
            self.active_profile = next;
            self.selected_day = None;
            self.day_inspector = None;
            self.confirm_reset = false;
            self.confirm_delete_extension = None;
        }
        self.reload(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.active_profile = self.ycd.active_profile_name();
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            return;
        };
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        let profile = self.active_profile.clone();
        let range = self.range;
        let (anki_terms, anki_knowledge) = cx
            .try_global::<SharedAnkiTermCache>()
            .and_then(|c| {
                let scope = active_anki_cache_scope(&self.ycd)?;
                Some((c.terms_for_scope(&scope), c.knowledge_for_scope(&scope)))
            })
            .unwrap_or_else(|| {
                (
                    Arc::new(crate::FastHashSet::new()),
                    Arc::new(crate::FastHashMap::new()),
                )
            });
        let drafted_terms = self.drafts_db.drafted_terms_for_profile(&profile);
        self.loading = true;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        stats.query_full_stats_blocking(
                            &profile,
                            range,
                            anki_terms,
                            anki_knowledge,
                            drafted_terms,
                        )
                    })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.load_gen != gen {
                        return;
                    }
                    this.loading = false;
                    if let Ok(snap) = res {
                        this.snapshot = Some(snap);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn select_range(&mut self, range: StatsRange, cx: &mut Context<Self>) {
        if self.range == range {
            return;
        }
        self.range = range;
        self.reload(cx);
    }

    pub fn open_day(&mut self, date_iso: String, cx: &mut Context<Self>) {
        self.tab = StatsSubTab::Overview;
        self.selected_day = Some(date_iso.clone());
        self.day_inspector = None;
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            cx.notify();
            return;
        };
        self.day_gen = self.day_gen.wrapping_add(1);
        let gen = self.day_gen;
        let profile = self.ycd.active_profile_name();
        self.active_profile = profile.clone();
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move { stats.query_day_inspector_blocking(&profile, &date_iso) })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.day_gen != gen {
                        return;
                    }
                    if let Ok(day) = res {
                        this.day_inspector = Some(day);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn close_day_inspector(&mut self, cx: &mut Context<Self>) {
        self.day_gen = self.day_gen.wrapping_add(1);
        self.selected_day = None;
        self.day_inspector = None;
        cx.notify();
    }

    pub(super) fn ignore_repeat_term(&mut self, term: String, cx: &mut Context<Self>) {
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            return;
        };
        let profile = self.active_profile.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move { stats.ignore_repeat_term_blocking(&profile, &term) })
                    .await;
                if res.is_ok() {
                    let _ = this.update(&mut cx, |this, cx| {
                        this.reload(cx);
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn sync_anki_knowledge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.syncing_anki {
            return;
        }
        let Some(cache) = cx.try_global::<SharedAnkiTermCache>().cloned() else {
            return;
        };
        let ycd = self.ycd.clone();
        let include_knowledge = self.ui_settings.stats().is_anki_knowledge_active();
        self.syncing_anki = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    cache.sync_active_profile_with_knowledge_blocking(&ycd, include_knowledge)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.syncing_anki = false;
                match res {
                    Ok(true) => {
                        push_toast(
                            window,
                            cx,
                            Notification::success("Synced Anki knowledge cache."),
                        );
                        this.reload(cx);
                    }
                    Ok(false) => {
                        push_toast(
                            window,
                            cx,
                            Notification::info("Anki sync skipped (unconfigured or already running)."),
                        );
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Anki sync failed: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reset_active_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirm_reset {
            self.confirm_reset = true;
            cx.notify();
            return;
        }
        self.confirm_reset = false;
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            return;
        };
        let profile = self.active_profile.clone();
        let profile_toast = profile.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { stats.reset_profile_blocking(&profile) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(()) => {
                        this.selected_day = None;
                        this.day_inspector = None;
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!("Reset statistics for '{profile_toast}'.")),
                        );
                        this.reload(cx);
                        cx.emit(StatsViewEvent::SettingsChanged);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Failed to reset stats: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn delete_extension_stats(
        &mut self,
        extension_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirm_delete_extension.as_deref() != Some(extension_id.as_str()) {
            self.confirm_delete_extension = Some(extension_id);
            cx.notify();
            return;
        }
        self.confirm_delete_extension = None;
        let Some(stats) = cx.try_global::<SharedStats>().cloned() else {
            return;
        };
        let profile = self.active_profile.clone();
        let profile_toast = profile.clone();
        let ext_toast = extension_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { stats.delete_extension_stats_blocking(&profile, &extension_id) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(_) => {
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!(
                                "Deleted statistics for '{ext_toast}' in '{profile_toast}'."
                            )),
                        );
                        this.reload(cx);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!(
                                "Failed to delete '{ext_toast}' statistics: {err}"
                            )),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_in_anki_browser(
        &mut self,
        term: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anki = self.ycd.0.read().anki().clone();
        cx.spawn_in(window, async move |_this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { anki.gui_browse_term(&term) })
                .await;
            if let Err(err) = res {
                let _ = cx.update(|window, cx| {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Could not open in Anki: {err}")),
                    );
                });
            }
        })
        .detach();
    }
}

impl Render for StatsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let header = render_header(self, cx);
        let body = match self.tab {
            StatsSubTab::Overview => render_overview_tab(self, cx),
            StatsSubTab::Settings => render_settings_tab(self, cx),
        };

        v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header)
            .child(body)
    }
}
