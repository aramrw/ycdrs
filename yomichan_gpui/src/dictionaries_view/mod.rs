mod card;
mod header;
mod list;

use std::path::PathBuf;

use gpui_kit::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, PathPromptOptions,
    Render, Styled, Window,
    component::{ActiveTheme, notification::Notification, scroll::ScrollableElement, v_flex},
    div, px,
};
use rapidhash::HashMapExt as _;
use tokio::sync::mpsc as async_mpsc;
use yomichan_rs::database::DictionarySummary;
use yomichan_rs::database::dictionary_importer::ImportProgress;

use crate::FastHashMap;

use crate::service::SharedYomichan;
use crate::toast::push_toast;

use header::render_header;
use list::{render_dict_list, render_import_progress};

/// Events emitted by [`DictionariesView`] when installed dictionaries change.
#[derive(Clone, Debug)]
pub enum DictionariesViewEvent {
    Changed,
}

/// Dictionaries management page: import Yomitan `.zip` archives with live progress meter,
/// toggle enabled state, inspect entry counts, and remove dictionaries.
pub struct DictionariesView {
    ycd: SharedYomichan,
    active_profile: String,
    summaries: Vec<DictionarySummary>,
    enabled_map: FastHashMap<String, bool>,
    importing: bool,
    import_progress: Option<ImportProgress>,
}

impl EventEmitter<DictionariesViewEvent> for DictionariesView {}

impl DictionariesView {
    pub fn new(ycd: SharedYomichan, _window: &mut Window, _cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            ycd,
            active_profile: "Default".to_string(),
            summaries: Vec::new(),
            enabled_map: FastHashMap::new(),
            importing: false,
            import_progress: None,
        };
        view.reload_from_db();
        view
    }

    pub fn reload_from_db(&mut self) {
        let guard = self.ycd.0.read();
        {
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            self.active_profile = opts
                .profiles
                .get_index(opts.current_profile)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| "Default".to_string());
        }
        self.summaries = guard.dictionary_summaries().unwrap_or_default();
        self.enabled_map = guard
            .with_profile(|p| {
                p.dictionaries()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.enabled))
                    .collect()
            })
            .unwrap_or_default();
    }

    fn import_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Select Yomitan Dictionary (.zip)".into()),
        });

        let ycd = self.ycd.clone();
        self.importing = true;
        self.import_progress = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let selected: Option<Vec<PathBuf>> = rx.await.ok().and_then(|r| r.ok()).flatten();
            let Some(paths) = selected.filter(|p| !p.is_empty()) else {
                let _ = this.update(cx, |this, cx| {
                    this.importing = false;
                    this.import_progress = None;
                    cx.notify();
                });
                return;
            };

            let count = paths.len();
            let (prog_tx, mut prog_rx) = async_mpsc::unbounded_channel::<ImportProgress>();

            let _ = this.update(cx, |this, cx| {
                this.import_progress = Some(ImportProgress {
                    file_index: 0,
                    total_files: count,
                    dictionary_name: String::new(),
                    stage: format!("Starting import of {count} file(s)…"),
                    percent: 2.0,
                });
                cx.notify();
            });

            // Drive live UI updates while the Rayon + SQLite import runs on a background thread.
            let ui_handle = this.clone();
            let mut ui_cx = cx.clone();
            let progress_task = ui_cx.spawn(async move |cx| {
                let mut cx = cx.clone();
                while let Some(prog) = prog_rx.recv().await {
                    let _ = ui_handle.update(&mut cx, |this, cx| {
                        this.import_progress = Some(prog);
                        cx.notify();
                    });
                }
            });

            let res = cx
                .background_executor()
                .spawn(async move {
                    ycd.0
                        .read()
                        .import_dictionaries_with_progress(&paths, move |progress| {
                            let _ = prog_tx.send(progress);
                        })
                })
                .await;

            progress_task.await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.importing = false;
                this.import_progress = None;
                match res {
                    Ok(()) => {
                        this.ycd.invalidate_stylesheets();
                        this.reload_from_db();
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!("Imported {count} dictionary file(s).")),
                        );
                        cx.emit(DictionariesViewEvent::Changed);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Import failed: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_enabled(&mut self, name: String, enabled: bool, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        self.enabled_map.insert(name.clone(), enabled);

        {
            let guard = ycd.0.read();
            let _ = guard.with_profile_mut(|p| {
                let entry = p
                    .dictionaries_mut()
                    .entry(name.clone())
                    .or_insert_with(|| {
                        yomichan_rs::settings::core::DictionaryOptions::new(name.clone())
                    });
                entry.enabled = enabled;
            });
            let _ = guard.save_settings();
        }
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    fn remove_dictionary(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        let display_name = name.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ycd.0.write().remove_dictionary(&name) })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(()) => {
                        this.ycd.invalidate_stylesheets();
                        this.reload_from_db();
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!("Removed '{display_name}'.")),
                        );
                        cx.emit(DictionariesViewEvent::Changed);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Remove failed: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for DictionariesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let header = render_header(self, cx);
        let list = render_dict_list(self, cx);

        let mut root = v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header);

        if let Some(prog) = &self.import_progress {
            root = root.child(render_import_progress(prog, cx));
        }

        root.child(
            div()
                .id("dictionaries-scroll")
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scrollbar()
                .child(list),
        )
    }
}
