mod sidebar;
mod status_bar;

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Subscription, Window,
    component::{ActiveTheme, h_flex, v_flex},
    div, px,
};
use rapidhash::HashMapExt as _;

use crate::FastHashMap;

use crate::anki_cache::{SharedAnkiTermCache, SharedSessionMinedTerms, default_anki_cache_path};
use crate::anki_view::{AnkiView, AnkiViewEvent};
use crate::dictionaries_view::{DictionariesView, DictionariesViewEvent};
use crate::drafts::PendingNotesDb;
use crate::extension::{HostContext, YomichanPageExtension};
use crate::extensions_view::{ExtensionsView, ExtensionsViewEvent, SharedExtensionsManager};
use crate::history::{SharedRecentLookups, default_recent_lookups_path};
use crate::popup_view::{PopupCallbacks, PopupController};
use crate::search_view::{SearchView, SearchViewEvent};
use crate::service::SharedYomichan;
use crate::settings_view::{SettingsView, SettingsViewEvent};
use crate::stats::{SharedStats, default_stats_path};
use crate::stats_view::{StatsView, StatsViewEvent};
use crate::ui_actions::SharedUiActionRegistry;
use crate::ui_config::SharedUiSettings;

use sidebar::render_sidebar;
use status_bar::render_status_bar;

/// Shared lighter accent-gray structural divider color used across the workbench frame.
pub(crate) fn chrome_divider(cx: &App) -> gpui_kit::Hsla {
    if crate::active_app_theme(cx) == crate::AppTheme::Dark {
        gpui_kit::rgba(0x3a3e46ff).into()
    } else {
        cx.theme().border
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivePage {
    Search,
    Dictionaries,
    Anki,
    Stats,
    Extensions,
    Settings,
    Extension(String),
}

struct RegisteredExtension {
    id: &'static str,
    title: &'static str,
    view: AnyView,
}

/// Core 5-page desktop shell (`Search`, `Dictionaries`, `Anki`, `Extensions`, `Settings`)
/// with a slim icon-only activity rail, full-width bottom status bar, and pluggable
/// [`YomichanPageExtension`] modules.
pub struct AppShell {
    ycd: SharedYomichan,
    drafts_db: PendingNotesDb,
    ui_settings: SharedUiSettings,
    ipc_addr: String,
    active_page: ActivePage,
    pub(super) sidebar_visible: bool,
    anki_connected: Option<bool>,
    pub(super) cached_dict_count: usize,
    pub(super) cached_enabled_dict_count: usize,
    pub(super) cached_draft_count: usize,
    pub(super) cached_ext_running_count: usize,
    pub(super) cached_active_profile: String,
    pub(super) cached_profile_names: Vec<String>,
    pub(super) cached_language: String,
    ext_mgr: SharedExtensionsManager,
    search_view: Entity<SearchView>,
    dictionaries_view: Entity<DictionariesView>,
    anki_view: Entity<AnkiView>,
    stats_view: Entity<StatsView>,
    extensions_view: Entity<ExtensionsView>,
    settings_view: Entity<SettingsView>,
    extensions: Vec<RegisteredExtension>,
    extension_index: FastHashMap<String, usize>,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ycd: SharedYomichan,
        drafts_db: PendingNotesDb,
        ui_settings: SharedUiSettings,
        ipc_addr: String,
        popup: PopupController,
        extensions: Vec<Box<dyn YomichanPageExtension>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if cx.try_global::<SharedAnkiTermCache>().is_none() {
            if let Ok(cache) = SharedAnkiTermCache::open(default_anki_cache_path())
                .or_else(|_| SharedAnkiTermCache::in_memory())
            {
                cx.set_global(cache);
            }
        }
        if cx.try_global::<SharedSessionMinedTerms>().is_none() {
            cx.set_global(SharedSessionMinedTerms::new());
        }
        if cx.try_global::<SharedRecentLookups>().is_none() {
            cx.set_global(SharedRecentLookups::open(default_recent_lookups_path()));
        }
        if cx.try_global::<SharedStats>().is_none() {
            if let Ok(stats) = SharedStats::open(default_stats_path())
                .or_else(|_| SharedStats::in_memory())
            {
                cx.set_global(stats);
            }
        }
        let ext_mgr = cx
            .try_global::<SharedExtensionsManager>()
            .cloned()
            .unwrap_or_else(SharedExtensionsManager::new);
        let search_view = cx.new(|cx| {
            SearchView::new(ycd.clone(), window, cx)
                .with_drafts(drafts_db.clone(), cx)
                .with_ui_settings(ui_settings.clone(), cx)
        });
        let dictionaries_view = cx.new(|cx| {
            DictionariesView::new(ycd.clone(), window, cx).with_ui_settings(ui_settings.clone())
        });
        let anki_view = cx.new(|cx| {
            AnkiView::new(ycd.clone(), drafts_db.clone(), window, cx)
                .with_ui_settings(ui_settings.clone())
        });
        let stats_view = cx.new(|cx| {
            StatsView::new(ycd.clone(), drafts_db.clone(), ui_settings.clone(), window, cx)
        });
        let extensions_view =
            cx.new(|cx| ExtensionsView::new(ext_mgr.clone(), ipc_addr.clone(), cx));
        let settings_view = cx.new(|cx| {
            SettingsView::new(ycd.clone(), ui_settings.clone(), ipc_addr.clone(), window, cx)
        });

        let dicts_sub = cx.subscribe(&dictionaries_view, |this, _, ev, cx| match ev {
            DictionariesViewEvent::Changed => {
                this.refresh_sidebar_counts();
                this.search_view.update(cx, |v, cx| {
                    v.sync_metadata(cx);
                    v.refresh_stylesheets(cx);
                    v.rerun_current_search(cx);
                });
                cx.notify();
            }
        });

        let settings_sub =
            cx.subscribe_in(&settings_view, window, |this, _, ev, window, cx| match ev {
                SettingsViewEvent::Changed => {
                    this.sync_all_views_for_profile(window, cx);
                }
            });

        let search_sub =
            cx.subscribe_in(&search_view, window, |this, _, ev, window, cx| match ev {
                SearchViewEvent::DraftsChanged => {
                    this.refresh_sidebar_counts();
                    this.anki_view.update(cx, |v, cx| {
                        v.reload_drafts();
                        cx.notify();
                    });
                    cx.notify();
                }
                SearchViewEvent::ProfileChanged => {
                    this.sync_all_views_for_profile(window, cx);
                }
                SearchViewEvent::OpenStats => {
                    this.select_page(ActivePage::Stats, cx);
                }
                SearchViewEvent::OpenStatsDay(day) => {
                    this.select_page(ActivePage::Stats, cx);
                    this.stats_view.update(cx, |v, cx| v.open_day(day.clone(), cx));
                }
            });

        let anki_sub = cx.subscribe(&anki_view, |this, _, ev, cx| match ev {
            AnkiViewEvent::DraftsChanged => {
                this.refresh_sidebar_counts();
                this.search_view
                    .update(cx, |v, cx| v.sync_drafts_and_recheck(cx));
                cx.notify();
            }
            AnkiViewEvent::ConnectionChanged(connected) => {
                this.anki_connected = Some(*connected);
                cx.notify();
            }
        });

        let extensions_sub = cx.subscribe(&extensions_view, |this, _, ev, cx| match ev {
            ExtensionsViewEvent::Changed => {
                this.refresh_sidebar_counts();
                cx.notify();
            }
        });

        let stats_sub =
            cx.subscribe_in(&stats_view, window, |this, _, ev, window, cx| match ev {
                StatsViewEvent::OpenSearch(term) => {
                    this.open_search_query(term.clone(), window, cx);
                }
                StatsViewEvent::SettingsChanged => {
                    this.search_view.update(cx, |_, cx| cx.notify());
                    cx.notify();
                }
            });

        let shell_weak = cx.entity().downgrade();
        let shell_weak_drafts = shell_weak.clone();
        let popup_callbacks = PopupCallbacks {
            on_open_search: None,
            on_drafts_changed: Some(Rc::new(move |cx| {
                let _ = shell_weak_drafts.update(cx, |shell, cx| {
                    shell.refresh_drafts(cx);
                });
            })),
            on_mine_entry: None,
            on_dismiss: None,
        };
        let host_ctx = HostContext {
            ycd: ycd.clone(),
            drafts: drafts_db.clone(),
            ui_settings: ui_settings.clone(),
            ipc_addr: ipc_addr.clone(),
            open_search: Arc::new(move |query: String, window: &mut Window, cx: &mut App| {
                let _ = shell_weak.update(cx, |shell, cx| {
                    shell.open_search_query(query, window, cx);
                });
            }),
            popup,
            popup_callbacks,
        };

        let mut registered = Vec::with_capacity(extensions.len());
        let mut extension_index = FastHashMap::new();
        for ext in extensions {
            let id = ext.id();
            let title = ext.title();
            let view = ext.build(host_ctx.clone(), window, cx);
            extension_index.insert(id.to_string(), registered.len());
            registered.push(RegisteredExtension { id, title, view });
        }

        let mut shell = Self {
            ycd,
            drafts_db,
            ui_settings,
            ipc_addr,
            active_page: ActivePage::Search,
            sidebar_visible: true,
            anki_connected: None,
            cached_dict_count: 0,
            cached_enabled_dict_count: 0,
            cached_draft_count: 0,
            cached_ext_running_count: 0,
            cached_active_profile: "Default".to_string(),
            cached_profile_names: Vec::new(),
            cached_language: "ja".to_string(),
            ext_mgr,
            search_view,
            dictionaries_view,
            anki_view,
            stats_view,
            extensions_view,
            settings_view,
            extensions: registered,
            extension_index,
            _subscriptions: vec![
                dicts_sub,
                settings_sub,
                search_sub,
                anki_sub,
                extensions_sub,
                stats_sub,
            ],
        };
        shell.refresh_sidebar_counts();
        shell
    }

    fn refresh_sidebar_counts(&mut self) {
        let active_profile = self.ycd.active_profile_name();
        self.cached_draft_count = self.drafts_db.count_for_profile(&active_profile);
        let guard = self.ycd.0.read();
        let total = guard.dictionary_count().unwrap_or(0);
        let (language, enabled, profile_names) = {
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            let names: Vec<String> = opts.profiles.keys().cloned().collect();
            if let Some((_, pf_ptr)) = opts.profiles.get_index(opts.current_profile) {
                let pf = pf_ptr.read();
                let lang = pf.options().general.language.clone();
                let en = pf.dictionaries().values().filter(|d| d.enabled).count();
                (lang, en.min(total), names)
            } else {
                ("ja".to_string(), 0, names)
            }
        };
        self.cached_dict_count = total;
        self.cached_enabled_dict_count = enabled;
        self.cached_active_profile = active_profile;
        self.cached_profile_names = profile_names;
        self.cached_language = language;
        self.cached_ext_running_count = self.ext_mgr.running_count();
    }

    /// Switches directly to the named profile and syncs all views.
    pub fn switch_profile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search_view.update(cx, |v, cx| {
            v.switch_profile(name, window, cx);
        });
    }

    /// Toggles visibility of the left icon-only activity rail (`⌘B`).
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    /// Cycles to the next configured profile and syncs all views.
    pub fn cycle_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_view.update(cx, |v, cx| {
            v.cycle_profile(window, cx);
        });
    }

    /// Returns the currently selected dictionary entry in the Search view, if any.
    pub fn selected_entry_snapshot(
        &self,
        cx: &gpui_kit::App,
    ) -> Option<ycdrs_ipc::SelectedEntrySnapshot> {
        self.search_view.read(cx).selected_entry_snapshot(cx)
    }

    /// Switches to the Search page and executes `query` immediately.
    pub fn open_search_query(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_page = ActivePage::Search;
        self.search_view.update(cx, |v, cx| {
            v.sync_metadata(cx);
            v.search_immediately(query, window, cx);
        });
        if let Some(reg) = cx.try_global::<SharedUiActionRegistry>() {
            let profile = self.ycd.active_profile_name();
            let language = self
                .ycd
                .0
                .read()
                .language()
                .unwrap_or_else(|_| "ja".to_string());
            reg.broadcast_profile_changed(profile, language);
        }
        cx.notify();
    }

    /// Reloads pending Anki drafts (e.g. after an IPC extension queues a card).
    pub fn refresh_drafts(&mut self, cx: &mut Context<Self>) {
        self.refresh_sidebar_counts();
        self.anki_view.update(cx, |v, cx| {
            v.reload_drafts();
            cx.notify();
        });
        self.search_view
            .update(cx, |v, cx| v.sync_drafts_and_recheck(cx));
        if let Some(reg) = cx.try_global::<SharedUiActionRegistry>() {
            let profile = self.ycd.active_profile_name();
            let language = self
                .ycd
                .0
                .read()
                .language()
                .unwrap_or_else(|_| "ja".to_string());
            reg.broadcast_profile_changed(profile, language);
        }
        cx.notify();
    }

    /// Refreshes header UI action slots after an extension registers or unregisters actions.
    pub fn notify_ui_actions_changed(&mut self, cx: &mut Context<Self>) {
        self.search_view.update(cx, |_, cx| cx.notify());
        self.stats_view.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn sync_all_views_for_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_sidebar_counts();
        self.search_view.update(cx, |v, cx| {
            v.sync_metadata(cx);
            v.sync_drafts_and_recheck(cx);
            v.rerun_current_search(cx);
        });
        self.dictionaries_view.update(cx, |v, cx| {
            v.reload_from_db();
            cx.notify();
        });
        self.anki_view
            .update(cx, |v, cx| v.reload_for_profile(window, cx));
        self.stats_view.update(cx, |v, cx| v.sync_profile(cx));
        self.settings_view.update(cx, |v, cx| {
            v.sync_from_options();
            cx.notify();
        });
        if let Some(cache) = cx.try_global::<SharedAnkiTermCache>().cloned() {
            let ycd = self.ycd.clone();
            let include_knowledge = self.ui_settings.stats().is_anki_knowledge_active();
            cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
                let mut cx = cx.clone();
                async move {
                    let synced = cx
                        .background_executor()
                        .spawn(async move {
                            cache.sync_active_profile_with_knowledge_blocking(
                                &ycd,
                                include_knowledge,
                            )
                        })
                        .await
                        .unwrap_or(false);
                    if synced {
                        let _ = this.update(&mut cx, |this, cx| {
                            this.search_view
                                .update(cx, |v, cx| v.sync_results_view_caches(cx));
                            this.stats_view.update(cx, |v, cx| v.reload(cx));
                        });
                    }
                }
            })
            .detach();
        }
        if let Some(reg) = cx.try_global::<SharedUiActionRegistry>() {
            let profile = self.ycd.active_profile_name();
            let language = self
                .ycd
                .0
                .read()
                .language()
                .unwrap_or_else(|_| "ja".to_string());
            reg.broadcast_profile_changed(profile, language);
        }
        cx.notify();
    }

    pub fn select_page(&mut self, page: ActivePage, cx: &mut Context<Self>) {
        if self.active_page == page {
            return;
        }
        match &page {
            ActivePage::Search => {
                self.search_view.update(cx, |v, cx| v.sync_metadata(cx));
            }
            ActivePage::Dictionaries => {
                self.refresh_sidebar_counts();
                self.dictionaries_view.update(cx, |v, cx| {
                    v.reload_from_db();
                    cx.notify();
                });
            }
            ActivePage::Anki => {
                self.refresh_sidebar_counts();
                self.anki_view.update(cx, |v, cx| {
                    v.on_page_opened(cx);
                });
            }
            ActivePage::Stats => {
                self.stats_view.update(cx, |v, cx| {
                    v.reload(cx);
                });
            }
            ActivePage::Extensions => {
                self.extensions_view.update(cx, |v, cx| v.reload(cx));
                self.refresh_sidebar_counts();
            }
            ActivePage::Settings => {
                self.settings_view.update(cx, |v, cx| {
                    v.sync_from_options();
                    cx.notify();
                });
            }
            _ => {}
        }
        self.active_page = page;
        if let Some(reg) = cx.try_global::<SharedUiActionRegistry>() {
            let profile = self.ycd.active_profile_name();
            let language = self
                .ycd
                .0
                .read()
                .language()
                .unwrap_or_else(|_| "ja".to_string());
            reg.broadcast_profile_changed(profile, language);
        }
        cx.notify();
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let sidebar = self.sidebar_visible.then(|| render_sidebar(self, cx));
        let status = render_status_bar(self, cx);

        let page_view: gpui_kit::AnyElement = match &self.active_page {
            ActivePage::Search => self.search_view.clone().into_any_element(),
            ActivePage::Dictionaries => self.dictionaries_view.clone().into_any_element(),
            ActivePage::Anki => self.anki_view.clone().into_any_element(),
            ActivePage::Stats => self.stats_view.clone().into_any_element(),
            ActivePage::Extensions => self.extensions_view.clone().into_any_element(),
            ActivePage::Settings => self.settings_view.clone().into_any_element(),
            ActivePage::Extension(id) => {
                if let Some(&idx) = self.extension_index.get(id) {
                    self.extensions[idx].view.clone().into_any_element()
                } else {
                    div().size_full().into_any_element()
                }
            }
        };

        let mut body = h_flex().w_full().flex_1().min_h(px(0.0)).overflow_hidden();
        if let Some(rail) = sidebar {
            body = body.child(rail);
        }
        body = body.child(
            v_flex()
                .flex_1()
                .h_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(page_view),
        );

        v_flex()
            .id("app-shell-root")
            .size_full()
            .bg(bg)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let mods = ev.keystroke.modifiers;
                if !(mods.platform && !mods.alt && !mods.control) {
                    return;
                }
                let key = ev.keystroke.key.as_str();
                match key {
                    "1" => {
                        this.select_page(ActivePage::Search, cx);
                        cx.stop_propagation();
                    }
                    "2" => {
                        this.select_page(ActivePage::Dictionaries, cx);
                        cx.stop_propagation();
                    }
                    "3" => {
                        this.select_page(ActivePage::Anki, cx);
                        cx.stop_propagation();
                    }
                    "4" => {
                        this.select_page(ActivePage::Stats, cx);
                        cx.stop_propagation();
                    }
                    "5" => {
                        this.select_page(ActivePage::Extensions, cx);
                        cx.stop_propagation();
                    }
                    "6" => {
                        this.select_page(ActivePage::Settings, cx);
                        cx.stop_propagation();
                    }
                    k if k.eq_ignore_ascii_case("b") => {
                        this.toggle_sidebar(cx);
                        cx.stop_propagation();
                    }
                    k if k.eq_ignore_ascii_case("k") => {
                        this.select_page(ActivePage::Search, cx);
                        this.search_view
                            .update(cx, |v, cx| v.focus_input(window, cx));
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(body)
            .child(status)
    }
}
