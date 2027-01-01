mod sidebar;

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, Window,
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
use crate::popup_view::{PopupCallbacks, PopupController};
use crate::search_view::{SearchView, SearchViewEvent};
use crate::service::SharedYomichan;
use crate::settings_view::{SettingsView, SettingsViewEvent};
use crate::ui_actions::SharedUiActionRegistry;
use crate::ui_config::SharedUiSettings;

use sidebar::render_sidebar;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivePage {
    Search,
    Dictionaries,
    Anki,
    Extensions,
    Settings,
    Extension(String),
}

struct RegisteredExtension {
    id: &'static str,
    title: &'static str,
    view: AnyView,
}

/// Core 4-page desktop shell (`Search`, `Dictionaries`, `Anki`, `Settings`) with a
/// sidebar slot for pluggable [`YomichanPageExtension`] modules.
pub struct AppShell {
    ycd: SharedYomichan,
    drafts_db: PendingNotesDb,
    ipc_addr: String,
    active_page: ActivePage,
    anki_connected: Option<bool>,
    pub(super) cached_dict_count: usize,
    pub(super) cached_draft_count: usize,
    pub(super) cached_ext_running_count: usize,
    ext_mgr: SharedExtensionsManager,
    search_view: Entity<SearchView>,
    dictionaries_view: Entity<DictionariesView>,
    anki_view: Entity<AnkiView>,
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
            ipc_addr,
            active_page: ActivePage::Search,
            anki_connected: None,
            cached_dict_count: 0,
            cached_draft_count: 0,
            cached_ext_running_count: 0,
            ext_mgr,
            search_view,
            dictionaries_view,
            anki_view,
            extensions_view,
            settings_view,
            extensions: registered,
            extension_index,
            _subscriptions: vec![dicts_sub, settings_sub, search_sub, anki_sub, extensions_sub],
        };
        shell.refresh_sidebar_counts();
        shell
    }

    fn refresh_sidebar_counts(&mut self) {
        let active_profile = self.ycd.active_profile_name();
        self.cached_draft_count = self.drafts_db.count_for_profile(&active_profile);
        self.cached_dict_count = self.ycd.0.read().dictionary_count().unwrap_or(0);
        self.cached_ext_running_count = self.ext_mgr.running_count();
    }

    /// Returns the currently selected dictionary entry in the Search view, if any.
    pub fn selected_entry_snapshot(
        &self,
        cx: &gpui_kit::App,
    ) -> Option<yomichan_ipc::SelectedEntrySnapshot> {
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
        self.settings_view.update(cx, |v, cx| {
            v.sync_from_options();
            cx.notify();
        });
        if let Some(cache) = cx.try_global::<SharedAnkiTermCache>().cloned() {
            let ycd = self.ycd.clone();
            cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
                let mut cx = cx.clone();
                async move {
                    let synced = cx
                        .background_executor()
                        .spawn(async move { cache.sync_active_profile_blocking(&ycd) })
                        .await
                        .unwrap_or(false);
                    if synced {
                        let _ = this.update(&mut cx, |this, cx| {
                            this.search_view
                                .update(cx, |v, cx| v.sync_results_view_caches(cx));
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
        let sidebar = render_sidebar(self, cx);

        let page_view: gpui_kit::AnyElement = match &self.active_page {
            ActivePage::Search => self.search_view.clone().into_any_element(),
            ActivePage::Dictionaries => self.dictionaries_view.clone().into_any_element(),
            ActivePage::Anki => self.anki_view.clone().into_any_element(),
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

        h_flex().size_full().bg(bg).child(sidebar).child(
            v_flex()
                .flex_1()
                .h_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(page_view),
        )
    }
}
