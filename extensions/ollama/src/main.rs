mod config;
mod config_window;
mod ollama;
mod popup_view;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Parser;
use gpui_kit::{
    App, AppContext as _, AsyncApp, Bounds, WindowBounds, WindowOptions,
    component::ThemeMode,
    px,
};
use tokio::sync::mpsc as async_mpsc;
use tracing_subscriber::EnvFilter;
use ycdrs_ext_ui::{activate_app, apply_sharp_theme};
use ycdrs_ipc::{
    ExtensionAction, ExtensionActionRequest, ExtensionActionResponse, ExtensionActionServer,
    ExtensionMode, ExternalExtensionManifest, HostWatchdog, IpcClient, IpcResponse,
    SLOT_POPUP_HEADER, SLOT_SEARCH_HEADER, SLOT_SENTENCE_TOOLBAR, UiActionContext,
    UiActionDescriptor, default_ipc_addr, install_current_exe_manifest,
};

use config::{OllamaConfig, SharedOllamaConfig, default_ollama_config_path};
use config_window::ConfigWindowView;
use ollama::OllamaClient;
use popup_view::OllamaPopupController;

const EXTENSION_ID: &str = "ycdrs-ollama";
const PRIMARY_ACTION_ID: &str = "ollama.open";
const PRESET_ACTION_PREFIX: &str = "ollama.preset.";

static CLEANED_UP: AtomicBool = AtomicBool::new(false);

#[derive(Parser, Debug)]
#[command(
    name = "ycdrs-ollama",
    version,
    about = "Local Ollama literal glosser, translator, and prompt breakdown extension for ycdrs"
)]
struct Cli {
    /// Loopback TCP address of a running ycdrs host
    #[arg(long, env = "YOMICHAN_IPC_ADDR", default_value_t = default_ipc_addr())]
    ipc_addr: String,

    /// Register this binary as a ycdrs background extension manifest and exit
    #[arg(long, default_value_t = false)]
    install_extension: bool,

    /// Open the settings window and exit
    #[arg(long, default_value_t = false)]
    config: bool,

    /// Open the floating popup directly with sample text for local testing
    #[arg(long)]
    test_popup: Option<String>,
}

enum DaemonEvent {
    Invoke {
        context: UiActionContext,
        preset_id: Option<String>,
    },
    AppendText {
        text: String,
    },
    HidePopup {
        force: bool,
    },
    SuspendPopup,
    RestorePopup,
    ProfileChanged {
        profile: String,
    },
    Shutdown,
}

fn install_extension_manifest() -> anyhow::Result<PathBuf> {
    let manifest = ExternalExtensionManifest {
        name: "Ollama Gloss & Translate".to_string(),
        description: Some(
            "Local Ollama literal glosser, translator, and prompt breakdown popup".to_string(),
        ),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        command: String::new(),
        args: Vec::new(),
        mode: ExtensionMode::Background,
        enabled: true,
        auto_start: true,
        launch_label: None,
        actions: vec![ExtensionAction {
            label: "Config".to_string(),
            icon: Some("settings".to_string()),
            args: vec!["--config".to_string()],
            open_path: None,
        }],
    };
    Ok(install_current_exe_manifest("ycdrs-ollama", manifest)?)
}

#[cfg(target_os = "macos")]
fn set_accessory_policy() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Accessory);
    }
}

#[cfg(not(target_os = "macos"))]
fn set_accessory_policy() {}

fn build_ui_actions(cfg: &OllamaConfig, endpoint: &str) -> Vec<UiActionDescriptor> {
    let all_slots = vec![
        SLOT_SEARCH_HEADER.to_string(),
        SLOT_POPUP_HEADER.to_string(),
        SLOT_SENTENCE_TOOLBAR.to_string(),
    ];

    let mut actions = vec![UiActionDescriptor {
        id: PRIMARY_ACTION_ID.to_string(),
        extension_id: EXTENSION_ID.to_string(),
        label: None,
        icon: Some("languages".to_string()),
        tooltip: Some("Translate / Gloss (Ollama)".to_string()),
        slots: all_slots.clone(),
        endpoint: endpoint.to_string(),
        order: 0,
    }];

    for (idx, preset) in cfg.presets.iter().enumerate() {
        if !preset.register_button {
            continue;
        }
        actions.push(UiActionDescriptor {
            id: format!("{PRESET_ACTION_PREFIX}{}", preset.id),
            extension_id: EXTENSION_ID.to_string(),
            label: None,
            icon: preset
                .button_icon
                .clone()
                .or_else(|| Some("sparkles".to_string())),
            tooltip: Some(format!("{} (Ollama)", preset.name)),
            slots: all_slots.clone(),
            endpoint: endpoint.to_string(),
            order: 10 + idx as i32,
        });
    }

    actions
}

fn run_config_only(config: SharedOllamaConfig, ollama: OllamaClient) {
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        apply_sharp_theme(ThemeMode::Dark, cx);

        cx.on_window_closed(|cx, _| {
            cx.quit();
        })
        .detach();

        let bounds = Bounds::centered(None, gpui_kit::size(px(560.0), px(680.0)), cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: true,
            show: true,
            ..Default::default()
        };

        if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| ConfigWindowView::new(config, ollama, window, cx))
        }) {
            activate_app(cx);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    });
}

fn cleanup_on_exit(ipc_addr: &str, config: &SharedOllamaConfig, ollama: &OllamaClient) {
    if CLEANED_UP.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = IpcClient::new(ipc_addr.to_string()).unregister_ui_actions(EXTENSION_ID);
    if config.get().unload_on_exit {
        ollama.unload_current();
    }
}

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    if cli.install_extension {
        let path = install_extension_manifest()?;
        println!("Installed ycdrs-ollama extension manifest: {}", path.display());
        return Ok(());
    }

    let config = SharedOllamaConfig::load_or_default(default_ollama_config_path());
    let ollama = OllamaClient::new()?;

    if cli.config {
        run_config_only(config, ollama);
        return Ok(());
    }

    let host_pid = std::env::var("YOMICHAN_HOST_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    let watchdog = HostWatchdog::install(host_pid).with_watch_parent(cli.test_popup.is_none());

    let popup = OllamaPopupController::new();
    let popup_active = popup.active_flag();
    let popup_open = popup.open_flag();
    let popup_pinned = popup.pinned_flag();

    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel::<DaemonEvent>();
    let ev_tx_srv = ev_tx.clone();

    let action_server = ExtensionActionServer::start(
        "127.0.0.1:0",
        Arc::new(move |req| match req {
            ExtensionActionRequest::Ping => ExtensionActionResponse::Pong,
            ExtensionActionRequest::Invoke { context } => {
                let preset_id = context
                    .action_id
                    .strip_prefix(PRESET_ACTION_PREFIX)
                    .map(ToOwned::to_owned);
                let _ = ev_tx_srv.send(DaemonEvent::Invoke { context, preset_id });
                ExtensionActionResponse::Ok
            }
            ExtensionActionRequest::HidePopup { force } => {
                let _ = ev_tx_srv.send(DaemonEvent::HidePopup { force });
                ExtensionActionResponse::Ok
            }
            ExtensionActionRequest::SetPopupSuspended { suspended } => {
                let active = popup_active.load(Ordering::Relaxed);
                if suspended {
                    if !active {
                        let _ = ev_tx_srv.send(DaemonEvent::SuspendPopup);
                    }
                } else {
                    let _ = ev_tx_srv.send(DaemonEvent::RestorePopup);
                }
                ExtensionActionResponse::PopupVisibility { active }
            }
            ExtensionActionRequest::GetPopupState => ExtensionActionResponse::PopupState {
                open: popup_open.load(Ordering::Relaxed),
                pinned: popup_pinned.load(Ordering::Relaxed),
                active: popup_active.load(Ordering::Relaxed),
            },
            ExtensionActionRequest::AppendPopupText { text } => {
                let can_append = popup_open.load(Ordering::Relaxed)
                    && popup_pinned.load(Ordering::Relaxed)
                    && !text.trim().is_empty();
                if can_append {
                    let _ = ev_tx_srv.send(DaemonEvent::AppendText { text });
                }
                ExtensionActionResponse::PopupUpdated {
                    updated: can_append,
                }
            }
            ExtensionActionRequest::ProfileChanged { profile, .. } => {
                let _ = ev_tx_srv.send(DaemonEvent::ProfileChanged { profile });
                ExtensionActionResponse::Ok
            }
            ExtensionActionRequest::Shutdown => {
                let _ = ev_tx_srv.send(DaemonEvent::Shutdown);
                ExtensionActionResponse::Ok
            }
        }),
    )?;

    let endpoint = action_server.local_addr().to_string();
    let test_popup = cli.test_popup.clone();

    // Background lifecycle thread: register actions with yomichan-app, preload model,
    // watch config mtime / host restarts, and exit cleanly on signal or host termination.
    let stop_lifecycle = Arc::new(AtomicBool::new(false));
    {
        let ipc_addr = cli.ipc_addr.clone();
        let endpoint = endpoint.clone();
        let cfg_bg = config.clone();
        let ollama_bg = ollama.clone();
        let ev_tx_bg = ev_tx.clone();
        let stop_bg = stop_lifecycle.clone();
        let is_test_popup = test_popup.is_some();

        std::thread::spawn(move || {
            let client = IpcClient::new(ipc_addr);
            let mut registered = false;
            let mut was_ever_registered = false;
            let mut missed_pings = 0u32;
            let mut preloaded = false;
            let mut tick = 0u32;

            while !stop_bg.load(Ordering::Relaxed) {
                if watchdog.should_shutdown() {
                    let _ = ev_tx_bg.send(DaemonEvent::Shutdown);
                    break;
                }

                let config_changed = cfg_bg.reload_if_changed();
                let should_ping = !registered || config_changed || tick % 20 == 0 || missed_pings > 0 && tick % 2 == 0;
                if should_ping {
                    let ping_ok = client.ping().is_ok();
                    if ping_ok {
                        missed_pings = 0;
                        if !registered || config_changed {
                            let actions = build_ui_actions(&cfg_bg.get(), &endpoint);
                            if client.register_ui_actions(EXTENSION_ID, actions).is_ok() {
                                registered = true;
                                was_ever_registered = true;
                            }
                        }
                    } else {
                        registered = false;
                        if was_ever_registered && !is_test_popup {
                            missed_pings = missed_pings.saturating_add(1);
                            if missed_pings >= 4 {
                                let _ = ev_tx_bg.send(DaemonEvent::Shutdown);
                                break;
                            }
                        }
                    }
                }

                if !preloaded {
                    preloaded = true;
                    let cfg = cfg_bg.get();
                    if cfg.preload_on_start {
                        let active_profile = match client.get_status() {
                            Ok(IpcResponse::Status { profile, .. }) => Some(profile),
                            _ => None,
                        };
                        let profile = cfg.resolve_profile(active_profile.as_deref(), None);
                        if let Err(err) =
                            ollama_bg.ensure_model_loaded(&profile, cfg.unload_previous_on_switch)
                        {
                            tracing::debug!("Ollama startup warmup skipped: {err}");
                        }
                    }
                }

                if tick % 4 == 0 {
                    let cfg = cfg_bg.get();
                    if let Some(timeout) = cfg.idle_unload_timeout() {
                        ollama_bg.unload_if_idle(timeout);
                    }
                }

                tick = tick.wrapping_add(1);
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    let ipc_addr_exit = cli.ipc_addr.clone();
    let config_exit = config.clone();
    let ollama_exit = ollama.clone();
    let stop_app = stop_lifecycle.clone();

    app.run(move |cx| {
        if test_popup.is_none() {
            set_accessory_policy();
        }
        gpui_kit::init(cx);
        apply_sharp_theme(ThemeMode::Dark, cx);

        let popup_close = popup.clone();
        cx.on_window_closed(move |_cx, closed_id| {
            popup_close.on_window_closed(closed_id);
        })
        .detach();

        {
            let ipc_quit = cli.ipc_addr.clone();
            let cfg_quit = config.clone();
            let ollama_quit = ollama.clone();
            let stop_quit = stop_app.clone();
            cx.on_app_quit(move |_| {
                stop_quit.store(true, Ordering::Relaxed);
                let ipc_quit = ipc_quit.clone();
                let cfg_quit = cfg_quit.clone();
                let ollama_quit = ollama_quit.clone();
                async move {
                    cleanup_on_exit(&ipc_quit, &cfg_quit, &ollama_quit);
                }
            })
            .detach();
        }

        if let Some(sample) = test_popup.clone() {
            popup.show_or_update(
                &config,
                &ollama,
                UiActionContext {
                    action_id: PRIMARY_ACTION_ID.to_string(),
                    slot: SLOT_SEARCH_HEADER.to_string(),
                    text: sample,
                    target: None,
                    source_lang: Some("auto".to_string()),
                    profile: None,
                    definition_hint: None,
                    anchor: None,
                    auto_pin: true,
                    surrounding_context: None,
                },
                None,
                cx,
            );
        }

        let cfg_loop = config.clone();
        let ollama_loop = ollama.clone();
        let popup_loop = popup.clone();
        let ipc_loop = cli.ipc_addr.clone();
        let stop_loop = stop_app.clone();

        cx.spawn(move |cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                while let Some(ev) = ev_rx.recv().await {
                    match ev {
                        DaemonEvent::Invoke { context, preset_id } => {
                            let _ = cx.update(|cx| {
                                popup_loop.show_or_update(
                                    &cfg_loop,
                                    &ollama_loop,
                                    context,
                                    preset_id,
                                    cx,
                                );
                            });
                        }
                        DaemonEvent::AppendText { text } => {
                            let _ = cx.update(|cx| {
                                popup_loop.append_text(text, cx);
                            });
                        }
                        DaemonEvent::HidePopup { force } => {
                            let _ = cx.update(|cx| {
                                popup_loop.hide(force, cx);
                            });
                        }
                        DaemonEvent::SuspendPopup => {
                            let _ = cx.update(|cx| {
                                popup_loop.suspend(cx);
                            });
                        }
                        DaemonEvent::RestorePopup => {
                            let _ = cx.update(|cx| {
                                popup_loop.restore(cx);
                            });
                        }
                        DaemonEvent::ProfileChanged { profile } => {
                            cfg_loop.reload_if_changed();
                            let cfg = cfg_loop.get();
                            if cfg.preload_on_start || cfg.unload_previous_on_switch {
                                let ollama_bg = ollama_loop.clone();
                                let resolved = cfg.resolve_profile(Some(&profile), None);
                                let unload_prev = cfg.unload_previous_on_switch;
                                std::thread::spawn(move || {
                                    let _ = ollama_bg.ensure_model_loaded(&resolved, unload_prev);
                                });
                            }
                        }
                        DaemonEvent::Shutdown => {
                            stop_loop.store(true, Ordering::Relaxed);
                            let _ = cx.update(|cx| {
                                popup_loop.hide(true, cx);
                                cleanup_on_exit(&ipc_loop, &cfg_loop, &ollama_loop);
                                cx.quit();
                            });
                            break;
                        }
                    }
                }
            }
        })
        .detach();
    });

    stop_lifecycle.store(true, Ordering::Relaxed);
    cleanup_on_exit(&ipc_addr_exit, &config_exit, &ollama_exit);
    drop(action_server);
    Ok(())
}
