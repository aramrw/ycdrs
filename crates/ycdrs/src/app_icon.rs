//! Platform-specific application/dock/window icon helpers.
//!
//! - **macOS**: sets `NSApplication::sharedApplication().setApplicationIconImage(...)`
//!   so the binary displays the app icon in the Dock even when launched directly
//!   outside an `.app` bundle.
//! - **Windows**: the `.exe` embeds `assets/icon.ico` as resource ID `1` via `build.rs`,
//!   which `gpui-fast-windows` loads automatically for the window and taskbar icon.
//! - **Linux / FreeBSD (X11)**: decodes the embedded PNG into `image::RgbaImage` for
//!   `WindowOptions::icon`.

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// Sets the macOS Dock icon for the running `NSApplication`.
#[cfg(target_os = "macos")]
pub fn set_macos_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: `image` is a valid retained `NSImage` on the main thread.
        unsafe { app.setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_macos_dock_icon() {}

/// Sets the X11/Linux window icon on `WindowOptions`.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn apply_window_icon(options: &mut gpui_kit::WindowOptions) {
    options.icon = image::load_from_memory(ICON_PNG)
        .ok()
        .map(|img| std::sync::Arc::new(img.into_rgba8()));
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn apply_window_icon(_options: &mut gpui_kit::WindowOptions) {}
