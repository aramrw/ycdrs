mod app_icon;
mod ipc_handler;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use clap::Parser;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, AsyncApp, Bounds, Entity, WindowBounds, WindowOptions,
    component::{Theme, ThemeMode},
    px,
};
use tokio::sync::mpsc as async_mpsc;
use tracing_subscriber::EnvFilter;
use yomichan_gpui::{
    AppShell, PendingNotesDb, PopupCallbacks, PopupController, SharedAnkiTermCache,
    SharedExtensionsManager, SharedLastMinedTarget, SharedSessionMinedTerms, SharedUiActionRegistry,
    SharedUiSettings, SharedYomichan, default_anki_cache_path, default_db_path, default_drafts_path,
    default_extensions_dir, default_ui_settings_path,
};
use yomichan_ipc::{IpcServer, default_ipc_addr};

use ipc_handler::{HostUiEvent, handle_ipc_request};

#[derive(Parser, Debug)]
#[command(
    name = "yomichan-app",
    version,
    about = "Lean core pure-Rust GPUI dictionary host (Search, Dictionaries, Anki, Settings + TCP IPC extensions)"
)]
struct Cli {
    /// Path to a .ycd database file or directory (auto-created on first run)
    #[arg(long, env = "YOMICHAN_DB")]
    db: Option<PathBuf>,

    /// Path to pending Anki drafts SQLite file
    #[arg(long, env = "YOMICHAN_DRAFTS_DB")]
    drafts_db: Option<PathBuf>,

    /// Loopback TCP address for the extension IPC server
    #[arg(long, env = "YOMICHAN_IPC_ADDR", default_value_t = default_ipc_addr())]
    ipc_addr: String,

    /// Disable starting the background TCP IPC extension server
    #[arg(long, default_value_t = false)]
    no_ipc: bool,
}

type MainWindowSlot = Rc<RefCell<Option<(AnyWindowHandle, Entity<AppShell>)>>>;

#[allow(clippy::too_many_arguments)]
fn open_or_focus_main_window(
    slot: &MainWindowSlot,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    ui_settings: &SharedUiSettings,
    ipc_addr: &str,
    popup: &PopupController,
    activate: bool,
    cx: &mut gpui_kit::App,
) -> Option<(AnyWindowHandle, Entity<AppShell>)> {
    let existing = slot.borrow().clone();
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

    let ycd_shell = ycd.clone();
    let drafts_shell = drafts.clone();
    let ui_settings_shell = ui_settings.clone();
    let ipc_addr_shell = ipc_addr.to_string();
    let popup_shell = popup.clone();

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
        *slot.borrow_mut() = Some((handle, entity.clone()));
        Some((handle, entity))
    } else {
        None
    }
}

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let db_path = cli.db.unwrap_or_else(default_db_path);
    let drafts_path = cli.drafts_db.unwrap_or_else(default_drafts_path);
    let _ = fs::create_dir_all(default_extensions_dir());

    let ycd = SharedYomichan::open(&db_path)?;
    let drafts = PendingNotesDb::open(&drafts_path)?;
    let anki_cache = SharedAnkiTermCache::open(default_anki_cache_path()).unwrap_or_else(|err| {
        tracing::warn!("Could not open Anki term cache DB, falling back to in-memory: {err}");
        SharedAnkiTermCache::in_memory().expect("in-memory anki cache")
    });
    let session_mined = SharedSessionMinedTerms::new();
    let ui_settings = SharedUiSettings::load_or_default(default_ui_settings_path());
    let last_mined = SharedLastMinedTarget::new();
    let ipc_addr = cli.ipc_addr.clone();

    let (ui_tx, mut ui_rx) = async_mpsc::unbounded_channel::<HostUiEvent>();
    let popup = PopupController::new();
    let ui_actions = SharedUiActionRegistry::new();

    let _ipc_server = if !cli.no_ipc {
        let ycd_srv = ycd.clone();
        let drafts_srv = drafts.clone();
        let ui_settings_srv = ui_settings.clone();
        let last_mined_srv = last_mined.clone();
        let session_mined_srv = session_mined.clone();
        let ui_actions_srv = ui_actions.clone();
        let ui_tx_srv = ui_tx.clone();
        let popup_active = popup.active_flag();
        match IpcServer::start(
            &ipc_addr,
            Arc::new(move |req| {
                handle_ipc_request(
                    req,
                    &ycd_srv,
                    &drafts_srv,
                    &ui_settings_srv,
                    &last_mined_srv,
                    &session_mined_srv,
                    &ui_actions_srv,
                    &ui_tx_srv,
                    &popup_active,
                )
            }),
        ) {
            Ok(srv) => Some(srv),
            Err(err) => {
                tracing::warn!("Could not bind IPC server on {ipc_addr}: {err}");
                None
            }
        }
    } else {
        None
    };

    let main_window_slot: MainWindowSlot = Rc::new(RefCell::new(None));
    let ext_mgr = SharedExtensionsManager::new();
    ext_mgr.auto_start_all(&ipc_addr);
    let ext_mgr_app = ext_mgr.clone();

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);

    {
        let main_slot = main_window_slot.clone();
        let ycd_r = ycd.clone();
        let drafts_r = drafts.clone();
        let ui_r = ui_settings.clone();
        let ipc_r = ipc_addr.clone();
        let popup_r = popup.clone();
        app.on_reopen(move |cx| {
            open_or_focus_main_window(
                &main_slot,
                &ycd_r,
                &drafts_r,
                &ui_r,
                &ipc_r,
                &popup_r,
                true,
                cx,
            );
        });
    }

    let anki_cache_app = anki_cache.clone();
    let session_mined_app = session_mined.clone();
    let ui_actions_app = ui_actions.clone();
    app.run(move |cx| {
        app_icon::set_macos_dock_icon();
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::global_mut(cx).notification.placement = gpui_kit::Anchor::BottomRight;
        cx.set_global(ycd.clone());
        cx.set_global(drafts.clone());
        cx.set_global(anki_cache_app.clone());
        cx.set_global(session_mined_app.clone());
        cx.set_global(ui_settings.clone());
        cx.set_global(last_mined.clone());
        cx.set_global(ext_mgr_app.clone());
        cx.set_global(ui_actions_app.clone());

        {
            let ui_actions_quit = ui_actions_app.clone();
            let ext_mgr_quit = ext_mgr_app.clone();
            cx.on_app_quit(move |_| {
                let ui_actions_quit = ui_actions_quit.clone();
                let ext_mgr_quit = ext_mgr_quit.clone();
                async move {
                    yomichan_gpui::term_audio::stop_audio();
                    ui_actions_quit.broadcast_shutdown();
                    ext_mgr_quit.stop_all();
                }
            })
            .detach();
        }

        {
            let ycd_sync = ycd.clone();
            let cache_sync = anki_cache_app.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(err) = cache_sync.sync_active_profile_blocking(&ycd_sync) {
                        tracing::debug!("Startup Anki cache sync skipped/offline: {err}");
                    }
                })
                .detach();
        }

        {
            let main_slot = main_window_slot.clone();
            let popup_c = popup.clone();
            cx.on_window_closed(move |_cx, closed_id| {
                if let Ok(mut guard) = main_slot.try_borrow_mut() {
                    if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
                popup_c.on_window_closed(closed_id);
            })
            .detach();
        }

        open_or_focus_main_window(
            &main_window_slot,
            &ycd,
            &drafts,
            &ui_settings,
            &ipc_addr,
            &popup,
            true,
            cx,
        )
        .expect("failed to open yomichan-app window");

        let ui_tx_open = ui_tx.clone();
        let ui_tx_drafts = ui_tx.clone();
        let popup_callbacks = PopupCallbacks {
            on_open_search: Some(Rc::new(move |query, _| {
                let _ = ui_tx_open.send(HostUiEvent::OpenSearch { query, focus: true });
            })),
            on_drafts_changed: Some(Rc::new(move |_| {
                let _ = ui_tx_drafts.send(HostUiEvent::RefreshDrafts);
            })),
            on_mine_entry: None,
            on_dismiss: None,
        };

        let ycd_loop = ycd.clone();
        let drafts_loop = drafts.clone();
        let ui_loop = ui_settings.clone();
        let ipc_loop = ipc_addr.clone();
        let main_slot_loop = main_window_slot.clone();
        let popup_loop = popup.clone();

        cx.spawn(move |cx: &mut AsyncApp| {
            let mut cx = cx.clone();

            async move {
                while let Some(ev) = ui_rx.recv().await {
                    match ev {
                        HostUiEvent::OpenSearch { query, focus } => {
                            let _ = cx.update(|cx| {
                                if let Some((handle, entity)) = open_or_focus_main_window(
                                    &main_slot_loop,
                                    &ycd_loop,
                                    &drafts_loop,
                                    &ui_loop,
                                    &ipc_loop,
                                    &popup_loop,
                                    focus,
                                    cx,
                                ) {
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
                                let main_is_open = main_slot_loop.borrow().is_some();
                                let use_popup = prefer_popup || !main_is_open;
                                if use_popup {
                                    if outcome.is_empty() && !popup_loop.is_open() {
                                        return;
                                    }
                                    popup_loop.show_or_update(
                                        &ycd_loop,
                                        &drafts_loop,
                                        &ui_loop,
                                        &popup_callbacks,
                                        outcome,
                                        sentence,
                                        anchor,
                                        cx,
                                    );
                                } else {
                                    let existing = main_slot_loop.borrow().clone();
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
                                let existing = main_slot_loop.borrow().clone();
                                if let Some((_, entity)) = existing {
                                    entity.update(cx, |shell, cx| {
                                        shell.refresh_drafts(cx);
                                    });
                                }
                            });
                        }
                        HostUiEvent::HidePopup { force } => {
                            let _ = cx.update(|cx| {
                                popup_loop.hide(force, cx);
                            });
                        }
                        HostUiEvent::SuspendPopup => {
                            let _ = cx.update(|cx| {
                                popup_loop.suspend(cx);
                            });
                        }
                        HostUiEvent::RestorePopup => {
                            let _ = cx.update(|cx| {
                                popup_loop.restore(cx);
                            });
                        }
                        HostUiEvent::ShowPopup {
                            outcome,
                            sentence,
                            anchor,
                        } => {
                            let _ = cx.update(|cx| {
                                if outcome.is_empty() && !popup_loop.is_open() {
                                    return;
                                }
                                popup_loop.show_or_update(
                                    &ycd_loop,
                                    &drafts_loop,
                                    &ui_loop,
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
                                let existing = main_slot_loop.borrow().clone();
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
                    }
                }
            }
        })
        .detach();
    });

    ui_actions.broadcast_shutdown();
    ext_mgr.stop_all();
    Ok(())
}
