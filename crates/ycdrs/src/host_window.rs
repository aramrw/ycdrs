use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Entity, WindowBounds, WindowOptions,
    px,
};
use tokio::sync::mpsc as async_mpsc;
use ycdrs_ui::{
    AppShell, PendingNotesDb, PopupCallbacks, PopupController, SharedUiSettings, SharedYomichan,
};

use crate::app_icon;
use crate::ipc_handler::HostUiEvent;

pub(crate) type MainWindowSlot = Rc<RefCell<Option<(AnyWindowHandle, Entity<AppShell>)>>>;

/// Bundles the shared handles required to open or focus the main `yomichan-app` window
/// and dispatch incoming IPC UI events onto it.
#[derive(Clone)]
pub(crate) struct WindowHost {
    pub slot: MainWindowSlot,
    pub ycd: SharedYomichan,
    pub drafts: PendingNotesDb,
    pub ui_settings: SharedUiSettings,
    pub ipc_addr: String,
    pub popup: PopupController,
}

impl WindowHost {
    pub(crate) fn open_or_focus(
        &self,
        activate: bool,
        cx: &mut App,
    ) -> Option<(AnyWindowHandle, Entity<AppShell>)> {
        let existing = self.slot.borrow().clone();
        if let Some((handle, entity)) = existing {
            if activate {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            return Some((handle, entity));
        }

        let bounds = Bounds::centered(None, gpui_kit::size(px(1100.0), px(740.0)), cx);
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        app_icon::apply_window_icon(&mut options);

        let ycd_shell = self.ycd.clone();
        let drafts_shell = self.drafts.clone();
        let ui_settings_shell = self.ui_settings.clone();
        let ipc_addr_shell = self.ipc_addr.clone();
        let popup_shell = self.popup.clone();

        if let Ok((handle, entity)) = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                AppShell::new(
                    ycd_shell,
                    drafts_shell,
                    ui_settings_shell,
                    ipc_addr_shell,
                    popup_shell,
                    Vec::new(),
                    window,
                    cx,
                )
            })
        }) {
            *self.slot.borrow_mut() = Some((handle, entity.clone()));
            Some((handle, entity))
        } else {
            None
        }
    }
}

pub(crate) fn spawn_ui_event_loop(
    host: WindowHost,
    popup_callbacks: PopupCallbacks,
    mut ui_rx: async_mpsc::UnboundedReceiver<HostUiEvent>,
    cx: &mut App,
) {
    cx.spawn(move |cx: &mut AsyncApp| {
        let mut cx = cx.clone();

        async move {
            while let Some(ev) = ui_rx.recv().await {
                match ev {
                    HostUiEvent::OpenSearch { query, focus } => {
                        let _ = cx.update(|cx| {
                            host.popup.clear_last_selected();
                            if let Some((handle, entity)) = host.open_or_focus(focus, cx) {
                                let _ = handle.update(cx, |_, window, cx| {
                                    entity.update(cx, |shell, cx| {
                                        shell.open_search_query(query, window, cx);
                                    });
                                    window.refresh();
                                    if focus {
                                        window.activate_window();
                                    }
                                });
                            }
                        });
                    }
                    HostUiEvent::HoverPopupOrSearch {
                        query,
                        outcome,
                        sentence,
                        focus,
                        prefer_popup,
                        anchor,
                    } => {
                        let _ = cx.update(|cx| {
                            let main_is_open = host.slot.borrow().is_some();
                            let use_popup = prefer_popup || !main_is_open;
                            if use_popup {
                                if outcome.is_empty() && !host.popup.is_open() {
                                    return;
                                }
                                host.popup.show_or_update(
                                    &host.ycd,
                                    &host.drafts,
                                    &host.ui_settings,
                                    &popup_callbacks,
                                    outcome,
                                    sentence,
                                    anchor,
                                    cx,
                                );
                            } else {
                                host.popup.clear_last_selected();
                                let existing = host.slot.borrow().clone();
                                if let Some((handle, entity)) = existing {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        entity.update(cx, |shell, cx| {
                                            shell.open_search_query(query, window, cx);
                                        });
                                        window.refresh();
                                        if focus {
                                            window.activate_window();
                                        }
                                    });
                                }
                            }
                        });
                    }
                    HostUiEvent::RefreshDrafts => {
                        let _ = cx.update(|cx| {
                            let existing = host.slot.borrow().clone();
                            if let Some((_, entity)) = existing {
                                entity.update(cx, |shell, cx| {
                                    shell.refresh_drafts(cx);
                                });
                            }
                        });
                    }
                    HostUiEvent::HidePopup { force } => {
                        let _ = cx.update(|cx| {
                            host.popup.hide(force, cx);
                        });
                    }
                    HostUiEvent::SuspendPopup => {
                        let _ = cx.update(|cx| {
                            host.popup.suspend(cx);
                        });
                    }
                    HostUiEvent::RestorePopup => {
                        let _ = cx.update(|cx| {
                            host.popup.restore(cx);
                        });
                    }
                    HostUiEvent::ShowPopup {
                        outcome,
                        sentence,
                        anchor,
                    } => {
                        let _ = cx.update(|cx| {
                            if outcome.is_empty() && !host.popup.is_open() {
                                return;
                            }
                            host.popup.show_or_update(
                                &host.ycd,
                                &host.drafts,
                                &host.ui_settings,
                                &popup_callbacks,
                                outcome,
                                sentence,
                                anchor,
                                cx,
                            );
                        });
                    }
                    HostUiEvent::UiActionsChanged => {
                        let _ = cx.update(|cx| {
                            let existing = host.slot.borrow().clone();
                            if let Some((handle, entity)) = existing {
                                let _ = handle.update(cx, |_, window, cx| {
                                    entity.update(cx, |shell, cx| {
                                        shell.notify_ui_actions_changed(cx);
                                    });
                                    window.refresh();
                                });
                            }
                        });
                    }
                    HostUiEvent::GetSelectedEntry { reply } => {
                        let selection = cx.update(|cx| {
                            host.popup.selected_entry_snapshot(cx).or_else(|| {
                                host.slot
                                    .borrow()
                                    .as_ref()
                                    .and_then(|(_, shell)| shell.read(cx).selected_entry_snapshot(cx))
                            })
                        });
                        let _ = reply.send(selection);
                    }
                }
            }
        }
    })
    .detach();
}
