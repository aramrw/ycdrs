mod config;
mod config_window;
mod media_mine;
mod mpv_ipc;
mod mpv_launcher;
mod overlay;
mod stats_reporter;
mod sub_tracks;
mod trim_popup;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clap::Parser;
use gpui_kit::{
    App, AppContext as _, AsyncApp, Bounds, Entity, KeyBinding, Point, Size, Styled as _,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, px,
};
use tracing_subscriber::EnvFilter;
use ycdrs_ext_ui::{activate_app, apply_saved_app_theme};
use ycdrs_ipc::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, IpcClient, default_ipc_addr,
    install_current_exe_manifest,
};

use config::{SharedMpvConfig, default_mpv_config_path};
use config_window::ConfigWindowView;
use media_mine::{LookupBackend, extract_video_name};
use mpv_ipc::{MpvClient, MpvEvent, MpvState};
use mpv_launcher::{ManagedMpv, expand_media_targets};
use stats_reporter::MpvStatsReporter;
use overlay::{
    CopySelection, DismissPopup, MpvOverlayView, OpenSearchWindow, SeekBackLong, SeekBackShort,
    SeekForwardLong, SeekForwardShort, SubDelayEarlier, SubDelayLater, SubDelayReset, SubSeekNext,
    SubSeekNextAppend, SubSeekPrev, ToggleAutoHover, ToggleControls, TogglePause,
};

type OverlayWindowSlot =
    Rc<RefCell<Option<(WindowHandle<gpui_kit::base::Root>, Entity<MpvOverlayView>)>>>;
type SavedWindowBounds = Rc<RefCell<Option<WindowBounds>>>;
type SharedMpvState = Rc<RefCell<MpvState>>;

#[derive(Parser, Debug)]
#[command(
    name = "ycdrs-mpv",
    version,
    about = "Pure-Rust GPUI subtitle lookup overlay for mpv (extension for ycdrs)"
)]
struct Cli {
    /// Loopback TCP address of a running yomichan-app host
    #[arg(long, env = "YOMICHAN_IPC_ADDR", default_value_t = default_ipc_addr())]
    ipc_addr: String,

    /// Path to mpv's JSON IPC Unix socket
    #[arg(long, default_value = "/tmp/yomichan-mpv.sock")]
    socket: PathBuf,

    /// Trigger lookups on plain mouse hover without holding Shift
    #[arg(long, default_value_t = false)]
    auto_hover: bool,

    /// Register this binary as a yomichan-app extension manifest and exit
    #[arg(long, default_value_t = false)]
    install_extension: bool,

    /// Open only the mpv overlay settings window and exit
    #[arg(long, default_value_t = false)]
    config: bool,

    /// Optional video file or folder to launch directly in mpv with IPC enabled
    video: Option<PathBuf>,
}

fn install_extension_manifest() -> anyhow::Result<PathBuf> {
    let manifest = ExternalExtensionManifest {
        name: "mpv Subtitle Overlay".to_string(),
        description: Some(
            "Always-on-top GPUI subtitle hover lookup & ffmpeg Anki media miner for mpv"
                .to_string(),
        ),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        command: String::new(),
        args: Vec::new(),
        mode: ExtensionMode::OnDemand,
        enabled: true,
        auto_start: false,
        launch_label: Some("Open".to_string()),
        actions: vec![ExtensionAction {
            label: "Config".to_string(),
            icon: Some("settings".to_string()),
            args: vec!["--config".to_string()],
            open_path: None,
        }],
    };
    Ok(install_current_exe_manifest("ycdrs-mpv", manifest)?)
}

fn run_config_only(socket: PathBuf, auto_hover: bool) {
    let config = SharedMpvConfig::load_or_default(default_mpv_config_path(), auto_hover);
    let (mpv_client, _event_rx) = MpvClient::connect(socket);

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        apply_saved_app_theme(cx);

        cx.on_window_closed(|cx, _| {
            cx.quit();
        })
        .detach();

        let bounds = Bounds::centered(None, gpui_kit::size(px(490.0), px(540.0)), cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: true,
            show: true,
            ..Default::default()
        };

        let on_changed: Rc<dyn Fn(&mut App)> = Rc::new(|_| {});
        if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| ConfigWindowView::new(config, mpv_client, on_changed, None, window, cx))
        }) {
            activate_app(cx);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    });
}

#[cfg(target_os = "macos")]
fn hide_all_native_windows(hidden_ids: &mut Vec<isize>) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    for win in app.windows().iter() {
        if win.isVisible() {
            let num = win.windowNumber();
            win.orderOut(None);
            if !hidden_ids.contains(&num) {
                hidden_ids.push(num);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn hide_all_native_windows(_hidden_ids: &mut Vec<isize>) {}

#[cfg(target_os = "macos")]
fn restore_native_windows(hidden_ids: &mut Vec<isize>) {
    if hidden_ids.is_empty() {
        return;
    }
    let ids: Vec<isize> = hidden_ids.drain(..).collect();
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    for win in app.windows().iter() {
        if ids.contains(&win.windowNumber()) {
            win.orderFrontRegardless();
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn restore_native_windows(_hidden_ids: &mut Vec<isize>) {}

fn default_overlay_bounds(cx: &App) -> WindowBounds {
    let overlay_width = px(980.0);
    let overlay_height = px(116.0);
    let bounds = match cx.primary_display() {
        Some(display) => {
            let d = display.bounds();
            let x = d.origin.x + (d.size.width - overlay_width) * 0.5;
            let y = d.origin.y + d.size.height - overlay_height - px(24.0);
            Bounds {
                origin: Point::new(x, y),
                size: Size::new(overlay_width, overlay_height),
            }
        }
        None => Bounds::centered(None, gpui_kit::size(overlay_width, overlay_height), cx),
    };
    WindowBounds::Windowed(bounds)
}

fn should_show_overlay(
    state: &MpvState,
    hide_on_disconnect: bool,
    minimize_when_mpv_minimizes: bool,
    follow_mpv_focus: bool,
    our_app_active: bool,
) -> bool {
    if !state.connected {
        return !hide_on_disconnect;
    }
    if minimize_when_mpv_minimizes && state.window_minimized {
        return false;
    }
    if follow_mpv_focus && state.window_focused == Some(false) {
        return our_app_active;
    }
    true
}

fn any_our_window_active(cx: &mut App) -> bool {
    cx.windows().into_iter().any(|h| {
        h.update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    })
}

#[derive(Clone)]
struct OverlayHost {
    slot: OverlayWindowSlot,
    saved_bounds: SavedWindowBounds,
    mpv_state: SharedMpvState,
    config: SharedMpvConfig,
    backend: LookupBackend,
    mpv_client: MpvClient,
    managed_mpv: Rc<RefCell<ManagedMpv>>,
    ever_connected: Rc<Cell<bool>>,
    visibility_gen: Rc<Cell<u64>>,
    exit_on_disconnect: bool,
    hidden_window_numbers: Rc<RefCell<Vec<isize>>>,
    windows_suspended: Rc<Cell<bool>>,
}

impl OverlayHost {
    fn open_overlay(&self, focus: bool, cx: &mut App) {
        if self.windows_suspended.replace(false) {
            restore_native_windows(&mut self.hidden_window_numbers.borrow_mut());
        }
        let existing = self.slot.borrow().clone();
        if let Some((handle, _)) = existing {
            if focus {
                activate_app(cx);
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            return;
        }

        let window_bounds = (*self.saved_bounds.borrow())
            .unwrap_or_else(|| default_overlay_bounds(cx));

        let options = WindowOptions {
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            focus,
            window_bounds: Some(window_bounds),
            ..Default::default()
        };

        let mut captured_view: Option<Entity<MpvOverlayView>> = None;
        let b = self.backend.clone();
        let c = self.mpv_client.clone();
        let s = self.mpv_state.clone();
        let cfg = self.config.clone();
        let managed_mpv = self.managed_mpv.clone();
        let launch_mpv: Rc<dyn Fn(Vec<PathBuf>) -> anyhow::Result<()>> =
            Rc::new(move |targets| managed_mpv.borrow_mut().launch(&targets));
        let host_deact = self.clone();
        let on_deactivated: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            host_deact.schedule_visibility_sync(cx);
        });

        if let Ok(handle) = cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| {
                MpvOverlayView::new(b, c, s, cfg, launch_mpv, Some(on_deactivated), window, cx)
            });
            captured_view = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        }) {
            if let Some(view) = captured_view {
                *self.slot.borrow_mut() = Some((handle, view));
            }
            if focus {
                activate_app(cx);
            }
        }
    }

    fn close_overlay(&self, force_hide_popups: bool, close_aux: bool, cx: &mut App) {
        self.windows_suspended.set(false);
        restore_native_windows(&mut self.hidden_window_numbers.borrow_mut());
        let open = self.slot.borrow_mut().take();
        if let Some((handle, view)) = open {
            let _ = handle.update(cx, |_, window, cx| {
                *self.saved_bounds.borrow_mut() = Some(window.window_bounds());
                view.update(cx, |v, cx| {
                    if close_aux {
                        v.close_auxiliary_windows(cx);
                    } else if force_hide_popups {
                        v.hide_all_popups(cx);
                    } else {
                        v.hide_unpinned_popups(cx);
                    }
                });
                window.remove_window();
            });
        }
    }

    fn suspend_windows(&self, cx: &mut App) {
        #[cfg(target_os = "macos")]
        {
            hide_all_native_windows(&mut self.hidden_window_numbers.borrow_mut());
            self.windows_suspended.set(true);
            let _ = cx;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.close_overlay(false, false, cx);
        }
    }

    fn restore_windows(&self, focus: bool, cx: &mut App) {
        if self.windows_suspended.replace(false) {
            restore_native_windows(&mut self.hidden_window_numbers.borrow_mut());
        }
        self.open_overlay(focus, cx);
        let client = self.backend.client().clone();
        cx.background_executor()
            .spawn(async move {
                let _ = client.set_popup_suspended(false);
            })
            .detach();
    }

    fn apply_visibility_now(&self, force_hide_popups: bool, close_aux: bool, cx: &mut App) {
        let gen = self.visibility_gen.get().wrapping_add(1);
        self.visibility_gen.set(gen);
        self.config.reload_from_disk();
        let state = self.mpv_state.borrow().clone();
        let cfg = self.config.get();
        let our_app_active = any_our_window_active(cx);
        let hide_on_disconnect =
            (self.exit_on_disconnect || cfg.close_when_mpv_closes) && self.ever_connected.get();
        if should_show_overlay(
            &state,
            hide_on_disconnect,
            cfg.minimize_when_mpv_minimizes,
            cfg.follow_mpv_focus,
            our_app_active,
        ) {
            self.restore_windows(false, cx);
            return;
        }

        if !state.connected {
            self.close_overlay(force_hide_popups, close_aux, cx);
            return;
        }

        if cfg.minimize_when_mpv_minimizes && state.window_minimized {
            self.suspend_windows(cx);
            let client = self.backend.client().clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.set_popup_suspended(true);
                })
                .detach();
            return;
        }

        // mpv lost focus: check whether the user is interacting with yomichan-app's
        // floating dictionary popup before suspending everything.
        let host = self.clone();
        let client = self.backend.client().clone();
        cx.spawn(move |cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let popup_active = cx
                    .background_executor()
                    .spawn(async move { client.set_popup_suspended(true).unwrap_or(false) })
                    .await;
                cx.update(|cx| {
                    if host.visibility_gen.get() != gen {
                        return;
                    }
                    if popup_active {
                        host.schedule_visibility_sync_after(cx, 250);
                    } else {
                        host.suspend_windows(cx);
                    }
                });
            }
        })
        .detach();
    }

    fn schedule_visibility_sync(&self, cx: &mut App) {
        self.schedule_visibility_sync_after(cx, 120);
    }

    fn schedule_visibility_sync_after(&self, cx: &mut App, delay_ms: u64) {
        let next_gen = self.visibility_gen.get().wrapping_add(1);
        self.visibility_gen.set(next_gen);
        let host = self.clone();
        cx.spawn(move |cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
                cx.update(|cx| {
                    if host.visibility_gen.get() == next_gen {
                        host.apply_visibility_now(false, false, cx);
                    }
                });
            }
        })
        .detach();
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
        let dest = install_extension_manifest()?;
        println!("Installed extension manifest to {}", dest.display());
        return Ok(());
    }

    if cli.config {
        run_config_only(cli.socket, cli.auto_hover);
        return Ok(());
    }

    let client = IpcClient::new(cli.ipc_addr.clone());
    if client.ping().is_err() {
        anyhow::bail!(
            "ycdrs-mpv requires a running ycdrs host on {}. Launch ycdrs first.",
            cli.ipc_addr
        );
    }
    tracing::info!("Connected to ycdrs host at {}", cli.ipc_addr);
    let stats_reporter = MpvStatsReporter::new(cli.ipc_addr.clone());
    let stats_reporter_shutdown = stats_reporter.clone();
    let backend = LookupBackend::new(client).with_stats_reporter(stats_reporter.clone());

    let auto_hover = cli.auto_hover;
    let config = SharedMpvConfig::load_or_default(default_mpv_config_path(), auto_hover);

    let managed_mpv = Rc::new(RefCell::new(ManagedMpv::new(cli.socket.clone())));
    let exit_on_disconnect = if let Some(video) = &cli.video {
        let targets = expand_media_targets(std::slice::from_ref(video));
        if targets.is_empty() {
            anyhow::bail!("No video files found at {}", video.display());
        }
        managed_mpv.borrow_mut().launch(&targets)?;
        config.record_last_video_path(&targets[0]);
        true
    } else {
        false
    };

    let socket = cli.socket;
    let (mpv_client, mut event_rx) = MpvClient::connect(socket);

    let host = OverlayHost {
        slot: Rc::new(RefCell::new(None)),
        saved_bounds: Rc::new(RefCell::new(None)),
        mpv_state: Rc::new(RefCell::new(MpvState::default())),
        config,
        backend,
        mpv_client,
        managed_mpv: managed_mpv.clone(),
        ever_connected: Rc::new(Cell::new(false)),
        visibility_gen: Rc::new(Cell::new(0)),
        exit_on_disconnect,
        hidden_window_numbers: Rc::new(RefCell::new(Vec::new())),
        windows_suspended: Rc::new(Cell::new(false)),
    };

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);

    {
        let host_reopen = host.clone();
        app.on_reopen(move |cx| {
            host_reopen.restore_windows(true, cx);
        });
    }

    app.run(move |cx| {
        gpui_kit::init(cx);
        apply_saved_app_theme(cx);
        cx.bind_keys([
            KeyBinding::new("escape", DismissPopup, Some("MpvOverlay")),
            KeyBinding::new("cmd-k", OpenSearchWindow, Some("MpvOverlay")),
            KeyBinding::new("cmd-h", ToggleAutoHover, Some("MpvOverlay")),
            KeyBinding::new("space", TogglePause, Some("MpvOverlay")),
            KeyBinding::new("p", TogglePause, Some("MpvOverlay")),
            KeyBinding::new("left", SubSeekPrev, Some("MpvOverlay")),
            KeyBinding::new("right", SubSeekNext, Some("MpvOverlay")),
            KeyBinding::new("shift-left", SubSeekPrev, Some("MpvOverlay")),
            KeyBinding::new("shift-right", SubSeekNextAppend, Some("MpvOverlay")),
            KeyBinding::new("ctrl-left", SeekBackShort, Some("MpvOverlay")),
            KeyBinding::new("ctrl-right", SeekForwardShort, Some("MpvOverlay")),
            KeyBinding::new("up", SeekForwardLong, Some("MpvOverlay")),
            KeyBinding::new("down", SeekBackLong, Some("MpvOverlay")),
            KeyBinding::new("z", SubDelayEarlier, Some("MpvOverlay")),
            KeyBinding::new("x", SubDelayLater, Some("MpvOverlay")),
            KeyBinding::new("shift-z", SubDelayReset, Some("MpvOverlay")),
            KeyBinding::new("c", ToggleControls, Some("MpvOverlay")),
            KeyBinding::new("cmd-c", CopySelection, Some("MpvOverlay")),
            KeyBinding::new("ctrl-c", CopySelection, Some("MpvOverlay")),
        ]);

        {
            let host_closed = host.clone();
            cx.on_window_closed(move |cx, closed_id| {
                if let Ok(mut guard) = host_closed.slot.try_borrow_mut() {
                    if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
                host_closed.schedule_visibility_sync(cx);
            })
            .detach();
        }

        host.open_overlay(true, cx);

        let host_loop = host.clone();
        let reporter_loop = stats_reporter.clone();

        cx.spawn(move |cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                while let Some(ev) = event_rx.recv().await {
                    cx.update(|cx| {
                        let sync_stats = matches!(
                            ev,
                            MpvEvent::Connected
                                | MpvEvent::Disconnected
                                | MpvEvent::Paused(_)
                                | MpvEvent::MediaPath(_)
                                | MpvEvent::MediaTitle(_)
                        );
                        host_loop.mpv_state.borrow_mut().apply_event(&ev);
                        if sync_stats {
                            let st = host_loop.mpv_state.borrow();
                            reporter_loop.update_playback(
                                st.connected,
                                st.paused,
                                extract_video_name(&st).map(ToOwned::to_owned),
                            );
                        }
                        match &ev {
                            MpvEvent::Connected => {
                                host_loop.ever_connected.set(true);
                                let open = host_loop.slot.borrow().clone();
                                if let Some((handle, view)) = open {
                                    let _ = handle.update(cx, |_, _, cx| {
                                        view.update(cx, |v, cx| v.handle_mpv_event(ev, cx));
                                    });
                                }
                                host_loop.apply_visibility_now(false, false, cx);
                            }
                            MpvEvent::Disconnected => {
                                if host_loop.windows_suspended.replace(false) {
                                    restore_native_windows(
                                        &mut host_loop.hidden_window_numbers.borrow_mut(),
                                    );
                                }
                                let open = host_loop.slot.borrow().clone();
                                if let Some((handle, view)) = open {
                                    let _ = handle.update(cx, |_, _, cx| {
                                        view.update(cx, |v, cx| {
                                            v.close_auxiliary_windows(cx);
                                            v.handle_mpv_event(ev, cx);
                                        });
                                    });
                                }
                                host_loop.apply_visibility_now(true, true, cx);
                                let should_exit = host_loop.exit_on_disconnect
                                    || (host_loop.ever_connected.get()
                                        && host_loop.config.get().close_when_mpv_closes);
                                if should_exit {
                                    cx.quit();
                                }
                            }
                            MpvEvent::WindowMinimized(true) => {
                                host_loop.apply_visibility_now(true, false, cx);
                            }
                            MpvEvent::WindowMinimized(false) => {
                                let was_open = host_loop.slot.borrow().is_some();
                                host_loop.apply_visibility_now(false, false, cx);
                                if was_open {
                                    let open = host_loop.slot.borrow().clone();
                                    if let Some((handle, view)) = open {
                                        let _ = handle.update(cx, |_, _, cx| {
                                            view.update(cx, |v, cx| v.handle_mpv_event(ev, cx));
                                        });
                                    }
                                }
                            }
                            MpvEvent::WindowFocused(Some(true)) | MpvEvent::WindowFocused(None) => {
                                host_loop.apply_visibility_now(false, false, cx);
                            }
                            MpvEvent::WindowFocused(Some(false)) => {
                                host_loop.schedule_visibility_sync(cx);
                            }
                            MpvEvent::MediaPath(_) | MpvEvent::WorkingDirectory(_) => {
                                if let Some(path) = host_loop
                                    .mpv_state
                                    .borrow()
                                    .resolved_media_path()
                                    .filter(|p| p.is_file())
                                {
                                    host_loop.config.record_last_video_path(&path);
                                }
                                let open = host_loop.slot.borrow().clone();
                                if let Some((handle, view)) = open {
                                    let _ = handle.update(cx, |_, _, cx| {
                                        view.update(cx, |v, cx| v.handle_mpv_event(ev, cx));
                                    });
                                }
                            }
                            _ => {
                                let open = host_loop.slot.borrow().clone();
                                if let Some((handle, view)) = open {
                                    let _ = handle.update(cx, |_, _, cx| {
                                        view.update(cx, |v, cx| v.handle_mpv_event(ev, cx));
                                    });
                                }
                            }
                        }
                    });
                }
            }
        })
        .detach();
    });

    managed_mpv.borrow_mut().stop();
    stats_reporter_shutdown.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{MpvState, should_show_overlay};

    #[test]
    fn overlay_visibility_tracks_connection_minimize_and_focus() {
        // Launcher mode (`hide_on_disconnect = false`): stays visible when disconnected
        // so the Video/Folder launcher pill remains accessible.
        let disconnected = MpvState::default();
        assert!(should_show_overlay(&disconnected, false, true, true, false));
        // Close-on-mpv-close / CLI mode (`hide_on_disconnect = true`): hides when disconnected.
        assert!(!should_show_overlay(&disconnected, true, true, true, true));

        // Connected & focused -> visible.
        let mut active = MpvState {
            connected: true,
            window_focused: Some(true),
            ..Default::default()
        };
        assert!(should_show_overlay(&active, true, true, true, false));

        // Minimized -> hidden when minimize_when_mpv_minimizes is enabled, visible when disabled.
        active.window_minimized = true;
        assert!(!should_show_overlay(&active, true, true, true, true));
        assert!(should_show_overlay(&active, true, false, true, false));
        active.window_minimized = false;

        // Unfocused mpv with follow_mpv_focus enabled: hidden unless our app has focus.
        active.window_focused = Some(false);
        assert!(!should_show_overlay(&active, true, true, true, false));
        assert!(should_show_overlay(&active, true, true, true, true));

        // Unfocused mpv with follow_mpv_focus disabled: stays visible.
        assert!(should_show_overlay(&active, true, true, false, false));

        // Unsupported VO (`window_focused == None`): stays visible.
        active.window_focused = None;
        assert!(should_show_overlay(&active, true, true, true, false));
    }
}
