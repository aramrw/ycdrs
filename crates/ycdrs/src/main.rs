mod app_icon;
mod host_window;
mod ipc_handler;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use clap::Parser;
use gpui_kit::component::Theme;
use tokio::sync::mpsc as async_mpsc;
use tracing_subscriber::EnvFilter;
use ycdrs_ui::{
    PendingNotesDb, PopupCallbacks, PopupController, SharedAnkiTermCache, SharedExtensionsManager,
    SharedLastMinedTarget, SharedRecentLookups, SharedSessionMinedTerms, SharedStats,
    SharedUiActionRegistry, SharedUiSettings, SharedYomichan, default_anki_cache_path,
    default_db_path, default_drafts_path, default_extensions_dir, default_recent_lookups_path,
    default_stats_path, default_ui_settings_path,
};
use ycdrs_ipc::{IpcServer, default_ipc_addr};

use host_window::{MainWindowSlot, WindowHost, spawn_ui_event_loop};
use ipc_handler::{HostUiEvent, IpcContext};

#[derive(Parser, Debug)]
#[command(
    name = "ycdrs",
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
    let recent_lookups = SharedRecentLookups::open(default_recent_lookups_path());
    let stats = SharedStats::open(default_stats_path()).unwrap_or_else(|err| {
        tracing::warn!("Could not open stats DB, falling back to in-memory: {err}");
        SharedStats::in_memory().expect("in-memory stats")
    });
    let ui_settings = SharedUiSettings::load_or_default(default_ui_settings_path());
    let last_mined = SharedLastMinedTarget::new();
    let ipc_addr = cli.ipc_addr.clone();

    let (ui_tx, ui_rx) = async_mpsc::unbounded_channel::<HostUiEvent>();
    let popup = PopupController::new();
    let ui_actions = SharedUiActionRegistry::new();

    let _ipc_server = if !cli.no_ipc {
        let ipc_ctx = IpcContext {
            ycd: ycd.clone(),
            drafts: drafts.clone(),
            ui_settings: ui_settings.clone(),
            last_mined: last_mined.clone(),
            session_mined: session_mined.clone(),
            recent_lookups: recent_lookups.clone(),
            stats: stats.clone(),
            ui_actions: ui_actions.clone(),
            ui_tx: ui_tx.clone(),
            popup_active: popup.active_flag(),
        };
        match IpcServer::start(&ipc_addr, Arc::new(move |req| ipc_ctx.handle_request(req))) {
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
    let window_host = WindowHost {
        slot: main_window_slot,
        ycd: ycd.clone(),
        drafts: drafts.clone(),
        ui_settings: ui_settings.clone(),
        ipc_addr: ipc_addr.clone(),
        popup: popup.clone(),
    };

    let ext_mgr = SharedExtensionsManager::new();
    ext_mgr.auto_start_all(&ipc_addr);
    let ext_mgr_app = ext_mgr.clone();

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);

    {
        let host_reopen = window_host.clone();
        app.on_reopen(move |cx| {
            host_reopen.open_or_focus(true, cx);
        });
    }

    let anki_cache_app = anki_cache.clone();
    let session_mined_app = session_mined.clone();
    let recent_lookups_app = recent_lookups.clone();
    let stats_app = stats.clone();
    let ui_actions_app = ui_actions.clone();
    app.run(move |cx| {
        app_icon::set_macos_dock_icon();
        gpui_kit::init(cx);
        ycdrs_ui::apply_app_theme(ui_settings.theme(), cx);
        Theme::global_mut(cx).notification.placement = gpui_kit::Anchor::BottomRight;
        cx.set_global(ycd.clone());
        cx.set_global(drafts.clone());
        cx.set_global(anki_cache_app.clone());
        cx.set_global(session_mined_app.clone());
        cx.set_global(recent_lookups_app.clone());
        cx.set_global(stats_app.clone());
        cx.set_global(ui_settings.clone());
        cx.set_global(last_mined.clone());
        cx.set_global(ext_mgr_app.clone());
        cx.set_global(ui_actions_app.clone());

        {
            let ui_actions_quit = ui_actions_app.clone();
            let ext_mgr_quit = ext_mgr_app.clone();
            let stats_quit = stats_app.clone();
            cx.on_app_quit(move |_| {
                let ui_actions_quit = ui_actions_quit.clone();
                let ext_mgr_quit = ext_mgr_quit.clone();
                let stats_quit = stats_quit.clone();
                async move {
                    ycdrs_ui::term_audio::stop_audio();
                    let _ = stats_quit.flush_blocking();
                    ui_actions_quit.broadcast_shutdown();
                    ext_mgr_quit.stop_all();
                }
            })
            .detach();
        }

        {
            let ycd_sync = ycd.clone();
            let cache_sync = anki_cache_app.clone();
            let stats_sync = stats_app.clone();
            let drafts_sync = drafts.clone();
            let include_knowledge = ui_settings.stats().is_anki_knowledge_active();
            cx.background_executor()
                .spawn(async move {
                    if let Err(err) = cache_sync
                        .sync_active_profile_with_knowledge_blocking(&ycd_sync, include_knowledge)
                    {
                        tracing::debug!("Startup Anki cache sync skipped/offline: {err}");
                    }
                    let profile = ycd_sync.active_profile_name();
                    let anki_terms = cache_sync.terms_for_active_profile(&ycd_sync);
                    let drafted_terms = drafts_sync.drafted_terms_for_profile(&profile);
                    let _ = stats_sync.refresh_home_summary_blocking(
                        &profile,
                        anki_terms,
                        drafted_terms,
                    );
                })
                .detach();
        }

        {
            let main_slot = window_host.slot.clone();
            let popup_c = window_host.popup.clone();
            cx.on_window_closed(move |cx, closed_id| {
                if let Ok(mut guard) = main_slot.try_borrow_mut() {
                    if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
                popup_c.on_window_closed(closed_id, cx);
            })
            .detach();
        }

        window_host
            .open_or_focus(true, cx)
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

        spawn_ui_event_loop(window_host.clone(), popup_callbacks, ui_rx, cx);
    });

    ui_actions.broadcast_shutdown();
    ext_mgr.stop_all();
    Ok(())
}
