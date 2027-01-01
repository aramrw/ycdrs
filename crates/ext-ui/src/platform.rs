use gpui_kit::App;

/// Brings this process to the foreground (on macOS, calls `NSApplication::activate`
/// as well, which is needed when opening windows from a `NonactivatingPanel` popup
/// or when spawned by `ycdrs`).
pub fn activate_app(cx: &mut App) {
    cx.activate(true);
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(mtm).activate();
    }
}
