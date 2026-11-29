mod ipc_handler;
mod popup_view;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use clap::Parser;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Entity, Pixels, Point, Size,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    component::{Theme, ThemeMode},
    px,
};
use tokio::sync::mpsc as async_mpsc;
use tracing_subscriber::EnvFilter;
use yomichan_gpui::{
    AppShell, LookupOutcome, PendingNotesDb, SharedUiSettings, SharedYomichan, default_db_path,
    default_drafts_path, default_extensions_dir, default_ui_settings_path,
};
use yomichan_ipc::{IpcServer, PopupAnchor, compute_popup_origin, default_ipc_addr};

use ipc_handler::{HostUiEvent, handle_ipc_request};
use popup_view::ExternalPopupView;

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
type PopupWindowSlot = Rc<RefCell<Option<(AnyWindowHandle, Entity<ExternalPopupView>)>>>;

fn open_or_focus_main_window(
    slot: &MainWindowSlot,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    ui_settings: &SharedUiSettings,
    ipc_addr: &str,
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
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };

    let ycd_shell = ycd.clone();
    let drafts_shell = drafts.clone();
    let ui_settings_shell = ui_settings.clone();
    let ipc_addr_shell = ipc_addr.to_string();

    if let Ok((handle, entity)) = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            AppShell::new(
                ycd_shell,
                drafts_shell,
                ui_settings_shell,
                ipc_addr_shell,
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

fn popup_bounds_for_anchor(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    let display = anchor
        .and_then(|a| {
            cx.displays().into_iter().find(|d| {
                let b = d.bounds();
                let dx = f32::from(b.origin.x);
                let dy = f32::from(b.origin.y);
                let dw = f32::from(b.size.width);
                let dh = f32::from(b.size.height);
                a.word_x >= dx && a.word_x <= dx + dw && a.bar_top_y >= dy && a.bar_top_y <= dy + dh
            })
        })
        .or_else(|| cx.primary_display());

    match display {
        Some(display) => {
            let b = display.bounds();
            let (x, y) = compute_popup_origin(
                anchor,
                popup_w,
                popup_h,
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            );
            Bounds {
                origin: Point::new(px(x), px(y)),
                size: Size::new(px(popup_w), px(popup_h)),
            }
        }
        None => Bounds::centered(None, gpui_kit::size(px(popup_w), px(popup_h)), cx),
    }
}

#[allow(clippy::too_many_arguments)]
fn show_or_update_popup(
    popup_slot: &PopupWindowSlot,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    ui_settings: &SharedUiSettings,
    ui_tx: &async_mpsc::UnboundedSender<HostUiEvent>,
    outcome: LookupOutcome,
    sentence: Option<String>,
    anchor: Option<PopupAnchor>,
    cx: &mut App,
) {
    let bounds = popup_bounds_for_anchor(anchor, 680.0, 380.0, cx);
    let existing = popup_slot.borrow().clone();
    if let Some((handle, view)) = existing {
        let mut needs_reposition = false;
        let o = outcome.clone();
        let s = sentence.clone();
        let updated = handle.update(cx, |_, window, cx| {
            if anchor.is_some() {
                let cur = window.window_bounds().get_bounds().origin;
                let dx = (f32::from(cur.x) - f32::from(bounds.origin.x)).abs();
                let dy = (f32::from(cur.y) - f32::from(bounds.origin.y)).abs();
                if dx > 48.0 || dy > 48.0 {
                    needs_reposition = true;
                }
            }
            if !needs_reposition {
                view.update(cx, |v, cx| v.set_result(o, s, cx));
                window.refresh();
            }
        });
        if updated.is_ok() && !needs_reposition {
            return;
        }
        let prev = popup_slot.borrow_mut().take();
        if let Some((prev_handle, _)) = prev {
            let _ = prev_handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    let opts = WindowOptions {
        kind: WindowKind::PopUp,
        focus: false,
        show: true,
        window_background: WindowBackgroundAppearance::Opaque,
        titlebar: None,
        is_movable: true,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };

    let ycd_p = ycd.clone();
    let drafts_p = drafts.clone();
    let ui_p = ui_settings.clone();
    let tx_p = ui_tx.clone();
    if let Ok((handle, view)) = gpui_kit::open_window(opts, cx, move |window, cx| {
        cx.new(|cx| {
            let mut v = ExternalPopupView::new(ycd_p, drafts_p, ui_p, tx_p, window, cx);
            v.set_result(outcome, sentence, cx);
            v
        })
    }) {
        *popup_slot.borrow_mut() = Some((handle, view));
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
    let ui_settings = SharedUiSettings::load_or_default(default_ui_settings_path());
    let ipc_addr = cli.ipc_addr.clone();

    let (ui_tx, mut ui_rx) = async_mpsc::unbounded_channel::<HostUiEvent>();

    let _ipc_server = if !cli.no_ipc {
        let ycd_srv = ycd.clone();
        let drafts_srv = drafts.clone();
        let ui_tx_srv = ui_tx.clone();
        match IpcServer::start(
            &ipc_addr,
            Arc::new(move |req| handle_ipc_request(req, &ycd_srv, &drafts_srv, &ui_tx_srv)),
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
    let popup_window_slot: PopupWindowSlot = Rc::new(RefCell::new(None));

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);

    {
        let main_slot = main_window_slot.clone();
        let ycd_r = ycd.clone();
        let drafts_r = drafts.clone();
        let ui_r = ui_settings.clone();
        let ipc_r = ipc_addr.clone();
        app.on_reopen(move |cx| {
            open_or_focus_main_window(&main_slot, &ycd_r, &drafts_r, &ui_r, &ipc_r, true, cx);
        });
    }

    app.run(move |cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::global_mut(cx).notification.placement = gpui_kit::Anchor::BottomRight;
        cx.set_global(ycd.clone());
        cx.set_global(drafts.clone());
        cx.set_global(ui_settings.clone());

        {
            let main_slot = main_window_slot.clone();
            let popup_slot = popup_window_slot.clone();
            cx.on_window_closed(move |_cx, closed_id| {
                if let Ok(mut guard) = main_slot.try_borrow_mut() {
                    if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
                if let Ok(mut guard) = popup_slot.try_borrow_mut() {
                    if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
            })
            .detach();
        }

        open_or_focus_main_window(
            &main_window_slot,
            &ycd,
            &drafts,
            &ui_settings,
            &ipc_addr,
            true,
            cx,
        )
        .expect("failed to open yomichan-app window");

        let ycd_loop = ycd.clone();
        let drafts_loop = drafts.clone();
        let ui_loop = ui_settings.clone();
        let ipc_loop = ipc_addr.clone();
        let ui_tx_loop = ui_tx.clone();
        let main_slot_loop = main_window_slot.clone();
        let popup_slot_loop = popup_window_slot.clone();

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
                                let use_popup =
                                    prefer_popup || ui_loop.popup_mode() || !main_is_open;
                                if use_popup {
                                    if outcome.is_empty() && popup_slot_loop.borrow().is_none() {
                                        return;
                                    }
                                    show_or_update_popup(
                                        &popup_slot_loop,
                                        &ycd_loop,
                                        &drafts_loop,
                                        &ui_loop,
                                        &ui_tx_loop,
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
                                if !force {
                                    let is_pinned = popup_slot_loop
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|(_, view)| view.read(cx).pinned);
                                    if is_pinned {
                                        return;
                                    }
                                }
                                let popup = popup_slot_loop.borrow_mut().take();
                                if let Some((handle, _)) = popup {
                                    let _ = handle.update(cx, |_, window, _| {
                                        window.remove_window();
                                    });
                                }
                            });
                        }
                        HostUiEvent::ShowPopup { outcome, sentence } => {
                            let _ = cx.update(|cx| {
                                show_or_update_popup(
                                    &popup_slot_loop,
                                    &ycd_loop,
                                    &drafts_loop,
                                    &ui_loop,
                                    &ui_tx_loop,
                                    outcome,
                                    sentence,
                                    None,
                                    cx,
                                );
                            });
                        }
                    }
                }
            }
        })
        .detach();
    });

    Ok(())
}
